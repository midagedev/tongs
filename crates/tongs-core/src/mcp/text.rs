use std::fmt;

use crate::tools::Capture;
use crate::units::Bytes;

// PIN(2026-12-10): design value; enough to recognise a name by its start, short enough for one terminal line, and
// longer than any name a tool name could be (64 bytes), so a name that is merely misspelt is kept whole.
const LISTED_TEXT_BYTES: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capped(String);

impl Capped {
    #[must_use]
    pub fn new(text: &str, cap: Bytes) -> Self {
        let mut capture = Capture::new(usize::try_from(cap.get()).unwrap_or(usize::MAX));
        capture.push(text.as_bytes());
        let kept = capture.finish();
        if kept.dropped_bytes == 0 {
            return Self(kept.head);
        }
        let break_after_head = if kept.head.ends_with('\n') { "" } else { "\n" };
        Self(format!(
            "{}{break_after_head}[... {} of {} output bytes not shown ...]\n{}",
            kept.head, kept.dropped_bytes, kept.total_bytes, kept.tail
        ))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<Capped> for String {
    fn from(capped: Capped) -> Self {
        capped.0
    }
}

impl fmt::Display for Capped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedText(String);

impl ListedText {
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self(head_and_count(name, LISTED_TEXT_BYTES))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ListedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub(super) fn head_and_count(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    with_count(text.get(..end).unwrap_or_default(), text.len() - end)
}

pub(super) fn with_count(head: &str, left_out: usize) -> String {
    if left_out == 0 {
        head.to_owned()
    } else {
        format!("{head}… {left_out} more bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_result_keeps_its_head_and_tail_and_names_the_rest() {
        let text = format!("{}{}", "a".repeat(50), "b".repeat(50));
        let out = Capped::new(&text, Bytes::new(20));
        assert_eq!(
            out.as_str(),
            format!(
                "{}\n[... 80 of 100 output bytes not shown ...]\n{}",
                "a".repeat(10),
                "b".repeat(10)
            ),
            "10 bytes of head, 10 of tail, 80 named"
        );
        assert_eq!(
            Capped::new("short", Bytes::new(20)).as_str(),
            "short",
            "a result under the cap is whole"
        );
    }

    #[test]
    fn a_listed_name_is_kept_whole_to_its_bound_and_counted_past_it() {
        let at_bound = "n".repeat(LISTED_TEXT_BYTES);
        assert_eq!(
            ListedText::new(&at_bound).as_str(),
            at_bound,
            "a name at the bound is whole"
        );
        let over = format!("{at_bound}x");
        assert_eq!(
            ListedText::new(&over).as_str(),
            format!("{at_bound}… 1 more bytes"),
            "one byte over: the head and the count of what was left out"
        );
        let megabytes = "z".repeat(16 * 1024 * 1024);
        assert!(
            ListedText::new(&megabytes).as_str().len() < LISTED_TEXT_BYTES + 32,
            "what a server sends whole is not what an error keeps"
        );
    }

    #[test]
    fn a_cut_never_falls_inside_a_character() {
        let text = format!("{}é{}", "a".repeat(LISTED_TEXT_BYTES - 1), "b".repeat(10));
        assert_eq!(
            ListedText::new(&text).as_str(),
            format!("{}… 12 more bytes", "a".repeat(LISTED_TEXT_BYTES - 1)),
            "the whole character and the ten after it are counted as left out"
        );
    }
}
