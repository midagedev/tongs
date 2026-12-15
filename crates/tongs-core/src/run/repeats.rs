use crate::engine::Call;
use crate::entry::ToolResult;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Check {
    Run,
    Block,
    Stop,
}

struct Last {
    tool: String,
    arguments: String,
    result: ToolResult,
    count: u32,
}

impl Last {
    fn first(call: &Call, result: &ToolResult) -> Self {
        Self {
            tool: call.name.as_str().to_owned(),
            arguments: call.arguments.clone(),
            result: result.clone(),
            count: 1,
        }
    }

    fn is(&self, call: &Call) -> bool {
        self.tool == call.name.as_str() && self.arguments == call.arguments
    }

    fn goes_on(&self, call: &Call, result: &ToolResult) -> bool {
        self.is(call) && self.result == *result
    }

    fn again(self) -> Self {
        Self {
            count: self.count.saturating_add(1),
            ..self
        }
    }
}

enum Streak {
    None,
    Going(Last),
    Blocked { last: Last, model_read_block: bool },
}

impl Streak {
    fn check(self, call: &Call, limit: u32) -> (Self, Check) {
        match self {
            Self::Going(last) if limit > 0 && last.count >= limit && last.is(call) => (
                Self::Blocked {
                    last,
                    model_read_block: false,
                },
                Check::Block,
            ),
            Self::Blocked {
                last,
                model_read_block,
            } if last.is(call) => {
                let check = if model_read_block {
                    Check::Stop
                } else {
                    Check::Block
                };
                (
                    Self::Blocked {
                        last,
                        model_read_block,
                    },
                    check,
                )
            }
            Self::None => (Self::None, Check::Run),
            Self::Going(_) | Self::Blocked { .. } => (self, Check::Run),
        }
    }

    fn model_turn(self) -> Self {
        match self {
            Self::Blocked { last, .. } => Self::Blocked {
                last,
                model_read_block: true,
            },
            Self::None | Self::Going(_) => self,
        }
    }

    fn record(self, call: &Call, result: &ToolResult) -> Self {
        match self {
            Self::Going(last) if last.goes_on(call, result) => Self::Going(last.again()),
            Self::None | Self::Going(_) | Self::Blocked { .. } => {
                Self::Going(Last::first(call, result))
            }
        }
    }
}

pub(crate) struct Repeats {
    limit: u32,
    streak: Streak,
}

impl Repeats {
    pub(crate) const fn new(limit: u32) -> Self {
        Self {
            limit,
            streak: Streak::None,
        }
    }

    pub(crate) const fn limit(&self) -> u32 {
        self.limit
    }

    pub(crate) fn check(&mut self, call: &Call) -> Check {
        let (streak, check) =
            std::mem::replace(&mut self.streak, Streak::None).check(call, self.limit);
        self.streak = streak;
        check
    }

    // WHY: the calls of one model turn were written before any of their results, so a block is a warning only to the turn after it.
    pub(crate) fn model_turn(&mut self) {
        self.streak = std::mem::replace(&mut self.streak, Streak::None).model_turn();
    }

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
            Check::Block,
            "a call of the same model turn was written before the block could be read"
        );
        rule.model_turn();
        assert_eq!(
            rule.check(&read),
            Check::Stop,
            "the model read the block, and the same call ends the run"
        );
    }

    #[test]
    fn a_turn_of_many_identical_calls_is_blocked_and_not_stopped() {
        let mut rule = Repeats::new(2);
        let read = call("read", r#"{"path":"a"}"#);
        rule.model_turn();
        let checks: Vec<Check> = (0..5)
            .map(|_| {
                let check = rule.check(&read);
                if check == Check::Run {
                    rule.record(&read, &output("x"));
                }
                check
            })
            .collect();
        assert_eq!(
            checks,
            [
                Check::Run,
                Check::Run,
                Check::Block,
                Check::Block,
                Check::Block
            ],
            "five copies in one turn run twice and are blocked three times"
        );
    }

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
        rule.model_turn();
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
