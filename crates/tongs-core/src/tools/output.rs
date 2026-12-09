//! `ToolOutput`: what a tool that ran hands back.

/// What the model reads after a tool ran: one text, deterministic for the same input (it enters the prefix, design
/// §7.5), and the exit status of a tool that has one. A command that exited non-zero and a search that found nothing
/// are outputs, not errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOutput {
    text: String,
    exit: Option<i32>,
}

impl ToolOutput {
    /// An output holding `text`, with no exit status.
    #[must_use]
    pub fn new(text: String) -> Self {
        Self { text, exit: None }
    }

    /// This output with `exit` as its exit status: the code a command exited with, or 128 + the signal that ended it.
    /// The `tool` entry records it beside the text (design §3.1).
    #[must_use]
    pub fn with_exit(mut self, exit: i32) -> Self {
        self.exit = Some(exit);
        self
    }

    /// The text the model reads.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The exit status, for a tool that has one; `None` for a command that was ended (a timeout) and for every tool
    /// without a process.
    #[must_use]
    pub fn exit(&self) -> Option<i32> {
        self.exit
    }

    /// The text, consuming the output.
    #[must_use]
    pub fn into_text(self) -> String {
        self.text
    }
}
