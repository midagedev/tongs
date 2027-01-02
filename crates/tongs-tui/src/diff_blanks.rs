use crate::width::{SHOWN_TAB, clean, clean_cow, display_width, is_unseen};
use std::borrow::Cow;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tabs {
    AsSpaces,
    Drawn,
}

type ByWords<'d> = BTreeMap<String, Vec<&'d str>>;

// WHY: a tab made spaces can stand anywhere in a change, beside other words, so one sign of it draws every tab.
pub(crate) fn tabs_of<'d>(lines: &(impl Iterator<Item = &'d str> + Clone)) -> Tabs {
    let of = |sign: char| {
        lines
            .clone()
            .filter_map(move |line| line.strip_prefix(sign))
    };
    let count = |sign| {
        of(sign)
            .map(|line| line.matches('\t').count())
            .sum::<usize>()
    };
    if of('-').next().is_none() || of('+').next().is_none() {
        return Tabs::AsSpaces;
    }
    let (removed, added) = (count('-'), count('+'));
    if removed != added {
        return Tabs::Drawn;
    }
    if removed == 0 {
        return Tabs::AsSpaces;
    }
    let by_words = |sign| {
        let mut out = ByWords::new();
        for line in of(sign) {
            out.entry(line.split_whitespace().collect())
                .or_default()
                .push(line);
        }
        for lines in out.values_mut() {
            lines.sort_unstable();
        }
        out
    };
    let (removed, added) = (by_words('-'), by_words('+'));
    let is_swapped =
        |(words, old): (&String, &Vec<&str>)| added.get(words).is_some_and(|new| new != old);
    if removed.iter().any(is_swapped) {
        Tabs::Drawn
    } else {
        Tabs::AsSpaces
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

pub(crate) fn changed_line(line: &str, tabs: Tabs) -> Cow<'_, str> {
    let draws_tabs = tabs == Tabs::Drawn && line.contains('\t');
    if !draws_tabs && (line.is_ascii() || !line.contains(is_unseen)) {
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
            c if is_unseen(c) && !is_of_an_emoji(before, c, after) => {
                out.extend(c.escape_unicode());
            }
            c => out.push(c),
        }
    }
    Cow::Owned(clean(&out))
}
