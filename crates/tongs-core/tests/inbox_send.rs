#![cfg(test)]
//! The writer of the inbox (design §7.8): senders that append at once lose no line and mix none, whatever the sizes; a
//! file that cannot be appended to is refused by name; what the writer wrote is what the reader reads.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;

use tongs_core::entry::InboxPath;
use tongs_core::inbox::{FileInbox, Inbox, LINE_MAX, Letter, Offset, SendError, Sender, send};

/// A folder of the test's own under the system's temporary one, removed when the test ends.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "tongs-core-inbox-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap_or_default();
        Self(path)
    }

    /// The inbox `name` in it, named by the absolute path of its folder as the system resolves it.
    fn inbox(&self, name: &str) -> InboxPath {
        let folder = fs::canonicalize(&self.0).unwrap_or_else(|_| self.0.clone());
        InboxPath::new(folder.join(name).display().to_string()).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// How many senders there are, and how many lines each writes.
const SENDERS: usize = 4;
const EACH: usize = 40;

#[test]
fn senders_that_append_at_once_lose_no_line_and_mix_none() {
    let folder = Folder::new();
    let path = folder.inbox("in.jsonl");
    let writers: Vec<_> = (0..SENDERS)
        .map(|sender| {
            let path = path.clone();
            thread::spawn(move || {
                for n in 0..EACH {
                    // Lines of sizes that differ from sender to sender and from line to line, up to near the bound, so a
                    // write that split or interleaved would show in a line's length.
                    let pad = "p".repeat(100 + sender * 3_000 + n * 41);
                    let text = format!("{sender}:{n}:{pad}");
                    let letter =
                        Letter::new(Sender::new(format!("s{sender}")).unwrap(), text).unwrap();
                    send(&path, &letter).unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    let bytes = fs::read(path.as_str()).unwrap();
    assert!(bytes.ends_with(b"\n"), "the file ends at a line end");
    let mut seen = Vec::new();
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let letter = Letter::parse(line).unwrap_or_else(|fault| panic!("a mixed line: {fault}"));
        let mut parts = letter.text().splitn(3, ':');
        let sender: usize = parts.next().unwrap().parse().unwrap();
        let n: usize = parts.next().unwrap().parse().unwrap();
        assert_eq!(
            parts.next().unwrap().len(),
            100 + sender * 3_000 + n * 41,
            "line {sender}:{n} holds its own padding and no other's"
        );
        assert_eq!(letter.from().as_str(), format!("s{sender}"));
        seen.push((sender, n));
    }
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    let want: Vec<(usize, usize)> = (0..SENDERS)
        .flat_map(|sender| (0..EACH).map(move |n| (sender, n)))
        .collect();
    assert_eq!(sorted, want, "every line exactly once");
    for sender in 0..SENDERS {
        let own: Vec<usize> = seen
            .iter()
            .filter(|(from, _)| *from == sender)
            .map(|(_, n)| *n)
            .collect();
        assert_eq!(
            own,
            (0..EACH).collect::<Vec<_>>(),
            "sender {sender}'s own order"
        );
    }
}

#[tokio::test]
async fn what_the_writer_wrote_is_what_the_reader_reads_with_the_position_after_each_line() {
    let folder = Folder::new();
    let path = folder.inbox("in.jsonl");
    let mut written = 0_u64;
    for text in ["one", "two", "three"] {
        let letter = Letter::new(Sender::new("lead").unwrap(), text).unwrap();
        send(&path, &letter).unwrap();
        written += letter.line().len() as u64;
    }
    let items = FileInbox::new(path).fetch(Offset::START).await.unwrap();
    let texts: Vec<&str> = items
        .iter()
        .map(|item| item.what.as_ref().unwrap().text())
        .collect();
    assert_eq!(
        texts,
        ["one", "two", "three"],
        "in the order they were sent"
    );
    assert_eq!(
        items.last().map(|item| item.end),
        Some(Offset::new(written)),
        "the last position is the file's size"
    );
}

#[test]
fn a_file_that_cannot_be_appended_to_is_refused_by_name_and_a_line_over_the_bound_is_never_made() {
    let folder = Folder::new();
    let missing = folder.inbox("no-such-folder/in.jsonl");
    let letter = Letter::new(Sender::new("lead").unwrap(), "hello").unwrap();
    let refused = send(&missing, &letter).unwrap_err();
    assert!(
        matches!(&refused, SendError::Unwritable { .. })
            && refused.to_string().starts_with("inbox_unwritable:"),
        "{refused}"
    );
    let long = "x".repeat(LINE_MAX);
    let over = Letter::new(Sender::new("lead").unwrap(), long).unwrap_err();
    assert!(
        over.to_string().starts_with("inbox_line_too_long:"),
        "a letter that would not fit a line is refused when it is made, before any file is touched: {over}"
    );
}
