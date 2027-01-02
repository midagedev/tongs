use crate::width::{SHOWN_SPACE, SHOWN_TAB, clean, clean_cow, display_width, is_unseen};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

// WHY: which blanks of its changed rows a diff draws: one fact for the whole diff, as a swap may stand far from its pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Drawn {
    tabs: bool,
    ends: bool,
    returns: bool,
}

const BLANKS: [char; 2] = [' ', '\t'];

type ByWords = BTreeMap<String, BTreeSet<String>>;

fn without_return(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

// WHY: tabs alone before or between words are left out: one more or one fewer moves the words, which is seen.
fn words_and_blanks(line: &str) -> (String, String) {
    let (mut words, mut blanks) = (String::new(), String::new());
    let mut rest = line;
    loop {
        let word = rest.trim_start_matches(BLANKS);
        let (run, _) = rest.split_at(rest.len() - word.len());
        if run.contains(' ') || word.is_empty() {
            blanks.push_str(run);
        }
        if word.is_empty() {
            return (words, blanks);
        }
        let (word, after) = word.split_at(word.find(BLANKS).unwrap_or(word.len()));
        words.push_str(word);
        words.push('\n');
        blanks.push('\n');
        rest = after;
    }
}

fn by_words<'d>(lines: impl Iterator<Item = &'d str>) -> ByWords {
    let mut out = ByWords::new();
    for (words, blanks) in lines.map(words_and_blanks) {
        out.entry(words).or_default().insert(blanks);
    }
    out
}

fn is_indented_by_tabs_alone(line: &str) -> bool {
    let code = line.trim_start_matches('\t');
    !code.is_empty() && !code.contains('\t') && !code.starts_with(' ') && !code.ends_with(' ')
}

fn spaces_at_the_ends<'d>(lines: impl Iterator<Item = &'d str>) -> Vec<usize> {
    let spaces = |line: &str| line.len() - line.trim_end_matches(' ').len();
    let mut out: Vec<usize> = lines.map(spaces).filter(|count| *count > 0).collect();
    crate::sort::ord(&mut out);
    out
}

pub(crate) fn drawn_in<'d>(lines: &(impl Iterator<Item = &'d str> + Clone)) -> Drawn {
    let raw = |sign: char| {
        let lines = lines.clone();
        lines.filter_map(move |line| line.strip_prefix(sign))
    };
    let of = |sign| raw(sign).map(without_return);
    let all = || of('-').chain(of('+'));
    let differ_in_blanks = || {
        let (removed, added) = (by_words(of('-')), by_words(of('+')));
        removed
            .iter()
            .any(|(words, old)| added.get(words).is_some_and(|new| new != old))
    };
    let returns = || raw('-').chain(raw('+')).map(|line| line.ends_with('\r'));
    let has_both = of('-').next().is_some() && of('+').next().is_some();
    let (old_ends, new_ends) = (spaces_at_the_ends(of('-')), spaces_at_the_ends(of('+')));
    Drawn {
        tabs: all().any(|line| line.contains('\t'))
            && (all().any(|line| line.contains("  "))
                || (has_both && !all().all(is_indented_by_tabs_alone) && differ_in_blanks())),
        ends: has_both && (old_ends != new_ends || (!old_ends.is_empty() && differ_in_blanks())),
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

pub(crate) fn changed_line(line: &str, drawn: Drawn) -> Cow<'_, str> {
    let line = if drawn.returns {
        line
    } else {
        without_return(line)
    };
    let text = without_return(line);
    let words = if drawn.ends {
        text.trim_end_matches(' ').len()
    } else {
        text.len()
    };
    let draws_tabs = drawn.tabs && line.contains('\t');
    let has_unseen = !line.is_ascii() && line.contains(is_unseen);
    if !draws_tabs && !has_unseen && words == text.len() {
        return clean_cow(line);
    }
    let mut out = String::with_capacity(line.len());
    for (at, c) in line.char_indices() {
        let (before, rest) = line.split_at(at);
        let after = rest.strip_prefix(c).unwrap_or("");
        match c {
            '\t' if draws_tabs => {
                out.push(SHOWN_TAB);
                out.push_str("   ");
            }
            ' ' if (words..text.len()).contains(&at) => out.push(SHOWN_SPACE),
            c if is_unseen(c) && !is_of_an_emoji(before, c, after) => {
                out.extend(c.escape_unicode());
            }
            c => out.push(c),
        }
    }
    Cow::Owned(clean(&out))
}
