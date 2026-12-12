//! `ToolOutput`: what a tool that ran hands back.

use super::check::CheckRecord;
use crate::image::LabeledImage;
use crate::outbox::Post;
use crate::sight::Sees;

/// What the model reads after a tool ran: one text, deterministic for the same input (it enters the prefix, design
/// §7.5), the exit status of a tool that has one, and the images it returned, each with the label the model reads
/// before it. A command that exited non-zero and a search that found nothing are outputs, not errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOutput {
    text: String,
    exit: Option<i32>,
    images: Vec<LabeledImage>,
    post: Option<Post>,
    /// Boxed: a tool's error holds the output it had produced when it stopped, and a record is as long as the whole of the
    /// rest, so an unboxed one makes every `Result` of every tool larger.
    check: Option<Box<CheckRecord>>,
}

impl ToolOutput {
    /// An output holding `text`, with no exit status.
    #[must_use]
    pub fn new(text: String) -> Self {
        Self {
            text,
            exit: None,
            images: Vec::new(),
            post: None,
            check: None,
        }
    }

    /// This output with `post` as the line the call wrote to the outbox: the run says so as an event
    /// ([`crate::events::Event::Posted`]).
    #[must_use]
    pub fn with_post(mut self, post: Post) -> Self {
        self.post = Some(post);
        self
    }

    /// This output with `check` as the record of the check of the file the call wrote: the `tool` entry keeps it beside
    /// the result.
    #[must_use]
    pub fn with_check(mut self, check: CheckRecord) -> Self {
        self.check = Some(Box::new(check));
        self
    }

    /// The check of the file the call wrote, when one ran.
    #[must_use]
    pub fn check(&self) -> Option<&CheckRecord> {
        self.check.as_deref()
    }

    /// The line the call wrote to the outbox, when it wrote one.
    #[must_use]
    pub const fn post(&self) -> Option<&Post> {
        self.post.as_ref()
    }

    /// This output with `exit` as its exit status: the code a command exited with, or 128 + the signal that ended it.
    /// The `tool` entry records it beside the text (design §3.1).
    #[must_use]
    pub fn with_exit(mut self, exit: i32) -> Self {
        self.exit = Some(exit);
        self
    }

    /// This output with `images` after its text, in order. The `tool` entry records each with its label and the
    /// session keeps the bytes in a blob file; the model reads them in the user message that follows the turn's last
    /// tool message (the vision design §b), never in the tool message. `sees` is the proof that the engine takes
    /// images ([`crate::sight::Sight::sees`]): a tool that has none cannot call this, so no image is made for an engine
    /// that does not take one.
    #[must_use]
    pub fn with_images(mut self, _sees: Sees, images: Vec<LabeledImage>) -> Self {
        self.images = images;
        self
    }

    /// The images the tool returned, in order.
    #[must_use]
    pub fn images(&self) -> &[LabeledImage] {
        &self.images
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

    /// The text and the images, consuming the output.
    #[must_use]
    pub fn into_parts(self) -> (String, Vec<LabeledImage>) {
        (self.text, self.images)
    }
}
