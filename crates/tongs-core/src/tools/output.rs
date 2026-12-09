//! `ToolOutput`: what a tool that ran hands back.

/// What the model reads after a tool ran: one text, deterministic for the same input (it enters the prefix, design
/// §7.5). A command that exited non-zero and a search that found nothing are outputs, not errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOutput {
    text: String,
}

impl ToolOutput {
    /// An output holding `text`.
    #[must_use]
    pub fn new(text: String) -> Self {
        Self { text }
    }

    /// The text the model reads.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text, consuming the output.
    #[must_use]
    pub fn into_text(self) -> String {
        self.text
    }
}
