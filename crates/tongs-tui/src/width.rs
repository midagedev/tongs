//! Text hygiene and display width: the one place that decides what a character costs on screen.
//!
//! Everything the UI draws passes through [`clean`] once, when a [`crate::Span`] is made, so layout code downstream
//! can trust that a string holds no control character, is in NFC and has widths that agree with the cell grid.

use std::borrow::Cow;

use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Whether every byte of `text` is printable ASCII (`0x20..=0x7e`): no control characters, no tabs, no wide or
/// combining sequences, and already NFC. One tight byte check unlocks zero-allocation fast paths across layout,
/// cleaning and grid painting.
pub(crate) fn is_printable_ascii(text: &str) -> bool {
    text.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// The width in cells of one grapheme cluster: 0 for a cluster that draws nothing, 1 or 2 otherwise.
pub(crate) fn grapheme_width(grapheme: &str) -> u16 {
    if is_printable_ascii(grapheme) {
        return u16::try_from(grapheme.len().min(2)).unwrap_or(2);
    }
    let mut chars = grapheme.chars();
    let width = match (chars.next(), chars.next()) {
        (Some(only), None) => only.width().unwrap_or(0),
        (Some(_), Some(_)) => grapheme.width(),
        (None, _) => 0,
    };
    u16::try_from(width.min(2)).unwrap_or(2)
}

/// The width in cells of a string, saturating at `u16::MAX`.
pub(crate) fn display_width(text: &str) -> u16 {
    if is_printable_ascii(text) {
        return u16::try_from(text.len()).unwrap_or(u16::MAX);
    }
    if text.is_ascii() {
        let count = text.bytes().filter(|b| (0x20..=0x7e).contains(b)).count();
        return u16::try_from(count).unwrap_or(u16::MAX);
    }
    text.graphemes(true).fold(0u16, |sum, grapheme| {
        sum.saturating_add(grapheme_width(grapheme))
    })
}

/// Whether `c` must never reach a terminal as itself: a control character (C0, DEL and C1, a tab and a newline among
/// them), which a terminal acts on, and a bidirectional override or isolate (U+202A to U+202E, U+2066 to U+2069), which
/// reorders the text around it on screen. This is the one policy: the UI's text cleaning replaces what it names in what the UI draws,
/// and a command that prints text it did not write (a path from a journal or the disk) writes it out.
#[must_use]
pub fn is_terminal_hazard(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether `c` is a format character that draws nothing (or a blank) and so lets a text say what its reader cannot see.
/// The one list of them: a name the `@` mention offers is left out when it holds one ([`crate::mention`]), and a widening
/// of [`is_terminal_hazard`] reuses this function instead of writing the list again.
///
/// The groups, each with what it is for:
///
/// - **Tags** (U+E0000 to U+E007F): an invisible alphabet that can spell a whole sentence no terminal draws.
/// - **Zero-width and directional marks** (U+200B zero-width space, U+200E and U+200F left-to-right and right-to-left
///   marks, U+061C Arabic letter mark): draw nothing and move nothing, or reorder what is next to them.
/// - **Invisible operators** (U+2060 to U+2064: word joiner, the function, times, separator and plus signs): draw nothing.
/// - **Byte order mark** (U+FEFF): a zero-width no-break space in the middle of a text.
/// - **Soft hyphen** (U+00AD): drawn only where a line breaks.
/// - **Mongolian vowel separator** (U+180E) and **combining grapheme joiner** (U+034F): draw nothing.
/// - **Fillers** (U+115F and U+1160 Hangul choseong and jungseong, U+3164 Hangul filler, U+FFA0 halfwidth Hangul
///   filler): blank letters that read as spaces or as nothing.
///
/// The zero-width joiner (U+200D) and non-joiner (U+200C) are not on the list: emoji sequences, Persian and the Indic
/// scripts spell words with them. Nor is the rest of the Unicode category of format characters, nor the variation
/// selectors: this is the list of these groups, not a claim that no other character draws as nothing.
#[must_use]
pub(crate) fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{e0000}'..='\u{e007f}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{061c}'
            | '\u{2060}'..='\u{2064}'
            | '\u{feff}'
            | '\u{00ad}'
            | '\u{180e}'
            | '\u{034f}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{3164}'
            | '\u{ffa0}'
    )
}

/// Replaces what must never reach a terminal as itself ([`is_terminal_hazard`]) and puts the text in NFC, borrowing
/// without allocation when `text` is already printable ASCII.
pub(crate) fn clean_cow(text: &str) -> Cow<'_, str> {
    if is_printable_ascii(text) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' => out.push_str("    "),
            '\u{0}'..='\u{1f}' => {
                out.push(char::from_u32(0x2400 + u32::from(c)).unwrap_or('\u{fffd}'));
            }
            '\u{7f}' => out.push('\u{2421}'),
            hazard if is_terminal_hazard(hazard) => out.push('\u{fffd}'),
            other => out.push(other),
        }
    }
    if unicode_normalization::is_nfc(&out) {
        Cow::Owned(out)
    } else {
        Cow::Owned(out.nfc().collect())
    }
}

/// Replaces what must never reach a terminal as itself ([`is_terminal_hazard`]) and puts the text in NFC.
///
/// Model output, tool output and labels can hold escape sequences (an OSC 52 would write the clipboard), so every
/// control character is shown as its visible symbol (U+2400 block), C1 controls and bidirectional overrides as
/// U+FFFD, and a tab as four spaces. A newline is a control character here: callers split lines first.
pub(crate) fn clean(text: &str) -> String {
    clean_cow(text).into_owned()
}

/// The longest prefix of `text` that fits in `max` cells without splitting a grapheme.
pub(crate) fn prefix_within(text: &str, max: u16) -> &str {
    if is_printable_ascii(text) {
        return text.get(..usize::from(max).min(text.len())).unwrap_or("");
    }
    let mut used = 0u16;
    let mut end = 0usize;
    for (start, grapheme) in text.grapheme_indices(true) {
        let next = used.saturating_add(grapheme_width(grapheme));
        if next > max {
            return text.get(..start).unwrap_or("");
        }
        used = next;
        end = start + grapheme.len();
    }
    text.get(..end).unwrap_or("")
}

/// The longest suffix of `text` that fits in `max` cells, cut at a grapheme boundary.
#[must_use]
pub(crate) fn suffix_within(text: &str, max: u16) -> &str {
    if is_printable_ascii(text) {
        let keep = usize::from(max).min(text.len());
        return text.get(text.len() - keep..).unwrap_or("");
    }
    let mut used = 0u16;
    let mut start = text.len();
    for (index, grapheme) in text.grapheme_indices(true).rev() {
        let next = used.saturating_add(grapheme_width(grapheme));
        if next > max {
            break;
        }
        used = next;
        start = index;
    }
    text.get(start..).unwrap_or("")
}

/// Fills rows with the words of one line of text: greedy, spaces collapsed, a word longer than a row cut by cells.
pub(crate) fn wrap_words(text: &str, width: u16) -> Vec<String> {
    let width = width.max(1);
    let mut rows: Vec<String> = Vec::new();
    let mut row = String::new();
    let mut used = 0u16;
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        let mut rest = word;
        loop {
            let gap = u16::from(used > 0);
            let need = display_width(rest);
            if used + gap + need <= width {
                if gap == 1 {
                    row.push(' ');
                }
                row.push_str(rest);
                used += gap + need;
                break;
            }
            if used > 0 {
                rows.push(std::mem::take(&mut row));
                used = 0;
                continue;
            }
            let part = prefix_within(rest, width);
            let part = if part.is_empty() {
                rest.graphemes(true).next().unwrap_or("")
            } else {
                part
            };
            rows.push(part.to_owned());
            rest = rest.get(part.len()..).unwrap_or("");
            if rest.is_empty() {
                break;
            }
        }
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_invisible_format_list_names_each_group_edge_and_leaves_the_joiners_and_letters_out() {
        let listed = [
            '\u{e0000}',
            '\u{e0041}',
            '\u{e007f}',
            '\u{200b}',
            '\u{200e}',
            '\u{200f}',
            '\u{061c}',
            '\u{2060}',
            '\u{2061}',
            '\u{2064}',
            '\u{feff}',
            '\u{00ad}',
            '\u{180e}',
            '\u{034f}',
            '\u{115f}',
            '\u{1160}',
            '\u{3164}',
            '\u{ffa0}',
        ];
        for c in listed {
            assert!(
                is_invisible_format(c),
                "U+{:04X} is on the list",
                u32::from(c)
            );
        }
        let unlisted = [
            '\u{200c}',
            '\u{200d}',
            '\u{e0080}',
            '\u{2065}',
            '\u{200a}',
            '\u{1161}',
            'a',
            '한',
            ' ',
            '\u{301}',
        ];
        for c in unlisted {
            assert!(
                !is_invisible_format(c),
                "U+{:04X} is not on the list",
                u32::from(c)
            );
        }
    }

    #[test]
    fn wrap_words_fills_rows() {
        assert_eq!(
            wrap_words("one two three four", 10),
            ["one two", "three four"],
            "greedy fill"
        );
        assert_eq!(
            wrap_words("한글한글한글", 5),
            ["한글", "한글", "한글"],
            "a long word is cut by cells (two syllables fit five columns)"
        );
        assert_eq!(wrap_words("", 5), [""], "an empty line is one empty row");
    }

    #[test]
    fn suffix_keeps_the_end_whole() {
        assert_eq!(
            suffix_within("abc한글", 4),
            "한글",
            "two syllables are four cells"
        );
        assert_eq!(
            suffix_within("abc한글", 5),
            "c한글",
            "one more cell takes one more letter"
        );
        assert_eq!(
            suffix_within("abc한글", 3),
            "글",
            "a syllable is never split to fill the room"
        );
        assert_eq!(suffix_within("abc", 0), "", "no room, no text");
    }

    #[test]
    fn hangul_and_latin_widths() {
        assert_eq!(
            display_width("한글"),
            4,
            "two Hangul syllables take two cells each"
        );
        assert_eq!(display_width("ab"), 2, "ASCII takes one cell each");
        assert_eq!(
            display_width("e\u{301}"),
            1,
            "a base and a combining accent are one cell"
        );
        assert_eq!(
            display_width("\u{1112}\u{1161}\u{11ab}"),
            2,
            "a conjoining jamo triple is one wide cell"
        );
    }

    #[test]
    fn controls_never_pass_through() {
        let cleaned = clean("a\x1b]52;c;ZXZpbA==\x07b\u{9b}31m\u{202e}x");
        assert!(
            !cleaned.chars().any(char::is_control),
            "no control character may survive: {cleaned:?}"
        );
        assert!(
            cleaned.contains('\u{241b}'),
            "ESC is shown as its symbol: {cleaned:?}"
        );
    }

    #[test]
    fn what_clean_leaves_is_never_a_hazard_and_the_hazards_are_named_by_the_predicate() {
        let hazards = |text: &str| text.chars().filter(|c| is_terminal_hazard(*c)).count();
        for c in (0..=0x10_ffff).filter_map(char::from_u32) {
            let cleaned = clean(&c.to_string());
            assert_eq!(
                hazards(&cleaned),
                0,
                "U+{:04X} is cleaned into {cleaned:?}, which holds a hazard",
                u32::from(c)
            );
        }
        for hazard in [
            '\x1b', '\x7f', '\u{85}', '\u{9f}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}',
            '\n', '\t',
        ] {
            assert!(
                is_terminal_hazard(hazard),
                "U+{:04X} is a hazard",
                u32::from(hazard)
            );
        }
        for plain in [
            ' ', 'a', '한', '\u{a0}', '\u{200e}', '\u{2065}', '\u{206a}', '\u{202f}',
        ] {
            assert!(
                !is_terminal_hazard(plain),
                "U+{:04X} is text",
                u32::from(plain)
            );
        }
    }

    #[test]
    fn clean_composes_nfd_hangul() {
        assert_eq!(
            clean("\u{1112}\u{1161}\u{11ab}"),
            "한",
            "NFD Hangul comes out as the one precomposed syllable"
        );
    }

    #[test]
    fn prefix_never_splits_a_wide_grapheme() {
        assert_eq!(
            prefix_within("한글한", 3),
            "한",
            "a second wide syllable would need cells 2 and 3"
        );
        assert_eq!(
            prefix_within("한글한", 4),
            "한글",
            "exactly four cells fit two syllables"
        );
        assert_eq!(
            prefix_within("abc", 9),
            "abc",
            "a string that fits comes back whole"
        );
    }
}
