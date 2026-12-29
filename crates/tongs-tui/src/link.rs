use std::sync::Arc;

use crate::esc::{MAX_HREF_BYTES, safe_href};

const IN_THE_WORK_FOLDER: &str = "file:";
const HEX: &[u8; 16] = b"0123456789ABCDEF";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Escapes {
    Kept,
    Plain,
}

pub(crate) fn target(destination: &str) -> Option<Arc<str>> {
    if safe_href(destination) {
        return Some(Arc::from(destination));
    }
    let dotted = destination.strip_prefix("./");
    let whole = dotted.map_or(destination, |rest| rest.trim_start_matches('/'));
    if whole.starts_with(['#', '?', '~'])
        || whole.starts_with("//")
        || whole.chars().any(char::is_control)
    {
        return None;
    }
    let (path, line) = split_line(whole);
    let first = path.split('/').next().unwrap_or(path);
    let has_line_anchor = line.is_some() && whole.as_bytes().get(path.len()) == Some(&b'#');
    let is_cut = path.len() < whole.len() && !has_line_anchor;
    let is_address = first.contains(':') || (is_cut && !path.contains('/') && !is_file(path));
    let is_address = is_address || first.starts_with("www.");
    if path.is_empty() || (dotted.is_none() && is_address) {
        return None;
    }
    let scheme = if path.starts_with('/') {
        "file://"
    } else {
        IN_THE_WORK_FOLDER
    };
    let path = encoded(path, Escapes::Kept);
    Some(Arc::from(match line {
        Some(line) => format!("{scheme}{path}#L{line}"),
        None => format!("{scheme}{path}"),
    }))
}

pub(crate) fn written(url: &str, root: &str) -> Option<String> {
    let in_folder = url
        .strip_prefix(IN_THE_WORK_FOLDER)
        .filter(|rest| !rest.starts_with('/'));
    let url = match in_folder {
        Some(path) if root.starts_with('/') => {
            let root = encoded(root.trim_end_matches('/'), Escapes::Plain);
            format!("file://{root}/{path}")
        }
        Some(_) => return None,
        None => ascii(url),
    };
    (url.len() <= MAX_HREF_BYTES).then_some(url)
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn first_line(lines: &str) -> Option<&str> {
    let bare = |line: &str| is_number(line.strip_prefix('L').unwrap_or(line));
    let (from, to) = lines
        .split_once(['-', '\u{2013}'])
        .unwrap_or((lines, lines));
    (bare(from) && bare(to)).then(|| from.trim_start_matches('L'))
}

// WHY: `localhost:3000` and `tel:112` look like a file and a line; a name with an extension is taken for a file.
fn is_file(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.starts_with(|c: char| c.is_ascii_alphabetic()))
}

fn anchor_line(anchor: &str) -> Option<&str> {
    anchor
        .starts_with('L')
        .then(|| first_line(anchor))
        .flatten()
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn split_line(path: &str) -> (&str, Option<&str>) {
    if let Some((file, anchor)) = path.split_once('#')
        && is_file(name_of(file))
        && !anchor.contains('/')
    {
        return (file, anchor_line(anchor));
    }
    if let Some((file, anchor)) = path.rsplit_once('#')
        && !anchor.is_empty()
        && !anchor.contains(['/', '.'])
    {
        return (file, anchor_line(anchor));
    }
    let Some((head, line)) = path
        .rsplit_once(':')
        .and_then(|(head, last)| first_line(last).map(|line| (head, line)))
    else {
        return (path, None);
    };
    match head.rsplit_once(':') {
        Some((file, line)) if is_number(line) => (file, Some(line)),
        Some(_) | None => (head, Some(line)),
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

fn encoded(path: &str, escapes: Escapes) -> String {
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
            || (byte == b'%' && escapes == Escapes::Kept && escape_follows())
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
            ("Makefile#L12", "file:///work/my%20repo/Makefile#L12"),
            ("src/Makefile:12", "file:///work/my%20repo/src/Makefile#L12"),
            ("docs/a.md:L12", "file:///work/my%20repo/docs/a.md#L12"),
            (
                "docs/a.md:12\u{2013}20",
                "file:///work/my%20repo/docs/a.md#L12",
            ),
            ("docs/a.md#section-1.2", "file:///work/my%20repo/docs/a.md"),
            ("docs/a.md#", "file:///work/my%20repo/docs/a.md"),
            (
                "src/My.App.C#/Program.cs",
                "file:///work/my%20repo/src/My.App.C%23/Program.cs",
            ),
            ("src/C#", "file:///work/my%20repo/src/C%23"),
            ("a.rs:7", "file:///work/my%20repo/a.rs#L7"),
            (
                "src/C#/Program.cs",
                "file:///work/my%20repo/src/C%23/Program.cs",
            ),
            ("issue#12.md", "file:///work/my%20repo/issue%2312.md"),
            (
                "logs/10:30-run.log",
                "file:///work/my%20repo/logs/10:30-run.log",
            ),
            (".//etc/x", "file:///work/my%20repo/etc/x"),
            ("./a:b.md", "file:///work/my%20repo/a:b.md"),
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
            "tel:112",
            "www.example.com",
            "www.example.com/a.html",
            "tongs#115",
            "localhost:3000",
            "localhost:3000/a",
            "127.0.0.1:8080",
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
    fn a_work_folder_whose_name_holds_a_percent_sign_is_written_as_it_is_named() {
        let url = target("a%20b.md").unwrap();
        assert_eq!(
            written(&url, "/w/feature%2Ffoo/").as_deref(),
            Some("file:///w/feature%252Ffoo/a%20b.md")
        );
        assert_eq!(written(&url, "/").as_deref(), Some("file:///a%20b.md"));
    }

    #[test]
    fn a_link_longer_than_a_terminal_takes_is_not_written() {
        let url = target(&"a".repeat(2000)).unwrap();
        assert!(written(&url, "/w").is_some());
        assert_eq!(written(&url, &format!("/{}", "r".repeat(200))), None);
        let address = target(&format!("https://e.com/{}", "한".repeat(670))).unwrap();
        assert_eq!(written(&address, "/w"), None);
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
