//! A tool call's row as plain text, for a command that draws no screen (`tongs run`): the same row the chat draws, from
//! the same function, with no colour and no cursor movement. The row's glyph, the words of its end and its time are
//! the cards' ([`crate::cards::tool_done`]); this only chooses the palette that writes no style and the width the row is
//! cut to.

use crate::cards::{Took, ToolEnd, tool_done};
use crate::event::{ToolOutcome, UiImage};
use crate::style::{Depth, Palette, Theme};

/// The row of a finished tool call, as the chat's scrollback shows it, without styles and cut to `width` cells:
/// `✓ read src/lib.rs  12 ms`, `⊘ write notes.txt  needs approval`. `took_ms` is the time the core measured, when it did;
/// a call that did not run shows none. A call that returned `images` says what they are, as the chat's row does
/// (`✓ read shot.png  png 1280x800 · 94 KiB  12 ms`), and never shows the picture.
#[must_use]
pub fn tool_row(
    name: &str,
    command: Option<&str>,
    outcome: &ToolOutcome,
    took_ms: Option<u64>,
    images: &[UiImage],
    width: u16,
) -> String {
    let took = match took_ms {
        Some(ms) if outcome.ran() => Took::Measured(ms),
        Some(_) | None => Took::None,
    };
    let end = ToolEnd::Outcome(outcome.clone());
    let palette = Palette::new(Theme::Dark, Depth::NoColor);
    tool_done(name, command, &end, took, images, width, palette).plain()
}

#[cfg(test)]
mod tests {
    use super::tool_row;
    use crate::event::ToolOutcome;

    #[test]
    fn a_row_is_the_chats_row_in_plain_text() {
        let done = ToolOutcome::Done { exit: Some(0) };
        assert_eq!(
            tool_row("read", Some("src/lib.rs"), &done, Some(12), &[], 80),
            "✓ read src/lib.rs  12 ms"
        );
        let failed = ToolOutcome::Done { exit: Some(101) };
        assert_eq!(
            tool_row("shell", Some("cargo test"), &failed, Some(3_000), &[], 80),
            "✗ shell cargo test  exit 101  3s"
        );
    }

    #[test]
    fn a_refused_call_shows_its_words_and_no_time() {
        let row = tool_row(
            "write",
            Some("notes.txt"),
            &ToolOutcome::NeedsApproval,
            Some(5),
            &[],
            80,
        );
        assert_eq!(row, "⊘ write notes.txt  needs approval");
        for outcome in [
            ToolOutcome::Rejected,
            ToolOutcome::DeniedByRule,
            ToolOutcome::PlanMode,
            ToolOutcome::NotRun,
        ] {
            assert!(
                !tool_row("write", None, &outcome, Some(5), &[], 80).contains("ms"),
                "{outcome:?}: a call that did not run has no time"
            );
        }
    }

    #[test]
    fn a_command_too_long_for_the_width_is_cut_and_the_end_stays() {
        let row = tool_row(
            "shell",
            Some(&"x".repeat(200)),
            &ToolOutcome::NeedsApproval,
            None,
            &[],
            40,
        );
        assert!(row.ends_with("needs approval"), "{row}");
        assert!(row.chars().count() <= 40, "{row}");
    }
}
