//! The repeat rule (design §6.2): after [`super::Limits::repeats`] identical results of one identical call in a row,
//! the call is not run again and the model is told once; the next identical call ends the run.
//!
//! "In a row" runs across the run's calls in order, turns included; a call with another name or other argument
//! bytes, or another result, starts the count again. A failed or rejected call counts like one that ran (design
//! §6.4): its result is its named error.

use crate::engine::Call;
use crate::entry::ToolResult;

/// What the rule says about the next call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Check {
    /// Run it.
    Run,
    /// Do not run it; tell the model.
    Block,
    /// The model was told and called it again: end the run.
    Stop,
}

/// The last call of the run and how many times in a row it gave its result.
struct Last {
    /// The tool's name, as the model wrote it.
    tool: String,
    /// The arguments, as received.
    arguments: String,
    /// The result each of those times.
    result: ToolResult,
    /// How many times in a row.
    count: u32,
}

impl Last {
    /// `call`'s first result in a row: `result`.
    fn first(call: &Call, result: &ToolResult) -> Self {
        Self {
            tool: call.name.as_str().to_owned(),
            arguments: call.arguments.clone(),
            result: result.clone(),
            count: 1,
        }
    }

    /// Whether `call` is this one: the same name and the same argument bytes.
    fn is(&self, call: &Call) -> bool {
        self.tool == call.name.as_str() && self.arguments == call.arguments
    }

    /// Whether `call` giving `result` goes on this streak: the same call with the same result.
    fn goes_on(&self, call: &Call, result: &ToolResult) -> bool {
        self.is(call) && self.result == *result
    }

    /// The streak one result longer.
    fn again(self) -> Self {
        Self {
            count: self.count.saturating_add(1),
            ..self
        }
    }
}

/// The streak of identical results the run is in, one state at a time.
///
/// ```text
/// None --a call ran--> Going --the same call ran, the same result--> Going (count + 1)
///                        |  ^--another call, or another result, ran------------------+
///                        +--the same call after `limit` results in a row: Block--> Blocked --the same call: Stop
///                                                                                    +--another call ran--> Going
/// ```
enum Streak {
    /// No call has run yet.
    None,
    /// `Last` gave its result `count` times in a row.
    Going(Last),
    /// `Last` gave its result `limit` times in a row, was blocked once and the model told: the same call once more
    /// ends the run.
    Blocked(Last),
}

impl Streak {
    /// The streak after `check` of `call` under `limit`, and what the rule says: a call that reached the limit is
    /// blocked once, which moves the streak to `Blocked`, and stops the run when it comes again.
    fn check(self, call: &Call, limit: u32) -> (Self, Check) {
        match self {
            Self::Going(last) if limit > 0 && last.count >= limit && last.is(call) => {
                (Self::Blocked(last), Check::Block)
            }
            Self::Blocked(last) if last.is(call) => (Self::Blocked(last), Check::Stop),
            Self::None => (Self::None, Check::Run),
            Self::Going(last) => (Self::Going(last), Check::Run),
            Self::Blocked(last) => (Self::Blocked(last), Check::Run),
        }
    }

    /// The streak after `call` gave `result`: one longer when it is the same call with the same result, else a new
    /// one. A call that ran ends a blocked streak (the blocked call itself is stopped before it runs, so it is another
    /// call that ran), and a blocked streak has no count to lengthen.
    fn record(self, call: &Call, result: &ToolResult) -> Self {
        match self {
            Self::Going(last) if last.goes_on(call, result) => Self::Going(last.again()),
            Self::None | Self::Going(_) | Self::Blocked(_) => {
                Self::Going(Last::first(call, result))
            }
        }
    }
}

/// The rule's state over one run.
pub(crate) struct Repeats {
    /// Identical results in a row before a call is blocked.
    limit: u32,
    /// The streak the run is in.
    streak: Streak,
}

impl Repeats {
    /// A rule with `limit`; a limit of 0 blocks nothing.
    pub(crate) const fn new(limit: u32) -> Self {
        Self {
            limit,
            streak: Streak::None,
        }
    }

    /// The identical results in a row the rule lets pass before it blocks a call.
    pub(crate) const fn limit(&self) -> u32 {
        self.limit
    }

    /// What to do with `call`. [`Check::Block`] is given once per streak: the caller tells the model, and the same
    /// call once more is [`Check::Stop`].
    pub(crate) fn check(&mut self, call: &Call) -> Check {
        let (streak, check) =
            std::mem::replace(&mut self.streak, Streak::None).check(call, self.limit);
        self.streak = streak;
        check
    }

    /// `call` gave `result`.
    pub(crate) fn record(&mut self, call: &Call, result: &ToolResult) {
        self.streak = std::mem::replace(&mut self.streak, Streak::None).record(call, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{CallId, ToolName};

    fn call(name: &str, arguments: &str) -> Call {
        Call {
            id: CallId::new("c"),
            name: ToolName::new(name),
            arguments: arguments.to_owned(),
        }
    }

    fn output(text: &str) -> ToolResult {
        ToolResult::output(text)
    }

    #[test]
    fn two_identical_results_block_the_third_and_the_fourth_stops() {
        let mut rule = Repeats::new(2);
        let read = call("read", r#"{"path":"a"}"#);
        assert_eq!(rule.check(&read), Check::Run, "a first call runs");
        rule.record(&read, &output("x"));
        assert_eq!(rule.check(&read), Check::Run, "one result is no repeat yet");
        rule.record(&read, &output("x"));
        assert_eq!(
            rule.check(&read),
            Check::Block,
            "after two identical results the call is blocked"
        );
        assert_eq!(
            rule.check(&read),
            Check::Stop,
            "the block is given once: the model was told, and the same call ends the run"
        );
    }

    /// A result of `text` that holds one image, named by its hash: the bytes are never compared, so a hash is a name.
    fn with_image(text: &str, hash: u8) -> ToolResult {
        use crate::image::{BlobHash, ImageMedia, ImageRef, ToolImage};
        use crate::units::Bytes;
        ToolResult::Output {
            check: None,
            text: text.to_owned(),
            exit: None,
            images: vec![ToolImage::new(
                "an image",
                ImageRef {
                    sha256: BlobHash::from_bytes([hash; 32]),
                    media: ImageMedia::Png,
                    bytes: Bytes::new(74),
                    width: 8,
                    height: 6,
                },
            )],
        }
    }

    #[test]
    fn the_same_text_with_another_image_is_another_result() {
        let mut rule = Repeats::new(2);
        let snap = call("snap", r#"{"name":"screen"}"#);
        rule.record(&snap, &with_image("snapped", 1));
        rule.record(&snap, &with_image("snapped", 2));
        assert_eq!(
            rule.check(&snap),
            Check::Run,
            "a screen that looks different each time is progress, however alike the words about it"
        );
        rule.record(&snap, &with_image("snapped", 2));
        assert_eq!(
            rule.check(&snap),
            Check::Block,
            "the same image twice is the repeat the rule is for"
        );
    }

    #[test]
    fn another_call_or_another_result_starts_the_count_again() {
        let mut rule = Repeats::new(2);
        let read = call("read", r#"{"path":"a"}"#);
        rule.record(&read, &output("x"));
        rule.record(&read, &output("y"));
        assert_eq!(
            rule.check(&read),
            Check::Run,
            "a changed result is progress, not a repeat"
        );
        rule.record(&read, &output("y"));
        assert_eq!(rule.check(&read), Check::Block, "two results in a row");
        let spaced = call("read", r#"{"path": "a"}"#);
        assert_eq!(
            rule.check(&spaced),
            Check::Run,
            "other argument bytes are another call"
        );
        rule.record(&spaced, &output("y"));
        rule.record(&read, &output("y"));
        assert_eq!(
            rule.check(&read),
            Check::Run,
            "the count started again and the warning with it"
        );
    }

    #[test]
    fn a_blocked_call_stays_blocked_until_another_call_runs() {
        let mut rule = Repeats::new(1);
        let read = call("read", "{}");
        let list = call("list", "{}");
        rule.record(&read, &output("x"));
        assert_eq!(rule.check(&read), Check::Block, "one result is the limit");
        assert_eq!(
            rule.check(&list),
            Check::Run,
            "another call may run while one is blocked"
        );
        assert_eq!(
            rule.check(&read),
            Check::Stop,
            "a call that was checked but did not run leaves the block in place"
        );
        rule.record(&list, &output("y"));
        assert_eq!(
            rule.check(&read),
            Check::Run,
            "another call that ran ended the blocked streak"
        );
    }

    #[test]
    fn a_result_recorded_while_blocked_ends_the_block_and_begins_a_streak_of_one() {
        let mut rule = Repeats::new(2);
        let read = call("read", "{}");
        rule.record(&read, &output("x"));
        rule.record(&read, &output("x"));
        assert_eq!(rule.check(&read), Check::Block, "two results in a row");
        // The rule never lets the blocked call run, so this is not a case a run reaches; the streak it ends is the
        // block, and the new one begins at one, under the limit.
        rule.record(&read, &output("x"));
        assert_eq!(
            rule.check(&read),
            Check::Run,
            "a result after a block starts the count again, with no block left over"
        );
    }

    #[test]
    fn a_limit_of_zero_blocks_nothing() {
        let mut rule = Repeats::new(0);
        let read = call("read", "{}");
        for _ in 0..5 {
            rule.record(&read, &output("x"));
        }
        assert_eq!(rule.check(&read), Check::Run, "no limit, no block");
    }
}
