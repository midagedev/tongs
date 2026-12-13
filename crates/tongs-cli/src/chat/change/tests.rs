use std::fs;

use super::*;

fn write(content: &str) -> String {
    serde_json::json!({ "path": "src/lib.rs", "content": content }).to_string()
}

fn edit(old: &str, new: &str) -> String {
    serde_json::json!({ "path": "src/lib.rs", "old_text": old, "new_text": new }).to_string()
}

const LIB: &str = "pub fn parse(s: &str) -> i64 {\n    s.parse().unwrap()\n}\n";

#[test]
fn a_whole_file_write_is_the_file_as_it_is_against_the_content() {
    let after = "pub fn parse(s: &str) -> Result<i64, std::num::ParseIntError> {\n    s.trim().parse()\n}\n";
    let change = change("write", &write(after), Some(LIB)).unwrap();
    assert_eq!(
        change.diff,
        "@@ -1,3 +1,3 @@\n\
         -pub fn parse(s: &str) -> i64 {\n\
         -    s.parse().unwrap()\n\
         +pub fn parse(s: &str) -> Result<i64, std::num::ParseIntError> {\n\
         +    s.trim().parse()\n \
         }\n",
        "one hunk, the changed lines and their context; no file header"
    );
    let applied = tongs_core::tools::AppliedChange::of(LIB, after).unwrap();
    assert_eq!((applied.added, applied.removed), (2, 2));
    assert_eq!(applied.size(), "+2 −2");
}

#[test]
fn a_new_file_is_all_added_lines() {
    let change = change("write", &write("a\nb\n"), None).unwrap();
    assert_eq!(change.diff, "@@ -0,0 +1,2 @@\n+a\n+b\n");
    let applied = tongs_core::tools::AppliedChange::of("", "a\nb\n").unwrap();
    assert_eq!(applied.size(), "+2", "a side with none is left out");
}

#[test]
fn an_edit_is_the_file_with_its_one_replacement() {
    let change = change(
        "edit",
        &edit(
            "    s.parse().unwrap()\n",
            "    s.trim()\n        .parse()\n        .unwrap()\n",
        ),
        Some(LIB),
    )
    .unwrap();
    let after = LIB.replace(
        "    s.parse().unwrap()\n",
        "    s.trim()\n        .parse()\n        .unwrap()\n",
    );
    let applied = tongs_core::tools::AppliedChange::of(LIB, &after).unwrap();
    assert_eq!((applied.added, applied.removed), (3, 1));
    assert_eq!(applied.size(), "+3 −1");
    assert!(
        change.diff.starts_with("@@ -1,3 +1,5 @@\n pub fn parse"),
        "{}",
        change.diff
    );
}

#[test]
fn a_call_the_core_would_refuse_has_no_diff_and_says_why() {
    assert_eq!(
        change("edit", &edit("nowhere", "x"), Some(LIB)),
        Err(NoDiff::NoMatch)
    );
    assert_eq!(
        change("edit", &edit("aa", "b"), Some("aaa")),
        Err(NoDiff::Ambiguous(2)),
        "overlapping places count, as the core counts them"
    );
    assert_eq!(change("edit", &edit("x", "y"), None), Err(NoDiff::Missing));
    assert_eq!(
        change("edit", &edit("", "y"), Some(LIB)),
        Err(NoDiff::Arguments)
    );
    assert_eq!(
        change("write", &write(LIB), Some(LIB)),
        Err(NoDiff::NoChange)
    );
    assert_eq!(
        change("write", r#"{"path":"a"}"#, Some(LIB)),
        Err(NoDiff::Arguments)
    );
    assert_eq!(
        change("shell", "{}", Some(LIB)),
        Err(NoDiff::Arguments),
        "not a file tool"
    );
    assert!(previews("edit") && previews("write") && !previews("shell"));
    assert_eq!(NoDiff::Ambiguous(2).words(), "old_text matches 2 places");
}

#[test]
fn a_removed_line_that_starts_with_dashes_is_a_line_of_the_diff() {
    let change = change("write", &write("x\n"), Some("-- a comment\nx\n")).unwrap();
    assert_eq!(change.diff, "@@ -1,2 +1 @@\n--- a comment\n x\n");
    let applied = tongs_core::tools::AppliedChange::of("-- a comment\nx\n", "x\n").unwrap();
    assert_eq!(applied.size(), "−1");
}

/// A work folder at a temporary folder `name`, which is made again empty, and the folder's own canonical name.
fn granted(name: &str) -> (tongs_core::workfolder::WorkFolder, std::path::PathBuf) {
    let top = std::env::temp_dir().join(format!("tongs-{name}-{}", std::process::id()));
    fs::remove_dir_all(&top).ok();
    fs::create_dir_all(&top).unwrap();
    let top = fs::canonicalize(&top).unwrap();
    (
        tongs_core::workfolder::WorkFolder::new([&top]).unwrap(),
        top,
    )
}

#[test]
fn the_file_is_read_as_it_is_or_refused_by_name() {
    let (work, dir) = granted("change");
    let text = dir.join("lib.rs");
    fs::write(&text, LIB).unwrap();
    let at = |name: &str| work.resolve(name).unwrap();
    assert_eq!(current(&at("lib.rs")), Ok(Some(LIB.to_owned())));
    assert_eq!(current(&at("none.rs")), Ok(None), "no file");
    assert_eq!(current(&at(".")), Err(NoDiff::Folder));
    fs::write(dir.join("blob"), [0xff, 0xfe, 0]).unwrap();
    assert_eq!(current(&at("blob")), Err(NoDiff::NotText));
    fs::write(dir.join("large"), vec![b'a'; 1024 * 1024 + 1]).unwrap();
    assert_eq!(current(&at("large")), Err(NoDiff::TooLarge));
    fs::remove_dir_all(&dir).unwrap();
}

/// A path that is a named pipe or a socket is no file to preview: [`current`] says what it is and does not wait for a
/// writer (the pipe's other end is never opened here). Asked on a thread so a regression fails by the guard.
#[cfg(unix)]
#[test]
fn a_named_pipe_and_a_socket_are_refused_by_what_they_are_and_are_not_waited_for() {
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    use std::time::Duration;

    let (work, top) = granted("change-special");
    // `rustix` has no `mknodat` on Apple targets, where this suite runs too.
    let made = std::process::Command::new("mkfifo")
        .arg(top.join("pipe"))
        .status()
        .expect("mkfifo runs");
    assert!(made.success(), "mkfifo made the pipe: {made}");
    let _socket = UnixListener::bind(top.join("sock")).expect("a socket is bound");
    let (sender, receiver) = mpsc::channel();
    let pipe = work.resolve("pipe").unwrap();
    let sock = work.resolve("sock").unwrap();
    std::thread::spawn(move || sender.send((current(&pipe), current(&sock))).ok());
    let (pipe, sock) = receiver
        .recv_timeout(Duration::from_secs(20))
        .expect("`current` returns without a writer on the pipe");
    assert_eq!(pipe, Err(NoDiff::Special(Special::Pipe)));
    assert_eq!(sock, Err(NoDiff::Special(Special::Socket)));
    fs::remove_dir_all(&top).unwrap();
}

#[cfg(unix)]
#[test]
fn a_folder_swapped_for_a_link_after_the_call_was_planned_shows_no_file_from_outside_the_work_folder()
 {
    let (work, top) = granted("change-swap");
    fs::create_dir(top.join("d")).unwrap();
    let outside = top.with_file_name(format!(
        "{}-outside",
        top.file_name().unwrap().to_string_lossy()
    ));
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();
    // The path is resolved while `d` is a folder, as the plan of a `write` holds it, and then `d` becomes a link.
    let planned = work.resolve("d/secret.txt").unwrap();
    fs::rename(top.join("d"), top.join("d.moved")).unwrap();
    std::os::unix::fs::symlink(&outside, top.join("d")).unwrap();
    let shown = current(&planned);
    fs::remove_dir_all(&top).unwrap();
    fs::remove_dir_all(&outside).unwrap();
    assert!(
        matches!(shown, Err(NoDiff::Unreadable(_))),
        "the card shows no file, and above all not the one the link leads to: {shown:?}"
    );
}
