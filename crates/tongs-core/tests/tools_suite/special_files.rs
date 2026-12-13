//! A named pipe, a socket or a device in the work folder: no file tool opens one to read it, so none waits for a writer
//! that never comes. `grep` counts it, `list` and the overview say what it is, `read`, `edit` and `write` refuse it by name,
//! and a `.gitignore` that is one has no rules and holds nothing up.
//!
//! Each call runs on a runtime of its own with a guard: a call stuck in `open(2)` on a pipe keeps its blocking thread, which
//! a runtime's drop would wait for, so the guard gives the runtime up without waiting and lets the thread go with a writer
//! that does not wait. A test that fails does so by naming the call that did not return, and never by hanging.

use std::future::Future;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{CWD, Mode, OFlags, openat};
use serde_json::json;
use tongs_core::tools::{Protected, overview};
use tongs_core::workfolder::WorkFolder;

use crate::support::{TempDir, call, cx_over, make_pipe, toolbox};

/// How long a call may run before it is called blocked: far longer than any call over a few local names.
const GUARD: Duration = Duration::from_secs(20);

/// What `future` gives, run to its end on a runtime of its own within [`GUARD`]. A call that does not return in time is
/// reported by `what`, after the blocked reader of each of `pipes` was let through by a writer that does not wait (it
/// finds no reader when nothing waits, and so does nothing).
fn finished<T>(what: &str, pipes: &[&Path], future: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let got = runtime.block_on(async { tokio::time::timeout(GUARD, future).await });
    if got.is_err() {
        for pipe in pipes {
            openat(CWD, *pipe, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()).ok();
        }
    }
    runtime.shutdown_background();
    got.unwrap_or_else(|_| {
        panic!("{what} did not return within {GUARD:?}: it waits for a writer on a named pipe")
    })
}

/// A work folder holding `a.txt` (`alpha`), a named pipe called `pipe` and a socket called `sock`; the socket's listener is
/// returned so the socket stays a socket.
fn folder(test: &str) -> (TempDir, PathBuf, UnixListener) {
    let dir = TempDir::new(test);
    dir.file("a.txt", "alpha\n");
    let pipe = dir.join("pipe");
    make_pipe(&pipe);
    let socket = UnixListener::bind(dir.join("sock")).expect("a socket is bound");
    (dir, pipe, socket)
}

#[test]
fn grep_goes_past_a_pipe_and_a_socket_and_counts_both_as_special() {
    let (dir, pipe, _socket) = folder("sp_grep");
    let toolbox = toolbox(cx_over(&[dir.path()]));
    let text = finished(
        "grep",
        &[&pipe],
        call(&toolbox, "grep", &json!({"pattern": "alpha"})),
    )
    .expect("grep answers");
    assert!(
        text.contains("a.txt:1: alpha"),
        "the regular file beside them is searched: {text}"
    );
    assert!(
        text.contains("[skipped: 2 special files (named pipe, socket or device)]"),
        "both are counted in the footer, by a state of their own and not as unreadable: {text}"
    );
}

/// `tool` called with `args` over a folder that holds a pipe and a socket: refused by the name `special_file`, and told to the
/// model as what the path is.
fn refused_as_special(test: &str, tool: &str, args: &serde_json::Value, what: &str) {
    let (dir, pipe, _socket) = folder(test);
    let toolbox = toolbox(cx_over(&[dir.path()]));
    let error = finished(tool, &[&pipe], call(&toolbox, tool, args))
        .expect_err("a pipe or a socket is not read");
    assert_eq!(
        error.name(),
        "special_file",
        "{tool} {args}: refused by a name of its own, not as a folder or an I/O error: {error}"
    );
    let said = error.for_model();
    assert!(
        said.contains(what),
        "{tool}: the model is told the path is a {what}: {said}"
    );
}

#[test]
fn read_of_a_named_pipe_is_refused_by_name_and_does_not_wait_for_a_writer() {
    refused_as_special("sp_read", "read", &json!({"path": "pipe"}), "named pipe");
}

#[test]
fn read_of_a_socket_is_refused_by_name() {
    refused_as_special("sp_rsock", "read", &json!({"path": "sock"}), "socket");
}

#[test]
fn edit_of_a_named_pipe_is_refused_by_name_and_does_not_wait_for_a_writer() {
    refused_as_special(
        "sp_edit",
        "edit",
        &json!({"path": "pipe", "old_text": "a", "new_text": "b"}),
        "named pipe",
    );
}

#[test]
fn grep_naming_a_pipe_outright_is_refused_by_name_and_does_not_wait_for_a_writer() {
    refused_as_special(
        "sp_gpipe",
        "grep",
        &json!({"pattern": "x", "path": "pipe"}),
        "named pipe",
    );
}

#[test]
fn write_over_a_pipe_is_refused_by_name_and_leaves_the_pipe() {
    let (dir, pipe, _socket) = folder("sp_write");
    let toolbox = toolbox(cx_over(&[dir.path()]));
    let error = finished(
        "write",
        &[&pipe],
        call(&toolbox, "write", &json!({"path": "pipe", "content": "x"})),
    )
    .expect_err("a pipe is not replaced by a file");
    assert_eq!(
        error.name(),
        "special_file",
        "write: refused by name: {error}"
    );
    let kept = std::fs::symlink_metadata(&pipe).expect("the name is still there");
    assert!(
        std::os::unix::fs::FileTypeExt::is_fifo(&kept.file_type()),
        "the pipe is still a pipe, not a file that took its place"
    );
}

#[test]
fn list_and_the_overview_say_what_a_pipe_and_a_socket_are() {
    let (dir, pipe, _socket) = folder("sp_list");
    let toolbox = toolbox(cx_over(&[dir.path()]));
    let listed =
        finished("list", &[&pipe], call(&toolbox, "list", &json!({}))).expect("list answers");
    let lines: Vec<&str> = listed.lines().collect();
    assert!(
        lines.contains(&"pipe (named pipe)") && lines.contains(&"sock (socket)"),
        "each is said by what it is, not given a size as a file: {listed}"
    );
    let work = WorkFolder::new([dir.path()]).expect("grant the folder");
    let note = finished("overview", &[&pipe], overview(&work))
        .expect("the overview answers")
        .expect("a folder with entries has one");
    assert!(
        note.lines().any(|line| line == "pipe (named pipe)"),
        "the overview carries the same lines as list: {note}"
    );
}

#[test]
fn a_gitignore_that_is_a_pipe_has_no_rules_and_holds_nothing_up() {
    let dir = TempDir::new("sp_ignore");
    dir.file("a.txt", "alpha\n");
    let pipe = dir.join(".gitignore");
    make_pipe(&pipe);
    let toolbox = toolbox(cx_over(&[dir.path()]));
    let listed =
        finished("list", &[&pipe], call(&toolbox, "list", &json!({}))).expect("list answers");
    assert!(
        listed.lines().any(|line| line == "a.txt (6 bytes)"),
        "the file beside it is listed: {listed}"
    );
    let found = finished(
        "grep",
        &[&pipe],
        call(&toolbox, "grep", &json!({"pattern": "alpha"})),
    )
    .expect("grep answers");
    assert!(
        found.contains("a.txt:1: alpha"),
        "the file is searched, no rule hiding it: {found}"
    );
    let work = WorkFolder::new([dir.path()]).expect("grant the folder");
    let note = finished("overview", &[&pipe], overview(&work)).expect("the overview answers");
    assert!(
        note.is_some_and(|note| note.contains("a.txt (6 bytes)")),
        "the overview lists the file too"
    );
}

/// A `.git` that is a pipe or a socket is no gitfile: the protection places without reading it. Asked on a thread, so a
/// regression fails by the guard (after the blocked reader is let through by a writer that does not wait).
#[test]
fn a_dot_git_that_is_a_pipe_is_no_gitfile_and_is_not_waited_for() {
    let dir = TempDir::new("sp_git");
    let pipe = dir.join(".git");
    make_pipe(&pipe);
    let work = WorkFolder::new([dir.path()]).expect("grant the folder");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(Protected::new(&work, None, None).is_ok()).ok());
    let Ok(placed) = receiver.recv_timeout(GUARD) else {
        openat(CWD, &pipe, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()).ok();
        panic!("Protected::new did not return within {GUARD:?}: it waits for a writer on `.git`");
    };
    assert!(
        placed,
        "a `.git` that is not a regular file protects no folder and is no error"
    );
}
