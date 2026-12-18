#[must_use]
pub fn cut_chars(text: &str, keep: usize) -> String {
    cut(text, keep, keep)
}

#[must_use]
pub fn fit_chars(text: &str, max: usize) -> String {
    cut(text, max, max.saturating_sub(1))
}

fn cut(text: &str, max: usize, keep: usize) -> String {
    if text.char_indices().nth(max).is_none() {
        return text.to_owned();
    }
    let end = text
        .char_indices()
        .nth(keep)
        .map_or(text.len(), |(at, _)| at);
    let mut out = String::with_capacity(end + '…'.len_utf8());
    out.push_str(text.get(..end).unwrap_or_default());
    out.push('…');
    out
}

#[must_use]
pub fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_chars_keeps_that_many_characters_and_marks_a_cut_with_an_ellipsis() {
        assert_eq!(cut_chars("abc", 3), "abc");
        assert_eq!(cut_chars("abcd", 3), "abc…");
        assert_eq!(cut_chars("", 0), "");
        assert_eq!(cut_chars("a", 0), "…");
        assert_eq!(cut_chars("한국어입니다", 2), "한국…");
    }

    #[test]
    fn fit_chars_counts_the_ellipsis_in_the_limit() {
        assert_eq!(fit_chars("abc", 3), "abc");
        assert_eq!(fit_chars("abcd", 3), "ab…");
        assert_eq!(fit_chars("abcd", 0), "…");
        assert_eq!(fit_chars("한국어입니다", 3), "한국…");
    }

    #[test]
    fn first_line_is_the_first_line_with_text_trimmed() {
        assert_eq!(first_line("\n  \n  two  \nthree"), Some("two"));
        assert_eq!(first_line(" \n\t\n"), None);
        assert_eq!(first_line(""), None);
    }
}
