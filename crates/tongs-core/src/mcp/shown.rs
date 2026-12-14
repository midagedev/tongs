use std::fmt;

use super::text::with_count;

// PIN(2026-12-10): design value; about 25 rows of an 80-column terminal, enough to read a query, a path and a short
// body, and a longer text is a file's worth that no one reviews on a card. The count after the cut says how much more.
const MAX_SHOWN: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownArguments(String);

impl ShownArguments {
    #[must_use]
    pub fn new(arguments: &str) -> Self {
        let mut showing = ShowingArguments::default();
        showing.push(arguments);
        showing.shown()
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ShownArguments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct ShowingArguments {
    scan: Scan,
    head: String,
    left_out: usize,
}

impl ShowingArguments {
    pub fn push(&mut self, piece: &str) {
        for c in piece.chars() {
            let (next, shown) = self.scan.step(c);
            self.scan = next;
            match shown {
                Piece::Skip => {}
                Piece::Keep(kept) => self.keep(kept),
                Piece::Hidden(hidden) => hidden.escape_unicode().for_each(|c| self.keep(c)),
            }
        }
    }

    fn keep(&mut self, c: char) {
        if self.left_out == 0 && self.head.len() + c.len_utf8() <= MAX_SHOWN {
            self.head.push(c);
        } else {
            self.left_out += c.len_utf8();
        }
    }

    #[must_use]
    pub fn shown(&self) -> ShownArguments {
        ShownArguments(with_count(&self.head, self.left_out))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Scan {
    #[default]
    Between,
    InString,
    AfterBackslash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    Skip,
    Keep(char),
    Hidden(char),
}

impl Scan {
    fn step(self, c: char) -> (Self, Piece) {
        match (self, c) {
            (Self::Between, ' ' | '\t' | '\n' | '\r') => (Self::Between, Piece::Skip),
            (Self::Between, '"') => (Self::InString, Piece::Keep('"')),
            (Self::Between, other) => (Self::Between, Piece::of(other)),
            (Self::InString, '\\') => (Self::AfterBackslash, Piece::Keep('\\')),
            (Self::InString, '"') => (Self::Between, Piece::Keep('"')),
            (Self::InString | Self::AfterBackslash, other) => (Self::InString, Piece::of(other)),
        }
    }
}

impl Piece {
    fn of(c: char) -> Self {
        if hidden(c) {
            Self::Hidden(c)
        } else {
            Self::Keep(c)
        }
    }
}

pub(crate) fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(arguments: &str) -> String {
        ShownArguments::new(arguments).to_string()
    }

    #[test]
    fn whitespace_between_tokens_goes_and_a_strings_own_bytes_stay() {
        assert_eq!(
            shown("{\n  \"a\" : [1,\t2.50],\r\n  \"b\": \"x  y\"\n}"),
            r#"{"a":[1,2.50],"b":"x  y"}"#,
            "the line is the arguments without the whitespace between tokens: spaces inside a string, the order and the \
             spelling of 2.50 are the model's"
        );
    }

    #[test]
    fn an_escaped_quote_does_not_end_the_string() {
        assert_eq!(
            shown(r#"{"a": "say \"hi\"  there\\", "b": 1}"#),
            r#"{"a":"say \"hi\"  there\\","b":1}"#,
            "the two spaces after the escaped quote are inside the string; the doubled backslash ends the escape, so the \
             next quote ends the string"
        );
        assert_eq!(
            shown(r#"{"a": "one \"  quoted", "b": 1}"#),
            r#"{"a":"one \"  quoted","b":1}"#,
            "a single escaped quote must not end the string either: its trailing spaces are the string's own bytes"
        );
    }

    #[test]
    fn a_hidden_character_is_its_code_point_and_an_escape_the_model_wrote_stays_as_written() {
        let model = "{\"a\":\"\u{202e}evil\u{7f}\u{85}\u{200b}\u{e0041}\",\"b\":\"\\u001b[31m\"}";
        assert_eq!(
            shown(model),
            r#"{"a":"\u{202e}evil\u{7f}\u{85}\u{200b}\u{e0041}","b":"\u001b[31m"}"#,
            "a raw bidi override, DEL, a C1 control, a zero-width space and a tag character are visible as code points; \
             the model's own JSON escape keeps its form, so the two can be told apart"
        );
        assert_eq!(
            shown("{\"a\":\"é한 ☃\"}"),
            "{\"a\":\"é한 ☃\"}",
            "a letter, a Hangul syllable, a space and a symbol are not hidden"
        );
    }

    #[test]
    fn a_long_argument_list_keeps_its_head_and_counts_what_is_left_out() {
        let at_cap = format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_SHOWN - 8));
        assert_eq!(at_cap.len(), MAX_SHOWN, "the fixture is exactly at the cap");
        assert_eq!(shown(&at_cap), at_cap, "a line at the cap is whole");
        let over = format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_SHOWN - 8 + 3));
        let cut = shown(&over);
        assert_eq!(
            cut,
            format!(
                "{}… 3 more bytes",
                over.get(..MAX_SHOWN).unwrap_or_default()
            ),
            "three bytes over: the first 2048 and the count of the three"
        );
        let huge = format!("{{\"a\":\"{}\"}}", "y".repeat(16 * 1024 * 1024));
        assert!(
            shown(&huge).len() < MAX_SHOWN + 32,
            "a megabyte of arguments is not a megabyte of card"
        );
    }

    fn showing(pieces: &[&str]) -> String {
        let mut showing = ShowingArguments::default();
        for piece in pieces {
            showing.push(piece);
        }
        showing.shown().to_string()
    }

    #[test]
    fn pieces_cut_anywhere_show_the_line_the_whole_text_shows() {
        let multibyte = format!(
            "{{\"a\":\"é한{}☃\",\"b\": [1, 2]}}",
            "x".repeat(MAX_SHOWN - 12)
        );
        for text in [
            "{\"a\" : \"x  y\", \"b\": \"say \\\"hi\\\"  there\\\\\"}",
            "{\"a\":\"\u{202e}evil\u{7f}\u{200b}\",\"b\":\"\\u001b[31m\"}",
            "not json \"a b\" \u{9b}",
            multibyte.as_str(),
        ] {
            let whole = shown(text);
            for (at, _) in text.char_indices().chain([(text.len(), ' ')]) {
                let (head, tail) = text.split_at(at);
                assert_eq!(
                    showing(&[head, tail]),
                    whole,
                    "cut at byte {at} of {text:?}: the state of the scan, not the piece, decides what a character shows as"
                );
            }
            let each: Vec<String> = text.chars().map(String::from).collect();
            let each: Vec<&str> = each.iter().map(String::as_str).collect();
            assert_eq!(showing(&each), whole, "one character at a time: {text:?}");
        }
    }

    #[test]
    fn what_streams_in_is_never_held_past_the_line_the_card_shows() {
        let mut showing = ShowingArguments::default();
        let opening = "{\"a\":\"";
        showing.push(opening);
        let piece = "y".repeat(64 * 1024);
        for _ in 0..256 {
            showing.push(&piece);
        }
        assert!(
            showing.head.len() <= MAX_SHOWN,
            "16 MiB streamed, {} bytes held",
            showing.head.len()
        );
        assert_eq!(
            showing.left_out,
            opening.len() + 256 * piece.len() - MAX_SHOWN,
            "the count is every byte of the compact line past the head, so the card's `… N more bytes` is whole"
        );
        let shown = showing.shown().to_string();
        assert!(
            shown.ends_with(&format!("… {} more bytes", showing.left_out)),
            "the line the card shows says how much was left out: {}",
            shown.get(MAX_SHOWN..).unwrap_or_default()
        );
    }

    #[test]
    fn the_cut_counts_the_compact_line_not_the_whitespace_that_was_left_out() {
        let spaced = format!("{{   \"a\"   :   \"{}\"   }}", "x".repeat(MAX_SHOWN - 8));
        assert_eq!(
            shown(&spaced).len(),
            MAX_SHOWN,
            "the whitespace between tokens is not shown and not counted, so this fits"
        );
    }

    #[test]
    fn text_that_is_not_json_is_shown_by_the_same_rules_and_never_fails() {
        assert_eq!(
            shown("not json \"a b\" \u{9b}"),
            "notjson\"a b\"\\u{9b}",
            "outside a string whitespace goes; a hidden character is a code point everywhere"
        );
        assert_eq!(shown(""), "", "nothing is nothing");
        assert_eq!(
            shown("\"unterminated  string"),
            "\"unterminated  string",
            "a string that never ends keeps what it holds"
        );
    }
}
