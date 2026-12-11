#![cfg(test)]
//! The prompt history of a project: kept across reopen, per folder, bounded, whole under writers that meet.

#[path = "common/disk.rs"]
#[expect(
    dead_code,
    reason = "the shared helpers' journal-lines writer is not used here"
)]
mod disk;

use std::sync::Arc;

use disk::TempDir;
use tongs_core::store::{Appended, DirStore, ENTRY_MAX, FILE_MAX, HistoryKey, Holder, Store};

fn store(dir: &TempDir) -> DirStore {
    DirStore::new(dir.path().join("sessions"), Holder::fixed(1))
}

fn key() -> HistoryKey {
    HistoryKey::of_folder("/work/project")
}

#[tokio::test]
async fn a_project_with_no_history_reads_as_empty() {
    let dir = TempDir::new();
    let read = store(&dir).read_history(&key(), 1000).await.unwrap();
    assert!(read.entries.is_empty());
    assert_eq!(read.unreadable, 0);
}

#[tokio::test]
async fn prompts_come_back_after_the_store_is_opened_again_oldest_first() {
    let dir = TempDir::new();
    let first = store(&dir);
    for line in ["one", "two with spaces", "multi\nline", "한글 \u{301}"] {
        assert_eq!(
            first.append_history(&key(), line).await.unwrap(),
            Appended::Written
        );
    }
    drop(first);
    let reopened = store(&dir);
    let read = reopened.read_history(&key(), 1000).await.unwrap();
    assert_eq!(
        read.entries,
        ["one", "two with spaces", "multi\nline", "한글 \u{301}"]
    );
    reopened.append_history(&key(), "five").await.unwrap();
    let read = reopened.read_history(&key(), 1000).await.unwrap();
    assert_eq!(read.entries.last().map(String::as_str), Some("five"));
}

#[tokio::test]
async fn another_folder_has_its_own_history() {
    let dir = TempDir::new();
    let store = store(&dir);
    let other = HistoryKey::of_folder("/work/other");
    store.append_history(&key(), "mine").await.unwrap();
    store.append_history(&other, "theirs").await.unwrap();
    assert_eq!(
        store.read_history(&key(), 10).await.unwrap().entries,
        ["mine"]
    );
    assert_eq!(
        store.read_history(&other, 10).await.unwrap().entries,
        ["theirs"]
    );
}

#[tokio::test]
async fn a_read_takes_the_newest_prompts_up_to_its_bound() {
    let dir = TempDir::new();
    let store = store(&dir);
    for n in 0..7 {
        store
            .append_history(&key(), &format!("p{n}"))
            .await
            .unwrap();
    }
    assert_eq!(
        store.read_history(&key(), 3).await.unwrap().entries,
        ["p4", "p5", "p6"]
    );
    assert!(
        store
            .read_history(&key(), 0)
            .await
            .unwrap()
            .entries
            .is_empty()
    );
}

#[tokio::test]
async fn a_prompt_over_the_bound_is_not_written_and_one_at_the_bound_is() {
    let dir = TempDir::new();
    let store = store(&dir);
    let long = "x".repeat(ENTRY_MAX + 1);
    assert_eq!(
        store.append_history(&key(), &long).await.unwrap(),
        Appended::TooLong {
            bytes: ENTRY_MAX + 1
        }
    );
    assert!(
        store
            .read_history(&key(), 10)
            .await
            .unwrap()
            .entries
            .is_empty(),
        "nothing was written"
    );
    let exact = "y".repeat(ENTRY_MAX);
    assert_eq!(
        store.append_history(&key(), &exact).await.unwrap(),
        Appended::Written
    );
    assert_eq!(
        store.read_history(&key(), 10).await.unwrap().entries,
        [exact]
    );
}

#[tokio::test]
async fn a_corrupt_line_and_a_torn_end_are_skipped_and_counted_never_guessed() {
    let dir = TempDir::new();
    let store = store(&dir);
    store.append_history(&key(), "good").await.unwrap();
    let file = dir
        .path()
        .join("sessions")
        .join("history")
        .join(format!("{}.jsonl", key().as_str()));
    let mut text = std::fs::read(&file).unwrap();
    text.extend_from_slice(b"garbage\n\"after\"\n\"torn");
    std::fs::write(&file, text).unwrap();
    let read = store.read_history(&key(), 10).await.unwrap();
    assert_eq!(read.entries, ["good", "after"]);
    assert_eq!(read.unreadable, 1, "the garbage line, not the torn end");
}

/// A prompt of about 4000 bytes that says who wrote it and which one it was.
fn big(writer: usize, n: usize) -> String {
    let mut line = format!("w{writer}-n{n}-");
    line.push_str(&"z".repeat(4000 - line.len()));
    line
}

#[tokio::test]
async fn a_full_file_is_moved_aside_and_a_read_spans_both() {
    let dir = TempDir::new();
    let store = store(&dir);
    let count = usize::try_from(FILE_MAX / 4000).unwrap() + 40;
    for n in 0..count {
        store.append_history(&key(), &big(0, n)).await.unwrap();
    }
    let history = dir.path().join("sessions").join("history");
    let older = history.join(format!("{}.jsonl.1", key().as_str()));
    assert!(
        older.exists(),
        "the file went past its bound and was moved aside"
    );
    let current = std::fs::metadata(history.join(format!("{}.jsonl", key().as_str())))
        .unwrap()
        .len();
    assert!(
        current < FILE_MAX,
        "the file a write appends to is under the bound: {current}"
    );
    let read = store.read_history(&key(), count).await.unwrap();
    assert_eq!(read.entries.len(), count, "no prompt was lost by the move");
    assert_eq!(read.entries.first(), Some(&big(0, 0)));
    assert_eq!(read.entries.last(), Some(&big(0, count - 1)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writers_that_meet_lose_no_prompt_and_break_no_line_even_across_the_move_aside() {
    let dir = TempDir::new();
    // Two stores over one root: two chats of one project, each with its own tasks.
    let stores = [Arc::new(store(&dir)), Arc::new(store(&dir))];
    let (writers, each) = (8_usize, 40_usize);
    let mut tasks = Vec::new();
    for writer in 0..writers {
        let store = Arc::clone(&stores[writer % 2]);
        tasks.push(tokio::spawn(async move {
            for n in 0..each {
                store.append_history(&key(), &big(writer, n)).await.unwrap();
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let total = writers * each;
    assert!(
        u64::try_from(total).unwrap() * 4000 > FILE_MAX,
        "the writes are enough to cross the bound while the writers meet"
    );
    let read = stores[0].read_history(&key(), total).await.unwrap();
    assert_eq!(read.unreadable, 0, "every line is whole");
    assert_eq!(read.entries.len(), total, "every prompt is there once");
    for writer in 0..writers {
        let mine: Vec<&String> = read
            .entries
            .iter()
            .filter(|e| e.starts_with(&format!("w{writer}-")))
            .collect();
        let expected: Vec<String> = (0..each).map(|n| big(writer, n)).collect();
        assert_eq!(
            mine,
            expected.iter().collect::<Vec<_>>(),
            "writer {writer}'s prompts are all there, in its order"
        );
    }
}

#[tokio::test]
async fn the_history_beside_the_sessions_is_not_a_session() {
    let dir = TempDir::new();
    let store = store(&dir);
    store.append_history(&key(), "one").await.unwrap();
    assert!(
        store.list().await.unwrap().is_empty(),
        "the history folder is not listed as a session"
    );
    let session = dir
        .path()
        .join("sessions")
        .join("0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&session).unwrap();
    assert_eq!(
        store.list().await.unwrap().len(),
        1,
        "a session folder beside it is"
    );
}

#[tokio::test]
async fn a_write_after_a_torn_end_starts_a_line_of_its_own_and_the_fragment_is_counted_once() {
    let dir = TempDir::new();
    let store = store(&dir);
    store.append_history(&key(), "good").await.unwrap();
    let file = history_file(&dir);
    let mut text = std::fs::read(&file).unwrap();
    // A crash or a full disk cut the last line: no newline ends the file.
    text.extend_from_slice(b"\"torn");
    std::fs::write(&file, text).unwrap();
    store.append_history(&key(), "after").await.unwrap();
    let read = store.read_history(&key(), 10).await.unwrap();
    assert_eq!(
        read.entries,
        ["good", "after"],
        "the new prompt is kept whole, not joined onto the fragment"
    );
    assert_eq!(
        read.unreadable, 1,
        "the fragment is one line that cannot be read"
    );
    store.append_history(&key(), "later").await.unwrap();
    let read = store.read_history(&key(), 10).await.unwrap();
    assert_eq!(
        (read.entries.len(), read.unreadable),
        (3, 1),
        "a file that ends in a newline gets no extra one, so the fragment is not counted again"
    );
}

/// The project's current history file in `dir`.
fn history_file(dir: &TempDir) -> std::path::PathBuf {
    dir.path()
        .join("sessions")
        .join("history")
        .join(format!("{}.jsonl", key().as_str()))
}

#[cfg(unix)]
fn mode_of(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[tokio::test]
async fn the_history_a_write_makes_is_private_to_its_owner() {
    let dir = TempDir::new();
    let store = store(&dir);
    store.append_history(&key(), "secret").await.unwrap();
    let file = history_file(&dir);
    let folder = file.parent().unwrap();
    assert_eq!(mode_of(folder), 0o700, "the history folder");
    assert_eq!(mode_of(&file), 0o600, "the history file");
    assert_eq!(
        mode_of(&folder.join(format!("{}.lock", key().as_str()))),
        0o600,
        "the lock file"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_history_that_was_there_keeps_the_mode_it_has() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let file = history_file(&dir);
    let folder = file.parent().unwrap();
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(&file, "\"old\"\n").unwrap();
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    store(&dir).append_history(&key(), "new").await.unwrap();
    assert_eq!(
        mode_of(folder),
        0o755,
        "an existing folder is left as it is"
    );
    assert_eq!(mode_of(&file), 0o644, "an existing file is left as it is");
}
