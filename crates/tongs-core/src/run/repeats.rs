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

/// The rule's state over one run.
pub(crate) struct Repeats {
    /// Identical results in a row before a call is blocked.
    limit: u32,
    /// The last call that ran or failed.
    last: Option<Last>,
    /// Whether the last call was blocked once already.
    told: bool,
}

impl Repeats {
    /// A rule with `limit`; a limit of 0 blocks nothing.
    pub(crate) const fn new(limit: u32) -> Self {
        Self {
            limit,
            last: None,
            told: false,
        }
    }

    /// What to do with `call`.
    pub(crate) fn check(&self, call: &Call) -> Check {
        match &self.last {
            Some(last) if self.limit > 0 && last.count >= self.limit && same(last, call) => {
                if self.told { Check::Stop } else { Check::Block }
            }
            Some(_) | None => Check::Run,
        }
    }

    /// `call` was blocked and the model told.
    pub(crate) fn told(&mut self) {
        self.told = true;
    }

    /// `call` gave `result`.
    pub(crate) fn record(&mut self, call: &Call, result: &ToolResult) {
        if let Some(last) = &mut self.last
            && same(last, call)
            && last.result == *result
        {
            last.count = last.count.saturating_add(1);
            return;
        }
        self.told = false;
        self.last = Some(Last {
            tool: call.name.as_str().to_owned(),
            arguments: call.arguments.clone(),
            result: result.clone(),
            count: 1,
        });
    }
}

/// Whether `call` is the one `last` holds: the same name and the same argument bytes.
fn same(last: &Last, call: &Call) -> bool {
    last.tool == call.name.as_str() && last.arguments == call.arguments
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
        ToolResult::Output {
            text: text.to_owned(),
            exit: None,
        }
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
        rule.told();
        assert_eq!(
            rule.check(&read),
            Check::Stop,
            "once told, the same call ends the run"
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
        rule.told();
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
    fn a_limit_of_zero_blocks_nothing() {
        let mut rule = Repeats::new(0);
        let read = call("read", "{}");
        for _ in 0..5 {
            rule.record(&read, &output("x"));
        }
        assert_eq!(rule.check(&read), Check::Run, "no limit, no block");
    }
}
