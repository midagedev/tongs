use crate::width::{SHOWN_SPACE, SHOWN_TAB, clean, clean_cow, display_width, is_unseen};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

// WHY: one fact for the whole diff, as what shows that a blank matters may stand in a row that did not change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Drawn {
    tabs: bool,
    returns: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    Kept,
    Changed,
    ChangedAtItsEnd,
}

const BLANKS: [char; 2] = [' ', '\t'];

type ByWords = BTreeMap<String, BTreeSet<String>>;

fn without_return(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

fn without_end(line: &str) -> &str {
    without_return(line).trim_end_matches(BLANKS)
}

pub(crate) fn blanks_at_end(line: &str) -> &str {
    let line = without_return(line);
    line.get(without_end(line).len()..).unwrap_or("")
}

// WHY: tabs alone before or between words are left out: one more or one fewer moves the words, which is seen.
fn words_and_blanks(line: &str) -> (String, String) {
    let (mut words, mut blanks) = (String::new(), String::new());
    let mut rest = without_end(line);
    while !rest.is_empty() {
        let word = rest.trim_start_matches(BLANKS);
        let (run, _) = rest.split_at(rest.len() - word.len());
        if run.contains(' ') {
            blanks.push_str(run);
        }
        let (word, after) = word.split_at(word.find(BLANKS).unwrap_or(word.len()));
        words.push_str(word);
        words.push('\n');
        blanks.push('\n');
        rest = after;
    }
    (words, blanks)
}

fn is_indented_by_tabs_alone(line: &str) -> bool {
    let code = without_end(line).trim_start_matches('\t');
    !code.contains('\t') && !code.starts_with(' ')
}

fn differ_in_blanks(lines: &[&str]) -> bool {
    let by_words = |sign: char| {
        let mut out = ByWords::new();
        for line in lines.iter().filter_map(|line| line.strip_prefix(sign)) {
            let (words, blanks) = words_and_blanks(line);
            out.entry(words).or_default().insert(blanks);
        }
        out
    };
    let (removed, added) = (by_words('-'), by_words('+'));
    removed
        .iter()
        .any(|(words, old)| added.get(words).is_some_and(|new| new != old))
}

pub(crate) fn drawn_in(lines: &[&str]) -> Drawn {
    let rows = || {
        let is_row = |line: &&&str| !line.starts_with(['@', '\\']);
        lines.iter().filter(is_row).copied()
    };
    let changed = || rows().filter_map(|line| line.strip_prefix(['-', '+']));
    let has_run = |line: &str| {
        let kept = line.strip_prefix(' ').unwrap_or(line);
        let indent = kept.len() - kept.trim_start_matches(BLANKS).len();
        kept.get(..indent)
            .is_some_and(|indent| indent.contains("  "))
    };
    let is_evidence = |line: &str| match line.strip_prefix(['-', '+']) {
        Some(line) => line.contains("  "),
        None => has_run(line),
    };
    let returns = || rows().map(|line| line.ends_with('\r'));
    Drawn {
        tabs: rows().any(|line| line.contains('\t'))
            && (rows().any(is_evidence)
                || (!changed().all(is_indented_by_tabs_alone) && differ_in_blanks(lines))),
        returns: returns().any(|has| has) && !returns().all(|has| has),
    }
}

fn is_emoji(c: char) -> bool {
    let is_symbol = matches!(
        c,
        '\u{a9}' | '\u{ae}' | '\u{2000}'..='\u{2bff}' | '\u{3030}' | '\u{303d}' | '\u{3297}' | '\u{3299}' | '\u{1f000}'..='\u{1faff}'
    );
    is_symbol && !is_unseen(c) && display_width(&format!("{c}\u{fe0f}")) == 2
}

fn is_of_an_emoji(before: &str, c: char, after: &str) -> bool {
    let next = after.chars().next();
    match c {
        '\u{fe0f}' => before.chars().next_back().is_some_and(|last| {
            is_emoji(last) || (next == Some('\u{20e3}') && matches!(last, '0'..='9' | '#' | '*'))
        }),
        '\u{200d}' => {
            let base = before.strip_suffix('\u{fe0f}').unwrap_or(before);
            base.chars().next_back().is_some_and(is_emoji) && next.is_some_and(is_emoji)
        }
        _ => false,
    }
}

pub(crate) fn drawn_line(line: &str, row: Row, drawn: Drawn) -> Cow<'_, str> {
    let line = if drawn.returns {
        line
    } else {
        without_return(line)
    };
    let end = match row {
        Row::Kept | Row::Changed => line.len(),
        Row::ChangedAtItsEnd => without_end(line).len(),
    };
    let draws_tabs = drawn.tabs && line.contains('\t');
    let has_unseen = row != Row::Kept && !line.is_ascii() && line.contains(is_unseen);
    if !draws_tabs && !has_unseen && end == line.len() {
        return clean_cow(line);
    }
    let mut out = String::with_capacity(line.len());
    for (at, c) in line.char_indices() {
        let (before, rest) = line.split_at(at);
        let after = rest.strip_prefix(c).unwrap_or("");
        match c {
            '\t' if draws_tabs || at >= end => {
                out.push(SHOWN_TAB);
                out.push_str("   ");
            }
            ' ' if at >= end => out.push(SHOWN_SPACE),
            c if has_unseen && is_unseen(c) && !is_of_an_emoji(before, c, after) => {
                out.extend(c.escape_unicode());
            }
            c => out.push(c),
        }
    }
    Cow::Owned(clean(&out))
}
