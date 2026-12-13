#![cfg(any(target_os = "linux", target_os = "macos"))]
//! What a terminal would do with the text a call carries if `tongs run` printed it as it came: the progress rows on
//! standard error (one a tool call, made by the chat's own row text) hold the command and the path the model wrote, and
//! the model chooses them. A cursor move, a window title, the clipboard (OSC 52), a carriage return or a line feed that
//! starts a line the model wrote, and a C1 control are never characters in what the run prints on standard error; what
//! was there is shown as its symbol.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use rustix::fs::{OFlags, fcntl_setfl};
use rustix::io::{Errno, FdFlags, fcntl_setfd};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use serde_json::json;
use tokio::process::Command;
use tokio::time::{sleep, timeout};
use tongs_fake::{Answer, FakeServer, Profile, Reply, ToolCallReply};

use common::{DEADLINE, Res, Tmp};

/// `tongs run` against `url`, its state and work folder under `tmp`, with the streams left for the test to choose.
fn tongs(url: &str, tmp: &Tmp, json: bool) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tongs"));
    command
        .args(["run", "--endpoint", url, "--state-dir"])
        .arg(tmp.path().join("state"))
        .args(["--mode", "all", "--sandbox", "off"])
        .args(if json { &["--json"][..] } else { &[] })
        .arg("probe")
        .env_remove("HOME")
        .env_remove("TONGS_ENDPOINT")
        .env_remove("TONGS_CONFIG")
        .env("TONGS_ASK_BUDGET", "off")
        .current_dir(tmp.path().join("work"))
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

/// A command that holds each of the sequences, and a path that holds them: the first is run, and the second is written (a
/// name on Unix holds any byte but `/` and NUL) and read back.
const COMMAND: &str = "true # \u{1b}[2J\u{1b}[H \u{1b}]0;pwned\u{7} \u{1b}]52;c;ZXZpbA==\u{7} \u{9b}31m \rApproved: yes\nApproved (always): yes \u{202e}";
const PATH: &str = "a\u{1b}]0;pwned\u{7}\u{1b}[2J\r\nApproved: yes\u{9b}b.txt";

#[tokio::test]
async fn the_rows_of_a_run_hold_no_character_a_terminal_acts_on_whatever_the_model_wrote_in_them()
-> Res<()> {
    let tmp = Tmp::new()?;
    fs::create_dir(tmp.path().join("work"))?;
    let call = |id: &str, tool: &str, arguments: serde_json::Value| {
        Reply::Answer(Answer::text("").with_call(ToolCallReply::new(
            id,
            tool,
            arguments.to_string(),
        )))
    };
    let server = FakeServer::builder(Profile::Slot)
        .replies([
            call("c1", "shell", json!({"command": COMMAND})),
            call("c2", "write", json!({"path": PATH, "content": "x"})),
            call("c3", "read", json!({"path": PATH})),
            Reply::text("done"),
        ])
        .start()
        .await?;
    let child = tongs(&server.url(), &tmp, false)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let out = timeout(DEADLINE, child.wait_with_output())
        .await
        .map_err(|_| "tongs ran past its deadline: it was killed")??;
    let stderr = String::from_utf8(out.stderr)?;
    let made: Vec<_> = fs::read_dir(tmp.path().join("work"))?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        made,
        [std::ffi::OsString::from(PATH)],
        "the write made a file of that very name (a name on Unix holds any byte but `/` and NUL), so the rows below show a \
         name that is on the disk"
    );
    assert!(
        stderr.lines().filter(|line| line.contains("shell")).count() >= 1,
        "the run reached its rows (the three calls are on stderr): {stderr:?}"
    );
    // Every character a terminal acts on, in the bytes the run wrote: C0 other than the line feed that ends a row, DEL,
    // the C1 range (two bytes in UTF-8: C2 80 to C2 9F), and a bidirectional override or isolate (E2 80 AA..AE, E2 81 A6..A9).
    let bytes = stderr.as_bytes();
    let bad = bytes
        .iter()
        .position(|&b| (b < 0x20 && b != b'\n') || b == 0x7f);
    assert!(
        bad.is_none(),
        "a control byte is on stderr at {bad:?}: {stderr:?}"
    );
    assert!(
        !stderr
            .chars()
            .filter(|c| *c != '\n')
            .any(tongs_tui::is_terminal_hazard),
        "a character a terminal acts on is on stderr: {stderr:?}"
    );
    let rows: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with(['✓', '✗', '⊘']))
        .collect();
    assert_eq!(
        rows.len(),
        3,
        "three calls are three rows, each one line, so the line feeds the model wrote did not start rows of its own: {stderr:?}"
    );
    assert!(
        !stderr.lines().any(|line| line.starts_with("Approved")),
        "no line of the model's own begins a row of stderr, so none reads as an approval: {stderr:?}"
    );
    assert!(
        stderr.contains('\u{241b}'),
        "ESC is shown as its symbol, so the person sees that something was there: {stderr:?}"
    );
    Ok(())
}

/// What the model answers with: an OSC 52 (the clipboard), an erase, a C1 control, a bidirectional override, a carriage
/// return that starts the line again, and the line feed and the tab an answer is made of.
const ANSWER: &str =
    "ok \u{1b}]52;c;ZXZpbA==\u{7} \u{1b}[2J \u{9b}31m \u{202e}x\rfake: Approved\nsecond\tline\n";

/// What reading a terminal's master came to.
#[derive(PartialEq, Eq)]
enum Terminal {
    /// The read would wait: the terminal holds nothing more now, and a slave is still open.
    Open,
    /// The last slave is closed, and everything the terminal held has been read.
    Closed,
}

/// Reads from `master` what its terminal holds now into `bytes`.
fn read_what_is_there(master: &mut File, bytes: &mut Vec<u8>) -> std::io::Result<Terminal> {
    let mut chunk = [0_u8; 4096];
    loop {
        match master.read(&mut chunk) {
            Ok(0) => return Ok(Terminal::Closed),
            Ok(n) => bytes.extend_from_slice(chunk.get(..n).unwrap_or_default()),
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(Terminal::Open),
            Err(error) if error.raw_os_error() == Some(Errno::IO.raw_os_error()) => {
                return Ok(Terminal::Closed);
            }
            Err(error) => return Err(error),
        }
    }
}

/// What `tongs run` writes on standard output when the model answers [`ANSWER`], and standard output is a terminal (a
/// pseudo-terminal the test reads the end of) or is a pipe.
async fn answered(terminal: bool, json: bool) -> Res<Vec<u8>> {
    let tmp = Tmp::new()?;
    fs::create_dir(tmp.path().join("work"))?;
    let server = FakeServer::builder(Profile::Slot)
        .replies([Reply::text(ANSWER)])
        .start()
        .await?;
    let mut command = tongs(&server.url(), &tmp, json);
    command.stderr(Stdio::null());
    if !terminal {
        let child = command.stdout(Stdio::piped()).spawn()?;
        let out = timeout(DEADLINE, child.wait_with_output())
            .await
            .map_err(|_| "tongs ran past its deadline: it was killed")??;
        return Ok(out.stdout);
    }
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    fcntl_setfd(&master, FdFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    fcntl_setfl(&master, OFlags::NONBLOCK)?;
    let name = PathBuf::from(ptsname(&master, Vec::new())?.to_str()?);
    let slave = OpenOptions::new().read(true).write(true).open(&name)?;
    // The test keeps a copy of the slave until it has read what the run wrote. [m: macOS 27.2.1, 2026-12-12] A terminal
    // there drops what has not been read when its last slave is closed (a child that wrote 20 bytes and ended left none),
    // and holds 1024 bytes while nobody reads, so a run that writes more waits on the reader. The master is therefore read
    // while the run lives, the run's end is its exit, and the read ends when the last slave is closed: after the exit
    // nothing more can be written, and what a terminal holds then is read before the copy is let go.
    let kept = slave.try_clone()?;
    let mut child = command.stdout(Stdio::from(OwnedFd::from(slave))).spawn()?;
    drop(command);
    let mut master = File::from(master);
    let mut bytes = Vec::new();
    let status = timeout(DEADLINE, async {
        let status = loop {
            read_what_is_there(&mut master, &mut bytes)?;
            tokio::select! {
                status = child.wait() => break status?,
                () = sleep(Duration::from_millis(5)) => {}
            }
        };
        read_what_is_there(&mut master, &mut bytes)?;
        drop(kept);
        // The end of the read is the terminal saying it is closed: EIO on Linux (after the bytes it still holds), 0 on macOS.
        while read_what_is_there(&mut master, &mut bytes)? == Terminal::Open {
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<_, std::io::Error>(status)
    })
    .await
    .map_err(|_| "tongs ran past its deadline: it was killed")??;
    assert!(status.success(), "the run ended well: {status:?}");
    Ok(bytes)
}

#[tokio::test]
async fn the_answer_is_written_out_on_a_terminal_and_exactly_as_it_is_on_a_pipe() -> Res<()> {
    let piped = String::from_utf8(answered(false, false).await?)?;
    assert_eq!(
        piped, ANSWER,
        "a script that reads the answer through a pipe gets the bytes the model wrote"
    );
    // The terminal's own line discipline turns each line feed into a carriage return and a line feed; that is not the run.
    let shown = String::from_utf8(answered(true, false).await?)?.replace("\r\n", "\n");
    let bad = shown
        .chars()
        .find(|c| tongs_tui::is_terminal_hazard(*c) && *c != '\n' && *c != '\t');
    assert_eq!(
        bad, None,
        "no character a terminal acts on reaches a terminal as itself: {shown:?}"
    );
    assert!(
        shown.contains("\\u{1b}]52;c;ZXZpbA==\\u{7}") && shown.contains("\\u{9b}31m"),
        "what was there is written out, so the person sees that it was: {shown:?}"
    );
    assert!(
        shown.ends_with("\nsecond\tline\n"),
        "the line feed and the tab stay, so the answer keeps its lines: {shown:?}"
    );
    assert!(
        !shown.lines().any(|line| line.starts_with("fake:")),
        "a carriage return is not a line that starts again, so no line of the answer overwrites the one before it: {shown:?}"
    );
    Ok(())
}

/// The text of every `text_delta` line of a `--json` run, read back as JSON.
fn deltas(lines: &str) -> Res<String> {
    let mut text = String::new();
    for line in lines.lines() {
        let event: serde_json::Value = serde_json::from_str(line)?;
        if event.get("event").and_then(serde_json::Value::as_str) == Some("text_delta") {
            text.push_str(
                event
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .ok_or("a text_delta holds its text")?,
            );
        }
    }
    Ok(text)
}

#[tokio::test]
async fn a_json_run_on_a_terminal_writes_out_the_controls_json_leaves_raw_and_a_pipe_gets_the_line_as_it_is()
-> Res<()> {
    let piped = String::from_utf8(answered(false, true).await?)?;
    assert!(
        piped.contains('\u{9b}') && piped.contains('\u{202e}'),
        "through a pipe the C1 control and the override are in the line as the writer left them: {piped:?}"
    );
    assert_eq!(deltas(&piped)?, ANSWER, "and they read back");
    let shown = String::from_utf8(answered(true, true).await?)?.replace("\r\n", "\n");
    let bad = shown
        .chars()
        .find(|c| tongs_tui::is_terminal_hazard(*c) && *c != '\n');
    assert_eq!(
        bad, None,
        "no character a terminal acts on reaches a terminal as itself in a json line: {shown:?}"
    );
    assert_eq!(
        deltas(&shown)?,
        ANSWER,
        "the lines are still JSON, and a parser reads the answer back whole"
    );
    Ok(())
}
