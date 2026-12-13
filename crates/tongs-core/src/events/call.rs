//! What the call events carry: the host's answer to an approval request and what became of a call (design §6.2, §12).

use std::sync::Arc;

use super::Refusal;
use crate::entry::ErrorName;
use crate::image::ImageRef;
use crate::tools::{Allowance, Said};
use crate::units::{Bytes, Millis};

/// The host's answer to an approval request, or why none came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalAnswer {
    /// Allowed: [`Allowance::Once`] for this call, or [`Allowance::Always`] with the key every later call it covers
    /// is let through by (a `policy` entry records it).
    Allowed(Allowance),
    /// Rejected, once or always, with the host's reason; the call's `tool` entry is `rejected`.
    Rejected {
        /// The reason, in the host's words.
        why: String,
    },
    /// Withdrawn: the run's token fired, or the host cancelled the pending request.
    Withdrawn,
    /// No answer could be had; the run fails `approval_transport`.
    Failed {
        /// The approver's error, as a person reads it.
        refusal: Refusal,
    },
}

/// What became of a call, as its `tool` entry records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallOutcome {
    /// It ran and returned. The model reads the whole text in the `tool` entry.
    Output {
        /// The exit status, for a tool that has one.
        exit: Option<i32>,
        /// The text's length.
        bytes: Bytes,
        /// The text's start: at most [`PREVIEW`] bytes, cut at a character's start.
        preview: Arc<str>,
        /// From [`super::Event::CallStarted`] to its end, by the clock seat.
        took: Millis,
        /// The images it returned, in order: what a person's screen says of them (format, size) without their bytes,
        /// which are in the session's blob files and never in an event.
        images: Vec<ImageRef>,
        /// What a person is told beside the row of a call that failed (a command that exited non-zero): the last line it
        /// wrote, or the sandbox's short hint. For a screen only: the `tool` entry and the model's text do not hold it.
        said: Said,
    },
    /// It was refused or failed with a named error: unknown, bad arguments, outside the work folder, the tool's own
    /// failure, a repeat that was not run. The model reads the error's text for it in the `tool` entry; a person reads
    /// `refusal`.
    Failed {
        /// The error's name, as the `tool` entry carries it.
        error: ErrorName,
        /// The error as a person reads it, `<name>: <what> — <next step>`.
        refusal: Refusal,
        /// How long it ran, when it had started.
        took: Option<Millis>,
    },
    /// The host rejected it.
    Rejected {
        /// The reason, in the host's words.
        why: String,
        /// Whether an earlier "reject always" answered rather than a fresh request.
        remembered: bool,
    },
    /// The token fired before or while it ran.
    Cancelled {
        /// How long it ran, when it had started.
        took: Option<Millis>,
    },
    /// It was not run: a call after one whose rejection, approval failure or repeat ended its turn.
    NotRun,
}

/// The longest preview a [`CallOutcome::Output`] carries.
// PIN(2026-12-09): design value — about six lines of a terminal at 80 columns; the event ring holds thousands of
// events, so a preview stays small and the whole text stays in the journal.
pub const PREVIEW: usize = 512;

/// The start of `text`, at most [`PREVIEW`] bytes, cut at a character's start.
pub(crate) fn preview(text: &str) -> Arc<str> {
    let mut end = text.len().min(PREVIEW);
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    Arc::from(text.get(..end).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_is_bounded_and_cut_at_a_character() {
        assert_eq!(&*preview("short"), "short", "a short text is whole");
        let long = "a".repeat(PREVIEW + 10);
        assert_eq!(
            preview(&long).len(),
            PREVIEW,
            "a long text is cut at the bound"
        );
        let wide = format!("{}é", "a".repeat(PREVIEW - 1));
        assert_eq!(
            preview(&wide).len(),
            PREVIEW - 1,
            "a two-byte character across the bound is left out whole, never split"
        );
    }
}
