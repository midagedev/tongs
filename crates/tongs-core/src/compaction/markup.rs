//! The rule that says a text answer to a summary request is no summary (design §8, "The second ask").
//!
//! A model asked for a summary can answer with a tool call written as text: the markup a template renders a call
//! with, in the answer's own text, with no call in the answer's call list. The engine reads it as text, so the answer
//! looks like a summary and would be stored as one. The rule: remove every block of tool-call markup (an unclosed block
//! runs to the end of the text); the text is no summary when it opens with such a block, or when fewer than
//! [`MIN_SUMMARY_CHARS`] characters other than white space remain. A text that quotes a tag inside a longer answer
//! stays a summary: the rule reads what is left, not whether a tag was named.
//!
//! The forms are the ones a template writes a call in, named by their text and never by who writes them:
//!
//! | form | opens | closes |
//! |---|---|---|
//! | tagged call | `<tool_call>` | `</tool_call>` |
//! | tagged function | `<function=NAME>` (`NAME` of letters, digits, `_`, `.` and `-`) | `</function>` |
//! | piped call | `<\|tool_call\|>` | `<\|/tool_call\|>` |
//! | bracketed call | `[TOOL_CALL]` | `[/TOOL_CALL]` |

/// The fewest characters other than white space a summary holds once its tool-call markup is removed.
// PIN(2026-12-13): 40 [m: measured on one local model, 2026-12-13: the 36 text answers to summary requests, no
// call among them: the rule rejected the 2 answers that were markup alone (111 and 169 characters whole, none left once the
// markup was removed) and accepted the other 34, the shortest 257 characters; 0 false rejects. A fit on one model's 36
// answers, not a proof for another template]. Red line: `tests::the_rule_at_the_boundary_of_forty`.
pub const MIN_SUMMARY_CHARS: usize = 40;

/// Why a text answer is no summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotASummary {
    /// A tool call written as text: the text opens with a block of tool-call markup, or fewer than
    /// [`MIN_SUMMARY_CHARS`] characters are left once the blocks are removed from a text that held one.
    Marked,
    /// Plain text that is too short to stand for a conversation: fewer than [`MIN_SUMMARY_CHARS`] characters other than
    /// white space, and no markup in it.
    Short {
        /// How many characters other than white space it holds.
        chars: usize,
    },
}

/// Whether `text` cannot stand as a summary, and why: `None` for a text that can.
///
/// The text is the model's, as a summary would store it ([`super::body`]); an empty text is [`NotASummary::Short`] with
/// no characters, which a caller that refuses an empty answer by its own name never asks.
#[must_use]
pub fn not_a_summary(text: &str) -> Option<NotASummary> {
    let mut rest = text;
    let mut chars = 0_usize;
    let mut held_a_block = false;
    let mut opens = false;
    while let Some(block) = first_block(rest) {
        // Only the first block can open the text: what stands before a later one is text.
        opens = opens || (!held_a_block && block.before.trim().is_empty());
        held_a_block = true;
        chars = chars.saturating_add(non_space(block.before));
        rest = block.after;
    }
    chars = chars.saturating_add(non_space(rest));
    if opens || (held_a_block && chars < MIN_SUMMARY_CHARS) {
        return Some(NotASummary::Marked);
    }
    (chars < MIN_SUMMARY_CHARS).then_some(NotASummary::Short { chars })
}

/// How many characters of `text` are not white space.
fn non_space(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

/// A block of markup found in a text: what stands before it, and what stands after it.
struct Block<'a> {
    /// The text before the block's opening.
    before: &'a str,
    /// The text after the block's closing; empty when the block was never closed.
    after: &'a str,
}

/// One form a block is written in.
#[derive(Clone, Copy)]
enum Form {
    /// An opening and a closing that are each one fixed string.
    Fixed {
        /// What opens the block.
        open: &'static str,
        /// What closes it.
        close: &'static str,
    },
    /// `<function=NAME>` with a name, closed by [`FUNCTION_CLOSE`].
    Function,
}

/// The forms, in no order: the first block of a text is the one that starts earliest.
const FORMS: [Form; 4] = [
    Form::Fixed {
        open: "<tool_call>",
        close: "</tool_call>",
    },
    Form::Function,
    Form::Fixed {
        open: "<|tool_call|>",
        close: "<|/tool_call|>",
    },
    Form::Fixed {
        open: "[TOOL_CALL]",
        close: "[/TOOL_CALL]",
    },
];

/// What a tagged function's opening starts with.
const FUNCTION_OPEN: &str = "<function=";

/// What closes a tagged function.
const FUNCTION_CLOSE: &str = "</function>";

/// The first block of `text`, the one whose opening starts earliest.
fn first_block(text: &str) -> Option<Block<'_>> {
    FORMS
        .iter()
        .filter_map(|form| form.find_in(text))
        .min_by_key(|block| block.before.len())
}

impl Form {
    /// The first block of this form in `text`.
    fn find_in(self, text: &str) -> Option<Block<'_>> {
        match self {
            Self::Fixed { open, close } => {
                let (before, from) = text.split_at_checked(text.find(open)?)?;
                let body = from.strip_prefix(open)?;
                Some(Block {
                    before,
                    after: after_close(body, close),
                })
            }
            Self::Function => text.match_indices(FUNCTION_OPEN).find_map(|(at, _)| {
                let (before, from) = text.split_at_checked(at)?;
                let named = from.strip_prefix(FUNCTION_OPEN)?;
                let end = named.find(|c: char| !is_name(c)).unwrap_or(named.len());
                let (name, tail) = named.split_at_checked(end)?;
                // An opening with no name, or one the `>` does not close, is no block: the search goes on.
                let body = tail.strip_prefix('>').filter(|_| !name.is_empty())?;
                Some(Block {
                    before,
                    after: after_close(body, FUNCTION_CLOSE),
                })
            }),
        }
    }
}

/// A character a tagged function's name may hold.
fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// What stands after the first `close` of `body`; empty when there is none, so an unclosed block runs to the end.
fn after_close<'a>(body: &'a str, close: &str) -> &'a str {
    body.split_once(close).map_or("", |(_, after)| after)
}

#[cfg(test)]
mod tests;
