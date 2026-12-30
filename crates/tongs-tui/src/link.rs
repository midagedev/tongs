use std::ops::Range;
use std::sync::Arc;

use unicode_segmentation::UnicodeSegmentation;

use crate::cards::split_read_range;
use crate::esc::{MAX_HREF_BYTES, safe_href};

const SCHEMES: [&str; 2] = ["https://", "http://"];
const ENDS_A_SENTENCE: &str = "\u{3001}\u{3002}\u{ff0c}\u{ff1b}\u{ff1a}\u{ff01}\u{ff1f}\u{ff08}\u{ff09}\u{300c}\u{300d}\u{300e}\u{300f}\u{3010}\u{3011}\u{300a}\u{300b}\u{201c}\u{201d}\u{2018}\u{2019}";
const IN_THE_WORK_FOLDER: &str = "file:";
const HEX: &[u8; 16] = b"0123456789ABCDEF";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Escapes {
    Kept,
    Plain,
}

pub(crate) fn target(destination: &str) -> Option<Arc<str>> {
    let spaced = destination.contains(char::is_whitespace);
    let address = spaced.then(|| blanks_escaped(destination));
    let address = address.as_deref().unwrap_or(destination);
    if safe_href(address) {
        return Some(Arc::from(address));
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
    let is_address = is_address || is_web_host(first);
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

pub(crate) fn of_tool(tool: &str, target: &str) -> Option<Arc<str>> {
    if !matches!(tool, "read" | "list" | "write" | "edit") {
        return None;
    }
    let (path, range) = split_read_range(target);
    if path.is_empty() || path.starts_with('~') || path.chars().any(char::is_control) {
        return None;
    }
    let scheme = if path.starts_with('/') {
        "file://"
    } else {
        IN_THE_WORK_FOLDER
    };
    let path = encoded(path, Escapes::Plain);
    let line = range
        .and_then(|range| range.trim_start_matches(':').split('\u{2013}').next())
        .filter(|line| is_number(line));
    Some(Arc::from(match line {
        Some(line) => format!("{scheme}{path}#L{line}"),
        None => format!("{scheme}{path}"),
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    range: Range<usize>,
    until: usize,
    url: Option<Arc<str>>,
}

pub(crate) struct Piece<'a> {
    pub(crate) text: &'a str,
    pub(crate) url: Option<Arc<str>>,
    pub(crate) is_open: bool,
}

pub(crate) fn may_hold_address(text: &str) -> bool {
    text.contains("http") || arriving(text).is_some()
}

// WHY: the last word of an answer still arriving may be the first letters of an address.
fn arriving(text: &str) -> Option<usize> {
    (2.."https://".len())
        .rev()
        .filter_map(|len| text.len().checked_sub(len))
        .find(|at| {
            text.get(*at..)
                .is_some_and(|tail| SCHEMES.iter().any(|scheme| scheme.starts_with(tail)))
        })
}

pub(crate) fn addresses(text: &str, breaks: &[usize]) -> Vec<Address> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text
        .get(from..)
        .and_then(|rest| rest.find("http"))
        .map(|at| from + at)
    {
        let rest = text.get(at..).unwrap_or_default();
        let is_inside = text
            .get(..at)
            .and_then(|before| before.chars().next_back())
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '/');
        let scheme = SCHEMES.iter().find(|scheme| rest.starts_with(**scheme));
        let Some(scheme) = scheme.filter(|_| !is_inside) else {
            from = at + 4;
            continue;
        };
        let (len, until) = measured(rest, scheme.len(), |place| {
            breaks.binary_search(&(at + place)).is_ok()
        });
        let url = len.and_then(|len| rest.get(..len)).and_then(target);
        from = at + len.unwrap_or(until).max(scheme.len());
        found.push(Address {
            range: at..from,
            until: (at + until).max(from),
            url,
        });
    }
    let read = found.last().map_or(0, |address| address.range.end);
    if let Some(at) = arriving(text).filter(|at| *at >= read) {
        found.push(Address {
            range: at..text.len(),
            until: text.len(),
            url: None,
        });
    }
    found
}

pub(crate) fn pieces<'a>(text: &'a str, at: usize, found: &[Address]) -> Vec<Piece<'a>> {
    let end = at + text.len();
    let near = |from: usize, to: usize| {
        found
            .get(found.partition_point(|address| address.until <= from)..)
            .unwrap_or_default()
            .iter()
            .take_while(move |address| address.range.start < to)
    };
    let mut cuts: Vec<usize> = near(at, end)
        .flat_map(|address| [address.range.start, address.range.end, address.until])
        .filter(|cut| (at + 1..end).contains(cut))
        .collect();
    crate::sort::ord(&mut cuts);
    cuts.dedup();
    cuts.push(end);
    let mut from = at;
    cuts.into_iter()
        .map(|cut| {
            let start = std::mem::replace(&mut from, cut);
            Piece {
                text: text.get(start - at..cut - at).unwrap_or_default(),
                url: near(start, cut)
                    .find(|address| address.range.contains(&start))
                    .and_then(|address| address.url.clone()),
                is_open: near(start, cut)
                    .any(|address| (address.range.start..address.until).contains(&start)),
            }
        })
        .collect()
}

fn is_end(c: char) -> bool {
    c.is_whitespace() || ENDS_A_SENTENCE.contains(c)
}

fn is_hanging(last: char) -> bool {
    matches!(last, '/' | '=' | '?' | '&' | '#')
}

fn is_escape(after: &str) -> bool {
    after
        .as_bytes()
        .get(..2)
        .is_some_and(|two| two.iter().all(u8::is_ascii_hexdigit))
}

// WHY: a link to another place than the writer meant is worse than none, so an address that is cut short, has a blank to
// fill, or stops where it may go on gets none. The second number is how far text decides about it.
fn measured(
    text: &str,
    host_at: usize,
    is_break: impl Fn(usize) -> bool,
) -> (Option<usize>, usize) {
    let run_after = |at: usize| {
        text.get(at..)
            .and_then(|rest| rest.find(is_end))
            .map_or(text.len(), |len| at + len)
    };
    let goes_on_after = |at: usize| {
        text.get(at..run_after(at))
            .is_some_and(|rest| rest.contains(|c: char| c.is_ascii_alphanumeric()))
    };
    let mut in_host = true;
    let mut is_cut = false;
    let mut round = 0_usize;
    let mut last = '/';
    let mut end = text.len();
    let mut until = text.len();
    for (at, c) in text.char_indices().skip(host_at) {
        if is_end(c) {
            (end, until) = (at, at);
            break;
        }
        if at > host_at && is_break(at) {
            if goes_on_after(at) || (is_hanging(last) && c.is_alphanumeric()) {
                return (None, run_after(at));
            }
            (end, until) = (at, run_after(at));
            break;
        }
        let next = text.get(at + c.len_utf8()..).unwrap_or_default();
        in_host &= !matches!(c, '/' | '?' | '#');
        let stops = match c {
            '{' | '<' | '$' | '[' | '\\' | '^' | '\u{2026}' => return (None, run_after(at)),
            ':' if last == '/' => return (None, run_after(at)),
            '%' if !is_escape(next) => return (None, run_after(at)),
            ',' | ';' => next.starts_with("http"),
            '(' if in_host => true,
            '(' => {
                round += 1;
                false
            }
            ')' if round > 0 => {
                round -= 1;
                false
            }
            ')' | ']' | '}' | '"' | '\'' | '`' | '>' | '|' | '*' => {
                let goes_on = |after: char| {
                    after.is_ascii_alphanumeric()
                        || after == '/'
                        || (c == '*' && matches!(after, '.' | '-' | '_'))
                        || (after.is_alphanumeric() && (is_hanging(last) || matches!(c, '*' | '|')))
                };
                if next.starts_with(goes_on) {
                    return (None, run_after(at));
                }
                true
            }
            _ if c.is_ascii() => false,
            _ if !in_host || matches!(last, '.' | '-') || goes_on_after(at) => {
                return (None, run_after(at));
            }
            _ => {
                (end, until) = (at, run_after(at));
                is_cut = true;
                break;
            }
        };
        if stops {
            end = at;
            until = text.len() - next.len() + next.graphemes(true).next().map_or(0, str::len);
            break;
        }
        last = c;
    }
    let shown = text.get(..end).unwrap_or_default();
    let url = shown.trim_end_matches(['.', ',', ':', ';', '!', '?']);
    let host = url
        .get(host_at..)
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or_default();
    let (name, port) = host.split_once(':').unwrap_or((host, "0"));
    let is_whole = round == 0
        && !shown.ends_with("..")
        && !url.contains("/..")
        && is_number(port)
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        && (!is_cut || name.contains('.') || name == "localhost");
    if is_whole {
        (Some(url.len()), until)
    } else {
        (None, until.max(end))
    }
}

// WHY: `www.conf` is a file; a host under `www.` has a second dot.
fn is_web_host(name: &str) -> bool {
    name.strip_prefix("www.")
        .is_some_and(|rest| rest.contains('.'))
}

fn blanks_escaped(address: &str) -> String {
    let mut out = String::with_capacity(address.len() + 8);
    for c in address.chars() {
        if c.is_whitespace() && !c.is_control() {
            for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                push_escaped(&mut out, byte);
            }
        } else {
            out.push(c);
        }
    }
    out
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
pub(crate) fn is_file(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.starts_with(|c: char| c.is_ascii_alphabetic()))
}

fn anchor_line(anchor: &str) -> Option<&str> {
    anchor
        .starts_with('L')
        .then(|| first_line(anchor))
        .flatten()
}

pub(crate) fn name_of(path: &str) -> &str {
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
    use super::{addresses, target, written};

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
            ("www.conf", "file:///work/my%20repo/www.conf"),
            ("www.conf:3", "file:///work/my%20repo/www.conf#L3"),
            ("file:///abs/my song.mp3", "file:///abs/my%20song.mp3"),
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

    fn found(text: &str) -> Vec<(String, String)> {
        addresses(text, &[])
            .into_iter()
            .filter_map(|address| Some((address.range, address.url?)))
            .map(|(range, url)| (text[range].to_owned(), url.to_string()))
            .collect()
    }

    #[test]
    fn an_address_in_plain_text_ends_where_the_sentence_goes_on() {
        for (text, address) in [
            ("see https://e.com/a.", "https://e.com/a"),
            ("(https://e.com/a)", "https://e.com/a"),
            ("(see https://e.com/a_(b)),", "https://e.com/a_(b)"),
            ("**https://e.com/a?b=1&c=2#d**", "https://e.com/a?b=1&c=2#d"),
            (
                "curl \"http://localhost:3000/x\"",
                "http://localhost:3000/x",
            ),
            ("BASE=https://e.com", "https://e.com"),
            ("주소는https://e.com에서", "https://e.com"),
            ("http://localhost:8080으로", "http://localhost:8080"),
            ("https://e.com/a、", "https://e.com/a"),
            ("https://e.com/a\u{201d}", "https://e.com/a"),
            ("List<https://e.com/a>", "https://e.com/a"),
            ("http://localhost:3000(로컬)에서", "http://localhost:3000"),
            ("https://e.com(official)", "https://e.com"),
            ("https://e.com/a（예시）", "https://e.com/a"),
            ("https://e.com/v1...v2", "https://e.com/v1...v2"),
            ("https://e.com/*", "https://e.com/"),
            ("'https://e.com/a',", "https://e.com/a"),
            ("\"https://e.com/a\"에서", "https://e.com/a"),
            ("(https://e.com/a)에서", "https://e.com/a"),
            ("https://e.com/%ED%95%9C", "https://e.com/%ED%95%9C"),
            (
                "https://web.archive.org/web/2020/https://e.com/a",
                "https://web.archive.org/web/2020/https://e.com/a",
            ),
        ] {
            assert_eq!(
                found(text),
                [(address.to_owned(), address.to_owned())],
                "{text}"
            );
        }
        let two = found("https://a.com/x,https://b.com and http://c.com");
        let two: Vec<&str> = two.iter().map(|(shown, _)| shown.as_str()).collect();
        assert_eq!(two, ["https://a.com/x", "https://b.com", "http://c.com"]);
        let bracketed = found("(https://e.com/a),(https://e.com/b)");
        assert_eq!(bracketed.len(), 2, "{bracketed:?}");
    }

    #[test]
    fn an_address_that_is_not_whole_in_plain_text_has_no_link() {
        for text in [
            "https://",
            "http",
            "https://.",
            "https://e.com/abc\u{2026}",
            "https://e.com/abc...",
            "https://github.co\u{2026}",
            "https://shop.co.한국",
            "https://e.com/search?q=\"한글 검색\"",
            "https://e.com/a|한글",
            "https://s3.*.amazonaws.com/bucket",
            "https://e.com/org/*.git",
            "https://e.com/%s/x",
            "https://e.com/{id}/x",
            "https://e.com/<id>",
            "https://<host>/a",
            "https://$HOST/a",
            "https://e.com/docs를",
            "https://ko.wikipedia.org/wiki/한글",
            "https://my한글.kr/a",
            "https://www.my한글.kr/a",
            "https://my한글",
            "https://e.com/🎉/x",
            "https://e.com/docs(official docs)",
            "https://e.com/css?family=Roboto|Open+Sans",
            "https://e.com/search?q=\"foo bar\"",
            "https://e.com/a^b",
            "https://e.com/.../pull/12",
            "https://e.com/a's",
            "https://github.com's",
            "https://e.com/$ID/x",
            "https://e.com/:id/x",
            "https://e.com/[id]/x",
            "https://e.com/*/x",
            "http://localhost:PORT/x",
            "https://me@e.com/x",
            "xhttps://e.com",
            "vscode://a/https://e.com",
            "https://e.com/{id}/https://b.com",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }

    #[test]
    fn an_address_that_goes_on_after_a_marker_was_taken_away_has_no_link() {
        let text = "https://e.com/pkg/init.py";
        assert_eq!(addresses(text, &[18, 22])[0].url, None);
        assert_eq!(addresses("https://e.com/한글", &[14])[0].url, None);
        assert!(addresses("https://e.com/a에서", &[15])[0].url.is_some());
        let text = "https://e.com/a, and";
        assert!(addresses(text, &[15])[0].url.is_some());
    }

    #[test]
    fn a_long_run_of_brackets_and_addresses_is_read_in_one_pass() {
        let text = format!("https://e.com/{}", ")".repeat(200_000));
        assert_eq!(addresses(&text, &[]).len(), 1);
        let text = "https://e.com/a,".repeat(20_000);
        let all = addresses(&text, &[]);
        assert_eq!(all.len(), 20_000);
        let pieces = super::pieces(&text, 0, &all);
        let whole: String = pieces.iter().map(|piece| piece.text).collect();
        assert!(whole == text && pieces.len() > 20_000);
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
