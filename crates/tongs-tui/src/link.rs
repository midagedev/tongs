use std::sync::Arc;

use crate::esc::safe_href;

const IN_THE_WORK_FOLDER: &str = "file:";
const HEX: &[u8; 16] = b"0123456789ABCDEF";

pub(crate) fn target(destination: &str) -> Option<Arc<str>> {
    if safe_href(destination) {
        return Some(Arc::from(destination));
    }
    let path = destination.strip_prefix("./").unwrap_or(destination);
    if path.is_empty()
        || path.starts_with(['#', '?', '~'])
        || path.starts_with("//")
        || path.chars().any(char::is_control)
    {
        return None;
    }
    let (path, line) = split_line(path);
    let first = path.split('/').next().unwrap_or(path);
    if path.is_empty() || first.contains(':') {
        return None;
    }
    let scheme = if path.starts_with('/') {
        "file://"
    } else {
        IN_THE_WORK_FOLDER
    };
    let url = match line {
        Some(line) => format!("{scheme}{}#L{line}", encoded(path)),
        None => format!("{scheme}{}", encoded(path)),
    };
    let url = if url.len() > crate::esc::MAX_HREF_BYTES {
        return None;
    } else {
        url
    };
    Some(Arc::from(url))
}

pub(crate) fn written(url: &str, root: &str) -> Option<String> {
    let Some(path) = url
        .strip_prefix(IN_THE_WORK_FOLDER)
        .filter(|rest| !rest.starts_with('/'))
    else {
        return Some(ascii(url));
    };
    root.starts_with('/')
        .then(|| format!("file://{}/{path}", encoded(root.trim_end_matches('/'))))
}

fn split_line(path: &str) -> (&str, Option<&str>) {
    let number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if let Some((file, anchor)) = path.rsplit_once('#') {
        let line = anchor
            .strip_prefix('L')
            .map(|rest| rest.split_once('-').map_or(rest, |(from, _)| from))
            .filter(|line| number(line));
        return (file, line);
    }
    let Some((head, last)) = path.rsplit_once(':').filter(|(_, last)| {
        let from = last.split_once('-').map_or(*last, |(from, _)| from);
        number(from)
    }) else {
        return (path, None);
    };
    match head.rsplit_once(':') {
        Some((file, line)) if number(line) => (file, Some(line)),
        Some(_) | None => (
            head,
            Some(last.split_once('-').map_or(last, |(from, _)| from)),
        ),
    }
}

fn push_escaped(out: &mut String, byte: u8) {
    out.push('%');
    for nibble in [byte >> 4, byte & 15] {
        out.push(char::from(
            HEX.get(usize::from(nibble)).copied().unwrap_or(b'0'),
        ));
    }
}

fn encoded(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = String::with_capacity(path.len());
    for (at, byte) in bytes.iter().copied().enumerate() {
        let escape_follows = || {
            bytes
                .get(at + 1..at + 3)
                .is_some_and(|two| two.iter().all(u8::is_ascii_hexdigit))
        };
        if byte.is_ascii_alphanumeric()
            || b"/-._~!$&'()*+,;=:@".contains(&byte)
            || (byte == b'%' && escape_follows())
        {
            out.push(char::from(byte));
        } else {
            push_escaped(&mut out, byte);
        }
    }
    out
}

fn ascii(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for byte in url.bytes() {
        if byte.is_ascii() {
            out.push(char::from(byte));
        } else {
            push_escaped(&mut out, byte);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{target, written};

    fn link(destination: &str) -> Option<String> {
        target(destination).and_then(|url| written(&url, "/work/my repo"))
    }

    #[test]
    fn a_path_is_a_file_url_in_the_work_folder_or_from_the_root_with_its_line_as_an_anchor() {
        for (destination, url) in [
            ("/abs/a.md", "file:///abs/a.md"),
            ("docs/a.md", "file:///work/my%20repo/docs/a.md"),
            ("./docs/a.md", "file:///work/my%20repo/docs/a.md"),
            ("docs/a.md:12", "file:///work/my%20repo/docs/a.md#L12"),
            ("docs/a.md:12:5", "file:///work/my%20repo/docs/a.md#L12"),
            ("docs/a.md:12-20", "file:///work/my%20repo/docs/a.md#L12"),
            ("docs/a.md#L12-L20", "file:///work/my%20repo/docs/a.md#L12"),
            ("docs/a.md#usage", "file:///work/my%20repo/docs/a.md"),
            ("/abs/my song.mp3", "file:///abs/my%20song.mp3"),
            ("/abs/my%20song.mp3", "file:///abs/my%20song.mp3"),
            ("/abs/100%.txt", "file:///abs/100%25.txt"),
            ("/abs/what?.txt", "file:///abs/what%3F.txt"),
            ("/abs/글.md", "file:///abs/%EA%B8%80.md"),
            ("Makefile", "file:///work/my%20repo/Makefile"),
        ] {
            assert_eq!(link(destination).as_deref(), Some(url), "{destination}");
        }
    }

    #[test]
    fn a_web_address_stays_as_it_is_but_for_the_bytes_the_sequence_may_not_hold() {
        assert_eq!(
            link("https://example.com/a?b=1#c").as_deref(),
            Some("https://example.com/a?b=1#c")
        );
        assert_eq!(
            link("https://example.com/한").as_deref(),
            Some("https://example.com/%ED%95%9C")
        );
    }

    #[test]
    fn what_is_neither_a_path_nor_an_allowed_address_has_no_link() {
        for destination in [
            "",
            "javascript:alert(1)",
            "data:text/html,hi",
            "vscode://file/a",
            "#usage",
            "?q=1",
            "~/a.md",
            "//host/share",
            "/abs/a\u{1b}]8;;x",
            "/abs/a\u{9c}b",
            "docs/a\nb",
        ] {
            assert_eq!(link(destination), None, "{destination:?}");
        }
    }

    #[test]
    fn a_path_in_the_work_folder_has_no_link_where_the_folder_is_not_known() {
        let url = target("docs/a.md").unwrap();
        assert_eq!(written(&url, ""), None);
        assert_eq!(
            written(&target("/abs/a.md").unwrap(), "").as_deref(),
            Some("file:///abs/a.md")
        );
    }
}
