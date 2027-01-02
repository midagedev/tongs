use crate::width::{clean, exact_lines, is_terminal_hazard, is_unseen};
use std::borrow::Cow;
use std::collections::BTreeMap;
use unicode_normalization::{UnicodeNormalization, is_nfc};

fn may_hide(text: &str) -> bool {
    text.contains('\t')
        || text.ends_with([' ', '\r'])
        || (!text.is_ascii() && (text.contains(is_unseen) || !is_nfc(text)))
}

fn blanks_at_end(text: &str) -> &str {
    let seen = text.trim_end_matches([' ', '\t', '\r']);
    text.get(seen.len()..).unwrap_or("")
}

// WHY: what a person sees of a line: a tab is four spaces, any other blank is one, a letter that draws nothing is none.
fn look(text: &str) -> Cow<'_, str> {
    if text.is_ascii() && !text.contains('\t') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' => out.push_str("    "),
            c if c.is_ascii() => out.push(c),
            c if is_terminal_hazard(c) => out.push('\u{fffd}'),
            c if c.is_whitespace() => out.push(' '),
            c if is_unseen(c) => {}
            c => out.push(c),
        }
    }
    if out.is_ascii() || is_nfc(&out) {
        Cow::Owned(out)
    } else {
        Cow::Owned(out.nfc().collect())
    }
}

fn same_from_start(a: &str, b: &str) -> usize {
    let same = a.chars().zip(b.chars()).take_while(|(a, b)| a == b);
    same.map(|(c, _)| c.len_utf8()).sum()
}

fn same_to_end(a: &str, b: &str) -> usize {
    let same = a.chars().rev().zip(b.chars().rev());
    same.take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum()
}

// WHY: where the looks agree for longer than the lines do, the reader sees no change at a place that has one.
fn hides_a_change(old: &str, new: &str) -> bool {
    if old == new || !(may_hide(old) || may_hide(new)) {
        return false;
    }
    let unseen = |text: &str| text.chars().filter(|c| is_unseen(*c)).count();
    let (old_look, new_look) = (look(old), look(new));
    let start = old.get(..same_from_start(old, new)).unwrap_or("");
    let end = old.get(old.len() - same_to_end(old, new)..).unwrap_or("");
    blanks_at_end(old) != blanks_at_end(new)
        || unseen(old) != unseen(new)
        || same_from_start(&old_look, &new_look) > look(start).len()
        || same_to_end(&old_look, &new_look) > look(end).len()
}

pub(crate) fn lines_to_spell_out(removed: &[&str], added: &[&str]) -> Vec<bool> {
    let all = || removed.iter().chain(added).copied();
    let mut spelled = vec![false; removed.len() + added.len()];
    if removed.is_empty() || added.is_empty() || !all().any(may_hide) {
        return spelled;
    }
    for (at, (old, new)) in removed.iter().zip(added).enumerate() {
        if hides_a_change(old, new) {
            for at in [at, removed.len() + at] {
                if let Some(spelled) = spelled.get_mut(at) {
                    *spelled = true;
                }
            }
        }
    }
    let seen = |text| match look(text) {
        Cow::Borrowed(text) => Cow::Borrowed(text.trim_end_matches([' ', '\r'])),
        Cow::Owned(text) => Cow::Owned(text.trim_end_matches([' ', '\r']).to_owned()),
    };
    let looks: Vec<Cow<'_, str>> = all().map(seen).collect();
    let mut first: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    for (look, line) in looks.iter().zip(all()) {
        let (known, is_mixed) = first.entry(look).or_insert((line, false));
        *is_mixed |= *known != line;
    }
    for (look, spelled) in looks.iter().zip(&mut spelled) {
        *spelled |= first
            .get(look.as_ref())
            .is_some_and(|(_, is_mixed)| *is_mixed);
    }
    spelled
}

pub(crate) fn spelled_out(line: &str) -> String {
    if is_nfc(line) {
        return clean(&exact_lines(line));
    }
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            out.extend(c.escape_unicode());
        }
    }
    clean(&exact_lines(&out))
}

#[cfg(test)]
mod tests {
    use super::{lines_to_spell_out, spelled_out};
    use crate::width::clean;

    fn drawn(removed: &[&str], added: &[&str]) -> Vec<String> {
        let spelled = lines_to_spell_out(removed, added);
        removed
            .iter()
            .chain(added)
            .zip(spelled)
            .map(|(line, spelled)| {
                if spelled {
                    spelled_out(line)
                } else {
                    clean(line.strip_suffix('\r').unwrap_or(line))
                }
            })
            .collect()
    }

    #[test]
    fn a_change_of_blanks_alone_is_seen_and_an_ordinary_change_keeps_its_indent() {
        for (old, new, shown) in [
            ("\tcc", "    cc", ["␉cc", "    cc"]),
            ("\tcc a", "    cc b", ["␉cc a", "    cc b"]),
            ("cc", "cc  ", ["cc", "cc␠␠"]),
            ("cc\r", "cc", ["cc␍", "cc"]),
            ("a\u{a0}b", "a b", [r"a\u{a0}b", "a b"]),
            ("ab\u{200b}", "ab", [r"ab\u{200b}", "ab"]),
            ("e\u{301}", "\u{e9}", [r"e\u{301}", "\u{e9}"]),
            ("\tcc a", "\tcc b", ["    cc a", "    cc b"]),
            ("\tcc", "\t\tcc", ["    cc", "        cc"]),
            ("\tif a {", "\t\tif b {", ["    if a {", "        if b {"]),
            ("a \r", "b \r", ["a ", "b "]),
        ] {
            assert_eq!(drawn(&[old], &[new]), shown, "{old:?} to {new:?}");
        }
        assert_eq!(
            drawn(&["\ta", "\tb"], &["x", "    a", "    b"]),
            ["␉a", "␉b", "x", "    a", "    b"],
            "a line put above them moves the pairs apart"
        );
    }

    #[test]
    fn two_lines_that_differ_are_never_drawn_the_same() {
        let parts = [
            "", "\t", "    ", " ", "\r", "a", "\u{a0}", "\u{200b}", "\u{3000}", "\u{e9}",
            "e\u{301}", "\u{202e}", "\u{1b}", "\u{85}",
        ];
        let mut lines = Vec::new();
        for a in parts {
            for b in parts {
                lines.push(format!("{a}{b}"));
            }
        }
        lines.sort_unstable();
        lines.dedup();
        for (old, new) in lines.iter().flat_map(|a| lines.iter().map(move |b| (a, b))) {
            if old != new {
                let drawn = drawn(&[old, "x"], &["y", new]);
                assert_ne!(drawn[0], drawn[3], "{old:?} and {new:?}");
            }
        }
    }
}
