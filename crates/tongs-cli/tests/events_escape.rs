#![cfg(any(target_os = "linux", target_os = "macos"))]
//! What `tongs run -p` and `tongs run --script` write on standard error with `--events`: one JSON object a line, whose
//! strings hold what the model, a server and the person wrote. JSON escapes the C0 controls and nothing else, so DEL, the
//! C1 controls and the bidirectional overrides would reach a terminal that reads standard error as themselves, and act
//! there: U+009B is an 8-bit CSI and U+009D an 8-bit OSC. Every line is written out, on a pipe as on a terminal (a
//! pseudo-terminal the test reads the end of), and still parses as the text that went in.
//!
//! A run of either kind has no tools, but a tool call in the answer is still streamed and answered as a slip, so the call
//! kinds that need neither a planned call nor an approver are here too. The kinds only a session with tools, an inbox or
//! an outbox can send (`call_planned`, `approval_*`, `call_started`, `posted`, `received`, `inbox_refused`) and the notes
//! are held in `src/player/tests/`, at the writer.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rustix::fs::{OFlags, fcntl_setfl};
use rustix::io::{Errno, FdFlags, fcntl_setfd};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::{sleep, timeout};
use tongs_fake::{Answer, ErrorObject, FakeServer, Profile, Reply, StatusCode, ToolCallReply};

use common::{DEADLINE, Res, Tmp};

/// One character of each class, with how JSON writes it when it is written out: the C0 controls, which `serde_json`
/// escapes on every stream (ESC, BEL, CR, the line feed and the tab), and what it leaves raw: DEL, the C1 controls and a
/// bidirectional override and isolate.
const CLASSES: [(&str, char, &str); 10] = [
    ("ESC", '\u{1b}', "\\u001b"),
    ("BEL", '\u{7}', "\\u0007"),
    ("CR", '\r', "\\r"),
    ("LF", '\n', "\\n"),
    ("TAB", '\t', "\\t"),
    ("DEL", '\u{7f}', "\\u007f"),
    ("C1 CSI", '\u{9b}', "\\u009b"),
    ("C1 OSC", '\u{9d}', "\\u009d"),
    ("override", '\u{202e}', "\\u202e"),
    ("isolate", '\u{2067}', "\\u2067"),
];

/// What the model answers: each class once, in the sequences they come in. An erase of the screen, a window title, an
/// OSC 52 (the clipboard), a carriage return that starts the line again, a C1 colour, a C1 title, and the line feed and
/// the tab an answer is made of.
const ANSWER: &str = "a\u{1b}[2Jb\u{7}c\u{1b}]0;title\u{7}d\re\u{1b}]52;c;ZXZpbA==\u{7}f\tg\nh\u{7f}i\u{9b}31mj\u{9d}8;;title\u{7}k\u{202e}l\u{2067}m";

/// What it reasons before the answer: a C1 erase, DEL, an override and an isolate.
const THOUGHT: &str = "p\u{9b}2Jq\u{7f}r\u{202e}s\u{2067}t";

/// The name of the model a server serves and says answered, as a router or a swap names one.
const MODEL: &str = "other\u{9b}-7b\u{202e}";

/// What a run wrote: how it ended and its two streams, as bytes.
#[derive(Debug)]
struct Written {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// `tongs run` against `url` with `--events`, its journals under `state`, run in `work`, with the variables the binary
/// reads cleared. The streams are the test's to wire.
fn tongs(url: &str, state: &Path, work: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tongs"));
    command
        .args(["run", "--endpoint", url, "--events", "--state-dir"])
        .arg(state)
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("HOME")
        .env_remove("LOCALAPPDATA")
        .env_remove("APPDATA")
        .env_remove("TONGS_ENDPOINT")
        .env_remove("TONGS_CONFIG")
        .env_remove("TERM")
        .env_remove("NO_COLOR")
        .env_remove("COLORTERM")
        .env("TONGS_ASK_BUDGET", "off")
        .current_dir(work)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

/// [`tongs`] for `tongs run -p TEXT`.
fn prompt(url: &str, state: &Path, work: &Path, text: &str) -> Command {
    let mut command = tongs(url, state, work);
    command.args(["-p", text]);
    command
}

/// [`tongs`] for `tongs run --script FILE`.
fn script(url: &str, state: &Path, work: &Path, path: &Path) -> Command {
    let mut command = tongs(url, state, work);
    command.arg("--script").arg(path);
    command
}

/// A folder the run works in, and a state directory beside it whose name holds a character JSON leaves raw: the log's
/// first line names that directory.
fn places() -> Res<(Tmp, PathBuf, PathBuf)> {
    let tmp = Tmp::new()?;
    let state = tmp.path().join("state\u{9b}");
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    Ok((tmp, state, work))
}

/// A script file of `text` under `tmp`.
fn script_file(tmp: &Tmp, text: &str) -> Res<PathBuf> {
    let path = tmp.path().join("s.txt");
    fs::write(&path, text)?;
    Ok(path)
}

/// Runs `command` with a pipe on each stream.
async fn piped(command: &mut Command) -> Res<Written> {
    let out = timeout(
        DEADLINE,
        command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| "tongs ran past its deadline: it was killed")??;
    Ok(Written {
        code: out.status.code(),
        stdout: out.stdout,
        stderr: out.stderr,
    })
}

/// The lines of a log that are events.
fn logged(stream: &str) -> Vec<&str> {
    stream
        .lines()
        .filter(|line| line.starts_with('{'))
        .collect()
}

/// The lines of a log that are not events: the outcome line of a prompt run, and the refusal that ends a failed run.
fn plain(stream: &str) -> Vec<&str> {
    stream
        .lines()
        .filter(|line| !line.starts_with('{'))
        .collect()
}

/// The event lines of a log, parsed: each is one JSON object, or the test stops here.
fn events(stream: &str) -> Res<Vec<Value>> {
    logged(stream)
        .iter()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

/// The `field` of every event of `kind`, joined as it streamed.
fn text_of(events: &[Value], kind: &str, field: &str) -> String {
    events
        .iter()
        .filter(|event| event["event"] == kind)
        .filter_map(|event| event[field].as_str())
        .collect()
}

/// The one event of `kind`, when the log has it.
fn one<'a>(events: &'a [Value], kind: &str) -> Option<&'a Value> {
    events.iter().find(|event| event["event"] == kind)
}

/// What a stream holds of each class: how many times a character is on it as itself, and how many times JSON's way of
/// writing it is. A line feed ends a line, so it is not counted as itself.
fn classes_on(stream: &str) -> String {
    CLASSES
        .iter()
        .map(|(name, c, written)| {
            let raw = if *c == '\n' {
                0
            } else {
                stream.chars().filter(|x| x == c).count()
            };
            format!(
                "{name}: {raw} as itself, {} written",
                stream.matches(written).count()
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The classes a stream holds as itself (a line feed excluded), and its first line that holds one.
fn raw_on(stream: &str) -> (Vec<&'static str>, String) {
    let classes = CLASSES
        .iter()
        .filter(|(_, c, _)| *c != '\n' && stream.contains(*c))
        .map(|(name, _, _)| *name)
        .collect();
    let first = stream
        .lines()
        .enumerate()
        .find(|(_, line)| line.chars().any(tongs_tui::is_terminal_hazard))
        .map_or_else(
            || "none".to_owned(),
            |(at, line)| format!("line {at}: {line:?}"),
        );
    (classes, first)
}

/// What the log of the prompt run holds, on a pipe or on a terminal.
fn prompt_log(stream: &str, state: &Path) -> Res<()> {
    assert_eq!(
        plain(stream).len(),
        1,
        "the outcome line of the one turn is the only line that is not an event: {stream:?}"
    );
    let events = events(stream)?;
    assert_eq!(
        text_of(&events, "text_delta", "text"),
        ANSWER,
        "the answer's text is whole when the lines are read back"
    );
    assert_eq!(
        text_of(&events, "thought_delta", "text"),
        THOUGHT,
        "and the reasoning's"
    );
    let (raw, first) = raw_on(stream);
    assert!(
        raw.is_empty(),
        "on standard error as itself: {raw:?} ({first}); {}",
        classes_on(stream)
    );
    assert!(
        CLASSES
            .iter()
            .all(|(_, _, written)| stream.contains(*written)),
        "each class is on the log as JSON writes it: {}",
        classes_on(stream)
    );
    let first = events.first().ok_or("the log is empty")?;
    assert_eq!(
        (first["event"].clone(), first["journal"].clone()),
        (
            json!("session"),
            json!(format!("{}/sessions", state.display()))
        ),
        "the first line, the session's, names the journal folder as it is: {first:?}"
    );
    for kind in [
        "run_started",
        "turn_started",
        "waiting",
        "first_token",
        "turn_ended",
        "run_ended",
    ] {
        assert!(
            one(&events, kind).is_some(),
            "the prompt run logs a {kind} event: {stream:?}"
        );
    }
    Ok(())
}

/// The server that answers [`ANSWER`] after reasoning [`THOUGHT`].
async fn answering() -> Res<FakeServer> {
    FakeServer::builder(Profile::Slot)
        .replies([Reply::Answer(Answer::text(ANSWER).with_reasoning(THOUGHT))])
        .start()
        .await
        .map_err(Into::into)
}

#[tokio::test]
async fn the_events_of_a_prompt_run_write_out_what_json_leaves_raw_and_a_pipe_reads_the_same_text_back()
-> Res<()> {
    let (_tmp, state, work) = places()?;
    let server = answering().await?;
    let written = piped(&mut prompt(&server.url(), &state, &work, "hello")).await?;
    server.shutdown().await?;
    assert_eq!(written.code, Some(0), "the run ended well: {written:?}");
    let stdout = String::from_utf8(written.stdout)?;
    let stderr = String::from_utf8(written.stderr)?;
    assert_eq!(
        stdout,
        format!("{ANSWER}\n"),
        "standard output, a pipe, has the answer as the model wrote it and nothing else"
    );
    prompt_log(&stderr, &state)
}

#[tokio::test]
async fn a_terminal_that_reads_the_events_of_a_prompt_run_gets_no_character_it_acts_on() -> Res<()>
{
    let (_tmp, state, work) = places()?;
    let server = answering().await?;
    let bytes = on_a_terminal(prompt(&server.url(), &state, &work, "hello")).await?;
    server.shutdown().await?;
    // The terminal's own line discipline turns each line feed into a carriage return and a line feed; that is not the run.
    let shown = String::from_utf8(bytes)?.replace("\r\n", "\n");
    prompt_log(&shown, &state)
}

#[tokio::test]
async fn the_events_of_a_script_run_write_out_the_server_s_model_name_a_retry_and_the_model_s_text()
-> Res<()> {
    let busy = "all slots are busy \u{9b}31m";
    let (tmp, state, work) = places()?;
    let server = FakeServer::builder(Profile::Slot)
        .models([MODEL])
        .replies([
            Reply::error(StatusCode::SERVICE_UNAVAILABLE, busy),
            Reply::Answer(Answer::text(ANSWER)),
        ])
        .start()
        .await?;
    let file = script_file(&tmp, "user one\n")?;
    let written = piped(&mut script(&server.url(), &state, &work, &file)).await?;
    server.shutdown().await?;
    assert_eq!(written.code, Some(0), "the run ended well: {written:?}");
    let stderr = String::from_utf8(written.stderr)?;
    assert!(
        plain(&stderr).is_empty(),
        "a script run's log is events and nothing else: {stderr:?}"
    );
    let events = events(&stderr)?;
    assert_eq!(
        text_of(&events, "text_delta", "text"),
        ANSWER,
        "the answer's text is whole when the lines are read back"
    );
    assert_eq!(
        one(&events, "run_started").map(|event| event["engine"]["served_model"].clone()),
        Some(json!(MODEL)),
        "the model the server serves, as it named it: {stderr:?}"
    );
    assert_eq!(
        one(&events, "turn_ended").map(|event| event["model"].clone()),
        Some(json!(MODEL)),
        "and the model it says answered: {stderr:?}"
    );
    assert!(
        events.iter().any(|event| {
            event["event"] == "waiting"
                && event["wait"]["kind"] == "retry"
                && event["wait"]["why"]
                    .as_str()
                    .is_some_and(|why| why.contains(busy))
        }),
        "why the request is sent again holds the server's message, as it sent it: {stderr:?}"
    );
    let (raw, first) = raw_on(&stderr);
    assert!(
        raw.is_empty(),
        "on standard error as itself: {raw:?} ({first}); {}",
        classes_on(&stderr)
    );
    Ok(())
}

#[tokio::test]
async fn the_call_events_of_a_prompt_run_write_out_the_call_it_answered_as_a_slip() -> Res<()> {
    let (id, tool, arguments) = (
        "c\u{9b}1",
        "sh\u{7f}ell\u{202e}",
        "{\"command\":\"ls \u{9d}\"}",
    );
    let (_tmp, state, work) = places()?;
    let server = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::Answer(Answer::text("").with_call(ToolCallReply::new(id, tool, arguments))),
            Reply::text("fine"),
        ])
        .start()
        .await?;
    let written = piped(&mut prompt(&server.url(), &state, &work, "hello")).await?;
    server.shutdown().await?;
    assert_eq!(written.code, Some(0), "the run ended well: {written:?}");
    let stderr = String::from_utf8(written.stderr)?;
    assert_eq!(
        plain(&stderr).len(),
        2,
        "two turns, so two outcome lines, and every other line an event: {stderr:?}"
    );
    let events = events(&stderr)?;
    assert_eq!(
        one(&events, "call_start").map(|event| (event["id"].clone(), event["name"].clone())),
        Some((json!(id), json!(tool))),
        "the call's id and the tool's name, as the model wrote them: {stderr:?}"
    );
    assert_eq!(
        text_of(&events, "call_args", "piece"),
        arguments,
        "the argument string, piece by piece: {stderr:?}"
    );
    assert_eq!(
        one(&events, "slip").map(|event| event["call"].clone()),
        Some(json!(id)),
        "the call that could not be used: {stderr:?}"
    );
    assert_eq!(
        one(&events, "call_finished").map(|event| (event["call"].clone(), event["tool"].clone())),
        Some((json!(id), json!(tool))),
        "and its end: {stderr:?}"
    );
    let (raw, first) = raw_on(&stderr);
    assert!(
        raw.is_empty(),
        "on standard error as itself: {raw:?} ({first}); {}",
        classes_on(&stderr)
    );
    Ok(())
}

#[tokio::test]
async fn the_end_of_a_turn_and_a_run_s_refusal_write_out_what_the_server_sent_in_them() -> Res<()> {
    let kind = "s\u{9b}erver_\u{7f}error\u{202e}";
    let message = "the \u{9d}31mslot\u{2067} crashed";
    let (tmp, state, work) = places()?;
    let server = FakeServer::builder(Profile::Slot)
        .replies([Reply::stream_error(
            Answer::text(ANSWER),
            ErrorObject::new(kind, message),
        )])
        .start()
        .await?;
    let file = script_file(&tmp, "user one\n")?;
    let written = piped(&mut script(&server.url(), &state, &work, &file)).await?;
    server.shutdown().await?;
    assert_eq!(
        written.code,
        Some(75),
        "a run that fails on an error in the stream: {written:?}"
    );
    let stderr = String::from_utf8(written.stderr)?;
    let plain = plain(&stderr);
    assert!(
        plain.len() == 1 && plain[0].starts_with("tongs: "),
        "the refusal is the last line, plain text, and every line before it an event: {stderr:?}"
    );
    let events = events(&stderr)?;
    assert_eq!(
        one(&events, "turn_ended").map(|event| event["end"].clone()),
        Some(json!(format!("error:{kind}"))),
        "how the turn ended is the type the server sent: {stderr:?}"
    );
    assert_eq!(
        one(&events, "run_failed").map(|event| event["refusal"]
            .as_str()
            .is_some_and(|refusal| refusal.contains(message))),
        Some(true),
        "the run's refusal holds the message the server sent: {stderr:?}"
    );
    assert_eq!(
        text_of(&events, "text_delta", "text"),
        ANSWER,
        "the text that arrived before the error is whole"
    );
    // The refusal's line is plain text, not an event line: this test holds the event lines.
    let logged = logged(&stderr).join("\n");
    let (raw, first) = raw_on(&logged);
    assert!(
        raw.is_empty(),
        "on standard error as itself: {raw:?} ({first}); {}",
        classes_on(&logged)
    );
    Ok(())
}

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

/// Runs `command` with standard error on a pseudo-terminal the test reads the end of (standard output is nowhere), and
/// returns what the terminal got. The terminal's own line discipline turns each line feed into a carriage return and a
/// line feed; the caller undoes that.
async fn on_a_terminal(mut command: Command) -> Res<Vec<u8>> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    fcntl_setfd(&master, FdFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    fcntl_setfl(&master, OFlags::NONBLOCK)?;
    let name = PathBuf::from(ptsname(&master, Vec::new())?.to_str()?);
    let slave = OpenOptions::new().read(true).write(true).open(&name)?;
    // As `tests/escapes.rs` keeps its slave: [m: macOS 27.2.1, 2026-12-12] a terminal there drops what has not been read
    // when its last slave is closed, and holds 1024 bytes while nobody reads, so a run that writes more waits on the
    // reader. The master is read while the run lives, and what the terminal holds is read before the copy is let go.
    let kept = slave.try_clone()?;
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::from(OwnedFd::from(slave)))
        .spawn()?;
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
