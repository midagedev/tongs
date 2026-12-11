//! What a person reads of an MCP call's arguments before allowing it. The server receives the arguments the model
//! wrote, and an approval that does not show them asks the person to allow what they cannot see.
//!
//! [`ShownArguments`] is those arguments as one compact line: the whitespace between JSON tokens left out (a string's
//! own bytes, key order and number spelling are untouched, so the line is what the server is sent), a character that
//! draws nothing or reorders the text around it written as its code point, and at most [`MAX_SHOWN`] bytes, with a
//! count of what was left out after them. [`ShowingArguments`] builds the same line from the pieces the model streams
//! the arguments in, keeping no more than the line it will show.

use std::fmt;

use super::text::with_count;

/// The most bytes of a call's arguments a card shows.
// PIN(2026-12-10): design value; about 25 rows of an 80-column terminal, enough to read a query, a path and a short
// body, and a longer text is a file's worth that no one reviews on a card. The count after the cut says how much more.
const MAX_SHOWN: usize = 2048;

/// A call's arguments as a person reads them on an approval card: compact, every hidden character visible, under
/// 2,048 bytes (`MAX_SHOWN`). Built only by [`new`](Self::new) or [`ShowingArguments::shown`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownArguments(String);

impl ShownArguments {
    /// The card's text for `arguments`, which the model wrote and tongs sends as it is (one JSON object). Total: text
    /// that is not JSON is shown by the same rules.
    #[must_use]
    pub fn new(arguments: &str) -> Self {
        let mut showing = ShowingArguments::default();
        showing.push(arguments);
        showing.shown()
    }

    /// The text.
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

/// [`ShownArguments`] as the model's arguments arrive in pieces: it holds the head of the compact line (at most
/// `MAX_SHOWN` bytes) and the count of the bytes past it, never the arguments, so a call whose arguments are a file's
/// worth costs a card's worth of memory however long it streams. The pieces joined and shown at once (`new`) give the
/// same line as the pieces pushed one by one, wherever they are cut: the scan's state, not the piece, decides what a
/// character shows as.
#[derive(Clone, Debug, Default)]
pub struct ShowingArguments {
    scan: Scan,
    /// The compact line's first bytes, up to the last whole character that fits under the cap.
    head: String,
    /// The bytes of the compact line after `head`. A character that did not fit is counted, and nothing after it is
    /// kept, so `head` is always a prefix of the line.
    left_out: usize,
}

impl ShowingArguments {
    /// The next piece of the arguments.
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

    /// One character of the compact line: kept while the head has room for it whole and nothing was left out before it.
    fn keep(&mut self, c: char) {
        if self.left_out == 0 && self.head.len() + c.len_utf8() <= MAX_SHOWN {
            self.head.push(c);
        } else {
            self.left_out += c.len_utf8();
        }
    }

    /// The card's text for the pieces so far.
    #[must_use]
    pub fn shown(&self) -> ShownArguments {
        ShownArguments(with_count(&self.head, self.left_out))
    }
}

/// Where the scan of the text is: JSON's whitespace is insignificant between tokens and inside a string it is part of
/// the string, and a backslash makes the next character part of the string whatever it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Scan {
    /// Between tokens.
    #[default]
    Between,
    /// Inside a string.
    InString,
    /// Right after a backslash inside a string.
    AfterBackslash,
}

/// What a character becomes on the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    /// Nothing: whitespace between tokens.
    Skip,
    /// Itself.
    Keep(char),
    /// Its code point, in braces: it draws nothing or changes how the text around it is drawn.
    Hidden(char),
}

impl Scan {
    /// The scan after `c`, and what `c` shows as.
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
    /// `c` itself, or its code point when it is hidden.
    fn of(c: char) -> Self {
        if hidden(c) {
            Self::Hidden(c)
        } else {
            Self::Keep(c)
        }
    }
}

/// Whether `c` draws nothing or changes how the text around it is drawn: a control character (a terminal acts on it),
/// a bidirectional control (it reorders the text, so a card can read as other than what is sent), a zero-width or
/// invisible format character, a line or paragraph separator, or a tag character (invisible text). The one predicate for
/// "this character is not what it looks like": the arguments of a card are shown with these made visible, and an allow
/// rule never matches a command that holds one ([`crate::tools::Rule`]).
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

    /// The line `pieces` make when pushed in turn.
    fn showing(pieces: &[&str]) -> String {
        let mut showing = ShowingArguments::default();
        for piece in pieces {
            showing.push(piece);
        }
        showing.shown().to_string()
    }

    #[test]
    fn pieces_cut_anywhere_show_the_line_the_whole_text_shows() {
        // `{"a":"é한` is 11 bytes, so the snowman starts at byte 2047 of the line and does not fit under the cap whole.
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
