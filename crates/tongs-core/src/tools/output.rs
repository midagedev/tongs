//! `ToolOutput`: what a tool that ran hands back.

use std::sync::Arc;

use super::check::CheckRecord;
use crate::image::LabeledImage;
use crate::outbox::Post;
use crate::sight::Sees;
use crate::todo::TodoList;

/// The longest line a [`Said::Line`] keeps, in bytes.
// PIN(2026-12-13): design value, the same bound as a call event's preview (`events::PREVIEW`, 512): a surface shows one
// row of it, and the event ring holds thousands of events.
const SAID_MAX: usize = 512;

/// What a call that failed has to say for itself: one line a surface shows beside the call's row, so a person can tell a
/// refusal from a slip without waiting for the model to speak (design §11.4). It is for the person only: the model reads
/// the whole text in the `tool` entry, which this never changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Said {
    /// Nothing to add: the call did not fail, or has no line worth a row.
    #[default]
    Nothing,
    /// The last line a command wrote, trimmed and cut to a bound: stdout and stderr come through one pipe in arrival
    /// order, so this is the last of the two together, and an error comes last in nearly every command.
    Line(Arc<str>),
    /// The sandbox may have refused the command: the forms of its hint a person's screen has, the longer first
    /// ([`super::Sandbox::hint_forms`]).
    Sandbox([&'static str; 2]),
}

impl Said {
    /// The line `text` is, trimmed and cut at a character's start to the bound; [`Said::Nothing`] for text that is blank.
    #[must_use]
    pub fn line(text: &str) -> Self {
        let text = text.trim();
        if text.is_empty() {
            return Self::Nothing;
        }
        let end = text.floor_char_boundary(SAID_MAX);
        Self::Line(Arc::from(text.get(..end).unwrap_or_default()))
    }
}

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
    /// What a person is told beside the call's row when it failed.
    said: Said,
    /// The list a `todo` call set: the run compares it with the list before the call, says `unchanged:` when they are
    /// the same, and tells the surfaces ([`crate::events::Event::Todo`]).
    todo: Option<Arc<TodoList>>,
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
            said: Said::Nothing,
            todo: None,
        }
    }

    /// This output with `list` as the list the call set (the `todo` tool).
    #[must_use]
    pub fn with_todo(mut self, list: Arc<TodoList>) -> Self {
        self.todo = Some(list);
        self
    }

    /// The list the call set, for a `todo` call.
    #[must_use]
    pub fn todo(&self) -> Option<&Arc<TodoList>> {
        self.todo.as_ref()
    }

    /// This output with `text` in place of the text the model reads.
    #[must_use]
    pub fn with_text(mut self, text: String) -> Self {
        self.text = text;
        self
    }

    /// This output with `said` as what a person is told beside the call's row; the text the model reads is unchanged.
    #[must_use]
    pub fn with_said(mut self, said: Said) -> Self {
        self.said = said;
        self
    }

    /// What a person is told beside the call's row when it failed.
    #[must_use]
    pub const fn said(&self) -> &Said {
        &self.said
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_said_is_trimmed_and_a_blank_one_says_nothing() {
        assert_eq!(
            Said::line("  cp: cannot stat 'a'\t"),
            Said::Line(Arc::from("cp: cannot stat 'a'")),
            "the line is trimmed"
        );
        assert_eq!(Said::line(""), Said::Nothing, "no text, nothing said");
        assert_eq!(Said::line(" \t "), Said::Nothing, "blank is nothing");
    }

    #[test]
    fn a_line_said_is_cut_at_a_characters_start_to_the_bound() {
        let long = "x".repeat(SAID_MAX + 40);
        let Said::Line(line) = Said::line(&long) else {
            panic!("a long line is said");
        };
        assert_eq!(line.len(), SAID_MAX, "cut to the bound");
        // A two-byte character across the bound is left out whole, never split.
        let wide = format!("{}é", "a".repeat(SAID_MAX - 1));
        let Said::Line(line) = Said::line(&wide) else {
            panic!("a wide line is said");
        };
        assert_eq!(
            line.len(),
            SAID_MAX - 1,
            "the character that crosses the bound goes whole"
        );
    }

    #[test]
    fn an_output_says_nothing_until_a_tool_gives_it_something_to_say() {
        let output = ToolOutput::new("ok".to_owned());
        assert_eq!(output.said(), &Said::Nothing, "the default is nothing");
        let output = output.with_said(Said::line("no"));
        assert_eq!(output.said(), &Said::Line(Arc::from("no")));
        assert_eq!(output.text(), "ok", "the model's text is not touched");
    }
}
