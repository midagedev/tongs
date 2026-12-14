use std::sync::Arc;

use super::Refusal;
use crate::entry::ErrorName;
use crate::image::ImageRef;
use crate::tools::{Allowance, Said};
use crate::units::{Bytes, Millis};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalAnswer {
    Allowed(Allowance),
    Rejected { why: String },
    Withdrawn,
    Failed { refusal: Refusal },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallOutcome {
    Output {
        exit: Option<i32>,
        bytes: Bytes,
        preview: Arc<str>,
        took: Millis,
        images: Vec<ImageRef>,
        said: Said,
    },
    Failed {
        error: ErrorName,
        refusal: Refusal,
        took: Option<Millis>,
    },
    Rejected {
        why: String,
        remembered: bool,
    },
    Cancelled {
        took: Option<Millis>,
    },
    NotRun,
}

// PIN(2026-12-09): design value — about six lines of a terminal at 80 columns; the event ring holds thousands of
// events, so a preview stays small and the whole text stays in the journal.
pub const PREVIEW: usize = 512;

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
