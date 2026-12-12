#![cfg(test)]
#![cfg(unix)]
//! The inbox and the outbox through the real binary against the fake server (design §7.8, §7.9): a line another process
//! appends reaches the model at the next request, once, whatever happens to the session after; `tongs send` finds a
//! session's inbox in its journal; `tell` writes the launcher's line. What decides each test is what the fake recorded of
//! the requests and what the files hold, never a line the binary printed alone.
//!
//! A message "arrives while the run works" by the model's own shell call: the call runs `tongs send` between two requests,
//! so the order of the two events is fixed by the loop and no test sleeps.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tongs_fake::{FakeServer, Reply, ToolCallReply};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

/// The binary, as a shell command line names it.
const TONGS: &str = env!("CARGO_BIN_EXE_tongs");

/// A work folder, a state directory and a folder for the launcher's files, side by side in one temporary folder.
struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        fs::create_dir(tmp.path().join("launcher"))?;
        fs::write(tmp.path().join("work").join("a.txt"), "alpha\n")?;
        Ok(Self { tmp })
    }

    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }

    fn state(&self) -> String {
        self.tmp.path().join("state").display().to_string()
    }

    /// A file of the launcher's, named as the launcher names it: an absolute path, with its folder resolved as the system
    /// resolves it (the temporary folder may sit behind a link), so a path the test compares is the path tongs records.
    fn launcher(&self, name: &str) -> PathBuf {
        let folder = fs::canonicalize(self.tmp.path().join("launcher")).unwrap_or_default();
        folder.join(name)
    }

    /// `tongs run --endpoint URL --state-dir STATE FLAGS PROMPT` in the work folder.
    async fn run(&self, url: &str, flags: &[&str], prompt: &str) -> Res<Ran> {
        let state = self.state();
        let mut words = vec!["run", "--endpoint", url, "--state-dir", &state];
        words.extend_from_slice(flags);
        words.push(prompt);
        self.tongs(&words, None).await
    }

    /// `tongs WORDS` in the work folder, with `stdin` as its standard input.
    async fn tongs(&self, words: &[&str], stdin: Option<&[u8]>) -> Res<Ran> {
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let work = self.work();
        tongs_with(
            DEADLINE,
            &args,
            &[],
            Setup {
                dir: Some(&work),
                stdin,
            },
        )
        .await
    }

    /// The journal lines of the one session in the state directory, as objects.
    fn journal(&self) -> Res<Vec<Value>> {
        let dir = self.tmp.path().join("state").join("sessions");
        let session = fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.is_dir())
            .ok_or("no session directory")?;
        Ok(fs::read_to_string(session.join("journal.jsonl"))?
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect())
    }
}

/// A fake server answering with `replies`, in order.
async fn fake(replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::start(replies).await?)
}

/// The chat requests the fake received, in order.
fn chats(server: &FakeServer) -> Vec<tongs_fake::RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect()
}

/// The `shell` call of `command`, as the fake model sends it.
fn shell(id: &str, command: &str) -> Reply {
    Reply::tool_call(ToolCallReply::new(
        id,
        "shell",
        json!({ "command": command }).to_string(),
    ))
}

/// The `tell` call of `text`.
fn tell(id: &str, text: &str) -> Reply {
    Reply::tool_call(ToolCallReply::new(
        id,
        "tell",
        json!({ "text": text }).to_string(),
    ))
}

/// The lines of `path` as objects, or the first that is not one.
fn objects(path: &Path) -> Res<Vec<Value>> {
    fs::read_to_string(path)?
        .lines()
        .map(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| format!("not a JSON object: {line:?}").into())
        })
        .collect()
}

/// How many times `needle` is in `body`.
fn times(body: &str, needle: &str) -> usize {
    body.matches(needle).count()
}

/// The session id of a `--json` run's first line.
fn session_of(ran: &Ran) -> Res<String> {
    let first = ran.lines().first().copied().ok_or("no stdout")?;
    let line: Value = serde_json::from_str(first)?;
    Ok(line["session"].as_str().ok_or("no session")?.to_owned())
}

/// The `event` of every stdout line of a `--json` run.
fn events(ran: &Ran) -> Vec<Value> {
    ran.lines()
        .into_iter()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

// ---- receiving ---------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_line_appended_while_a_tool_runs_reaches_the_next_request_once() -> Res<()> {
    let rig = Rig::new()?;
    let inbox = rig.launcher("inbox.jsonl");
    let send = format!(
        "{TONGS} send --inbox {} --from lead 'stop after the tests'",
        inbox.display()
    );
    let server = fake(vec![shell("c1", &send), Reply::text("Stopping.")]).await?;
    let ran = rig
        .run(
            &server.url(),
            &[
                "--mode",
                "all",
                "--sandbox",
                "off",
                "--inbox",
                &inbox.display().to_string(),
            ],
            "run the tests",
        )
        .await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let requests = chats(&server);
    assert_eq!(requests.len(), 2, "one request a turn");
    // The text is in the second request twice, once in the shell call that wrote it and once as the message; the words the
    // message note adds are in it once.
    let words = "a message for this run from lead";
    assert_eq!(
        times(&requests[0].body, words),
        0,
        "the first request was built before the line existed"
    );
    assert_eq!(
        times(&requests[1].body, words),
        1,
        "the second carries the message once, with its sender"
    );
    assert_eq!(
        times(&requests[1].body, "stop after the tests"),
        2,
        "the call that wrote the line and the message that came of it"
    );
    assert!(
        ran.stderr
            .contains("message from lead: stop after the tests"),
        "the run's stderr shows the mail beside its tool rows: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_session_goes_on_from_where_its_journal_says_by_continue_and_by_send_to() -> Res<()> {
    let rig = Rig::new()?;
    let inbox = rig.launcher("inbox.jsonl");
    let file = inbox.display().to_string();
    let server = fake(vec![
        Reply::text("First."),
        Reply::text("Second."),
        Reply::text("Third."),
    ])
    .await?;
    let first = rig
        .run(&server.url(), &["--json", "--inbox", &file], "one")
        .await?;
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    let id = session_of(&first)?;

    // The id is all a program that started the run needs: the journal names the file.
    let sent = rig
        .tongs(
            &[
                "send",
                "--to",
                &id,
                "--state-dir",
                &rig.state(),
                "--from",
                "lead",
                "later",
            ],
            None,
        )
        .await?;
    assert_eq!(sent.code, Some(0), "{}", sent.stderr);
    assert!(
        sent.stdout.starts_with("sent: ") && sent.stdout.contains(&file),
        "the line says where it went: {}",
        sent.stdout
    );
    assert_eq!(objects(&inbox)?.len(), 1, "one whole line in the file");

    let second = rig
        .run(&server.url(), &["-c", "--inbox", &file], "two")
        .await?;
    assert_eq!(second.code, Some(0), "{}", second.stderr);
    let third = rig
        .run(&server.url(), &["-c", "--inbox", &file], "three")
        .await?;
    assert_eq!(third.code, Some(0), "{}", third.stderr);
    let requests = chats(&server);
    assert_eq!(requests.len(), 3);
    assert_eq!(
        times(&requests[1].body, "from lead"),
        1,
        "the continued run read the line that arrived after the first run"
    );
    assert_eq!(
        times(&requests[2].body, "from lead"),
        1,
        "and the next continued run reads it in the history once, never as a new message again"
    );
    Ok(())
}

#[tokio::test]
async fn a_line_that_is_not_a_message_is_refused_by_name_and_the_next_one_arrives() -> Res<()> {
    let rig = Rig::new()?;
    let inbox = rig.launcher("inbox.jsonl");
    fs::write(
        &inbox,
        "this is not json\n{\"from\":\"lead\",\"text\":\"the real one\"}\n",
    )?;
    let server = fake(vec![Reply::text("Ok.")]).await?;
    let ran = rig
        .run(
            &server.url(),
            &["--json", "--inbox", &inbox.display().to_string()],
            "go",
        )
        .await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let events = events(&ran);
    let refused: Vec<&Value> = events
        .iter()
        .filter(|event| event["event"] == "inbox_refused")
        .collect();
    assert_eq!(refused.len(), 1, "one refusal");
    assert_eq!(refused[0]["name"], "inbox_line_not_a_message");
    let received: Vec<&Value> = events
        .iter()
        .filter(|event| event["event"] == "received")
        .collect();
    assert_eq!(received.len(), 1, "the good line after it is delivered");
    assert_eq!(received[0]["text"], "the real one");
    assert!(
        !events.iter().any(|event| event["event"] == "noted"
            && event["text"]
                .as_str()
                .is_some_and(|text| text.contains("the real one"))),
        "a message is a `received` event, not also a `noted` one"
    );
    let journal = rig.journal()?;
    assert!(
        journal
            .iter()
            .any(|line| line["kind"] == "inbox" && line["event"].get("refused").is_some()),
        "the journal holds the refusal"
    );
    Ok(())
}

#[tokio::test]
async fn the_same_file_under_two_spellings_is_one_attachment() -> Res<()> {
    let rig = Rig::new()?;
    let inbox = rig.launcher("inbox.jsonl");
    let server = fake(vec![Reply::text("One."), Reply::text("Two.")]).await?;
    // The first run names it by an absolute path, the second by a path through the launcher's folder and a dot.
    let first = rig
        .run(
            &server.url(),
            &["--inbox", &inbox.display().to_string()],
            "one",
        )
        .await?;
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    let spelled = format!(
        "{}/./inbox.jsonl",
        inbox.parent().unwrap_or(Path::new("/")).display()
    );
    let second = rig
        .run(&server.url(), &["-c", "--inbox", &spelled], "two")
        .await?;
    assert_eq!(second.code, Some(0), "{}", second.stderr);
    let attached = rig
        .journal()?
        .iter()
        .filter(|line| line["kind"] == "inbox" && line["event"].get("attached").is_some())
        .count();
    assert_eq!(attached, 1, "one `attached` record, not one a spelling");
    Ok(())
}

// ---- sending ------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn tongs_send_names_what_it_refuses() -> Res<()> {
    let rig = Rig::new()?;
    let inbox = rig.launcher("inbox.jsonl");
    let file = inbox.display().to_string();
    let state = rig.state();
    for (words, code, name) in [
        (vec!["send", "hello"], 64, "no_destination"),
        (vec!["send", "--inbox", &file], 64, "nothing_to_send"),
        (
            vec!["send", "--inbox", &file, "a", "b"],
            64,
            "several_messages",
        ),
        (
            vec!["send", "--inbox", &file, "--from", "", "hello"],
            64,
            "inbox_sender_refused",
        ),
        (
            vec!["send", "--inbox", &file, "   "],
            64,
            "inbox_text_empty",
        ),
        (
            vec![
                "send",
                "--to",
                "0123456789abcdef0123456789abcdef",
                "--state-dir",
                &state,
                "hello",
            ],
            64,
            "session_not_found",
        ),
        (
            vec![
                "send",
                "--inbox",
                "/nonexistent-folder/inbox.jsonl",
                "hello",
            ],
            64,
            "inbox_path_unusable",
        ),
    ] {
        let ran = rig.tongs(&words, None).await?;
        assert_eq!(ran.code, Some(code), "{words:?}: {}", ran.stderr);
        assert!(
            ran.stderr.starts_with(&format!("tongs: {name}:")),
            "{words:?} is refused as {name}: {}",
            ran.stderr
        );
        assert!(
            ran.stdout.is_empty() && !inbox.exists(),
            "nothing was written by a refused send"
        );
    }
    let long = "x".repeat(20_000);
    let ran = rig.tongs(&["send", "--inbox", &file, &long], None).await?;
    assert_eq!(ran.code, Some(64), "{}", ran.stderr);
    assert!(
        ran.stderr.starts_with("tongs: inbox_line_too_long:") && !inbox.exists(),
        "a message over the line bound is refused before the file is touched: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn tongs_send_reads_a_message_from_standard_input_without_its_last_line_break() -> Res<()> {
    let rig = Rig::new()?;
    let inbox = rig.launcher("inbox.jsonl");
    let ran = rig
        .tongs(
            &[
                "send",
                "--inbox",
                &inbox.display().to_string(),
                "--from",
                "ci",
                "-",
            ],
            Some(b"build 42 is green\n"),
        )
        .await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(
        objects(&inbox)?,
        [json!({"from": "ci", "text": "build 42 is green"})],
        "one line, the text as piped less its final line break"
    );
    Ok(())
}

#[tokio::test]
async fn a_session_with_no_inbox_is_refused_by_send_to() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("Hi.")]).await?;
    let ran = rig.run(&server.url(), &["--json"], "hello").await?;
    let id = session_of(&ran)?;
    let sent = rig
        .tongs(
            &["send", "--to", &id, "--state-dir", &rig.state(), "hi"],
            None,
        )
        .await?;
    assert_eq!(sent.code, Some(64), "{}", sent.stderr);
    assert!(
        sent.stderr.starts_with("tongs: session_has_no_inbox:"),
        "{}",
        sent.stderr
    );
    Ok(())
}

/// How many senders, and how many lines each, in the test below.
const SENDERS: usize = 4;
const EACH: usize = 12;

#[tokio::test]
async fn senders_that_append_at_once_lose_no_line_and_mix_none() -> Res<()> {
    let rig = Rig::new()?;
    let inbox = rig.launcher("inbox.jsonl");
    let file = inbox.display().to_string();
    // Long lines of different sizes, so a write that split or interleaved would show: each text says its sender and number
    // and is padded to a size that differs from sender to sender.
    let mut children = Vec::new();
    for sender in 0..SENDERS {
        let (file, work) = (file.clone(), rig.work());
        children.push(tokio::spawn(async move {
            for n in 0..EACH {
                let pad = "p".repeat(200 + sender * 1_500 + n * 17);
                let text = format!("{sender}:{n}:{pad}");
                let words = [
                    "send".to_owned(),
                    "--inbox".to_owned(),
                    file.clone(),
                    "--from".to_owned(),
                    format!("s{sender}"),
                    text,
                ];
                let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
                let ran = tongs_with(
                    DEADLINE,
                    &args,
                    &[],
                    Setup {
                        dir: Some(&work),
                        stdin: None,
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
                if ran.code != Some(0) {
                    return Err(ran.stderr);
                }
            }
            Ok::<(), String>(())
        }));
    }
    for child in children {
        child.await??;
    }
    let lines = objects(&inbox)?;
    assert_eq!(lines.len(), SENDERS * EACH, "no line lost");
    let mut seen: Vec<(usize, usize)> = lines
        .iter()
        .map(|line| {
            let text = line["text"].as_str().unwrap_or_default();
            let mut parts = text.splitn(3, ':');
            let sender: usize = parts
                .next()
                .and_then(|p| p.parse().ok())
                .unwrap_or(usize::MAX);
            let n: usize = parts
                .next()
                .and_then(|p| p.parse().ok())
                .unwrap_or(usize::MAX);
            let pad = parts.next().unwrap_or_default();
            assert_eq!(
                pad.len(),
                200 + sender * 1_500 + n * 17,
                "line {sender}:{n} holds exactly its own padding, none of a neighbour's"
            );
            assert_eq!(line["from"], format!("s{sender}"), "and its own sender");
            (sender, n)
        })
        .collect();
    seen.sort_unstable();
    let want: Vec<(usize, usize)> = (0..SENDERS)
        .flat_map(|sender| (0..EACH).map(move |n| (sender, n)))
        .collect();
    assert_eq!(seen, want, "every message exactly once");
    // The lines of one sender are in the order it sent them: its next send began after the last one ended.
    for sender in 0..SENDERS {
        let order: Vec<usize> = lines
            .iter()
            .filter_map(|line| {
                let text = line["text"].as_str()?;
                let mut parts = text.splitn(3, ':');
                (parts.next()?.parse::<usize>().ok()? == sender)
                    .then(|| parts.next()?.parse().ok())?
            })
            .collect();
        assert_eq!(
            order,
            (0..EACH).collect::<Vec<_>>(),
            "sender {sender}'s own order"
        );
    }
    Ok(())
}

// ---- telling ------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn tell_appends_one_line_to_the_outbox_and_the_event_stream_says_so() -> Res<()> {
    let rig = Rig::new()?;
    let outbox = rig.launcher("outbox.jsonl");
    let server = fake(vec![
        tell("c1", "the tests are red; I am fixing them"),
        Reply::text("Fixed."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--json", "--outbox", &outbox.display().to_string()],
            "fix the tests",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "no approval asked, nothing refused: {}",
        ran.stderr
    );
    let lines = objects(&outbox)?;
    assert_eq!(lines.len(), 1, "one line");
    assert_eq!(lines[0]["turn"], 1);
    assert_eq!(lines[0]["text"], "the tests are red; I am fixing them");
    assert_eq!(
        lines[0]["session"],
        session_of(&ran)?,
        "the session that told"
    );
    let at = lines[0]["at"].as_str().unwrap_or_default();
    assert!(
        at.len() == 20 && at.ends_with('Z') && at.as_bytes().get(10) == Some(&b'T'),
        "a UTC stamp to the second, ISO 8601: {at}"
    );
    let events = events(&ran);
    let posted: Vec<&Value> = events
        .iter()
        .filter(|event| event["event"] == "posted")
        .collect();
    assert_eq!(posted.len(), 1, "one `posted` event");
    assert_eq!(posted[0]["text"], "the tests are red; I am fixing them");
    assert_eq!(posted[0]["turn"], 1);
    let requests = chats(&server);
    assert!(
        requests[1].body.contains("written to the outbox"),
        "the model read the short confirmation: {}",
        requests[1].body
    );
    assert_eq!(
        ran.stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|event| event["event"] == "result")
            .count(),
        1,
        "the run's own result is still the last line of stdout"
    );
    Ok(())
}

/// One run of the scenario the `--json-deltas` test reads: the model tells the launcher, sends the run a message with a
/// shell call, and answers in a text long enough to stream in pieces. The lines of its `--json` stream.
async fn told_and_messaged_run(deltas: &str) -> Res<Vec<Value>> {
    let rig = Rig::new()?;
    let inbox = rig.launcher("inbox.jsonl");
    let outbox = rig.launcher("outbox.jsonl");
    let send = format!(
        "{TONGS} send --inbox {} --from lead 'stop after the tests'",
        inbox.display()
    );
    let server = fake(vec![
        tell("c1", "starting"),
        shell("c2", &send),
        Reply::text("The answer is long enough to be streamed in pieces."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &[
                "--json",
                "--json-deltas",
                deltas,
                "--mode",
                "all",
                "--sandbox",
                "off",
                "--inbox",
                &inbox.display().to_string(),
                "--outbox",
                &outbox.display().to_string(),
            ],
            "go",
        )
        .await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    Ok(events(&ran))
}

#[tokio::test]
async fn the_mail_events_are_lines_of_their_own_with_json_deltas_on_or_off() -> Res<()> {
    let on = told_and_messaged_run("on").await?;
    let off = told_and_messaged_run("off").await?;
    let kinds = |lines: &[Value]| -> Vec<String> {
        lines
            .iter()
            .map(|line| line["event"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    // The pieces of a call's arguments are left out as well: how many there are follows the length of the shell command,
    // which holds this run's temporary folder's path, so the count differs from one run to the next.
    let without_pieces = |lines: &[Value]| -> Vec<String> {
        kinds(lines)
            .into_iter()
            .filter(|kind| !matches!(kind.as_str(), "text_delta" | "thought_delta" | "call_args"))
            .collect()
    };
    for (which, lines) in [("on", &on), ("off", &off)] {
        let of = |kind: &str| -> Vec<&Value> {
            lines.iter().filter(|line| line["event"] == kind).collect()
        };
        let (received, posted) = (of("received"), of("posted"));
        assert_eq!(received.len(), 1, "{which}: one `received` event");
        assert_eq!(received[0]["from"], "lead", "{which}");
        assert_eq!(received[0]["text"], "stop after the tests", "{which}");
        assert_eq!(posted.len(), 1, "{which}: one `posted` event");
        assert_eq!(posted[0]["text"], "starting", "{which}");
    }
    assert_eq!(
        without_pieces(&on),
        without_pieces(&off),
        "the whole-message mode drops pieces of text and no other line, the mail events included"
    );
    let pieces = |lines: &[Value]| -> Vec<String> {
        lines
            .iter()
            .filter(|line| line["event"] == "text_delta")
            .filter_map(|line| line["text"].as_str().map(str::to_owned))
            .collect()
    };
    assert_eq!(
        pieces(&off),
        ["The answer is long enough to be streamed in pieces."],
        "one line for the whole answer"
    );
    assert_eq!(
        pieces(&on).concat(),
        pieces(&off).concat(),
        "the same text either way"
    );
    let at = |kind: &str| kinds(&off).iter().position(|found| found == kind);
    assert!(
        at("received") < at("text_delta"),
        "the message came before the answer that follows it: {:?}",
        kinds(&off)
    );
    Ok(())
}

#[tokio::test]
async fn tell_is_bounded_in_size_and_in_count_by_name_and_the_run_goes_on() -> Res<()> {
    let rig = Rig::new()?;
    let outbox = rig.launcher("outbox.jsonl");
    // One call over the size bound, then one more than a run may write, then the answer.
    let mut replies = vec![tell("big", &"w".repeat(4 * 1024 + 1))];
    replies.extend((0..33).map(|n| tell(&format!("t{n}"), &format!("line {n}"))));
    replies.push(Reply::text("Done."));
    let server = fake(replies).await?;
    let ran = rig
        .run(
            &server.url(),
            &["--outbox", &outbox.display().to_string()],
            "talk a lot",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "a refused call is not a failed run: {}",
        ran.stderr
    );
    let lines = objects(&outbox)?;
    assert_eq!(lines.len(), 32, "a run writes at most 32 lines");
    assert_eq!(
        lines[0]["text"], "line 0",
        "the refused one is not among them"
    );
    assert_eq!(lines[31]["text"], "line 31");
    let requests = chats(&server);
    let last = &requests[requests.len() - 1].body;
    assert_eq!(
        times(last, "outbox_text_too_long"),
        1,
        "the size bound, by name"
    );
    assert_eq!(
        times(last, "outbox_full"),
        1,
        "the count bound, by name, once"
    );
    Ok(())
}

#[tokio::test]
async fn the_tell_tool_and_its_sentence_are_there_only_with_an_outbox() -> Res<()> {
    let rig = Rig::new()?;
    let outbox = rig.launcher("outbox.jsonl");
    let server = fake(vec![Reply::text("Plain."), Reply::text("Telling.")]).await?;
    let plain = rig.run(&server.url(), &[], "one").await?;
    assert_eq!(plain.code, Some(0), "{}", plain.stderr);
    let with = rig
        .run(
            &server.url(),
            &["--outbox", &outbox.display().to_string()],
            "two",
        )
        .await?;
    assert_eq!(with.code, Some(0), "{}", with.stderr);
    let requests = chats(&server);
    let names = |body: &str| -> Res<Vec<String>> {
        let body: Value = serde_json::from_str(body)?;
        Ok(body["tools"]
            .as_array()
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    };
    assert!(
        !names(&requests[0].body)?.contains(&"tell".to_owned()),
        "no outbox, no tool"
    );
    assert!(
        !requests[0].body.contains("whoever started this run"),
        "and no sentence about it"
    );
    let listed = names(&requests[1].body)?;
    assert!(listed.contains(&"tell".to_owned()), "{listed:?}");
    assert!(
        requests[1].body.contains("whoever started this run"),
        "the system text says what the tool is for"
    );
    Ok(())
}

#[tokio::test]
async fn an_outbox_on_a_session_made_without_one_is_refused_by_name() -> Res<()> {
    let rig = Rig::new()?;
    let outbox = rig.launcher("outbox.jsonl");
    let server = fake(vec![Reply::text("Plain.")]).await?;
    let first = rig.run(&server.url(), &[], "one").await?;
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    let again = rig
        .run(
            &server.url(),
            &["-c", "--outbox", &outbox.display().to_string()],
            "two",
        )
        .await?;
    assert_eq!(again.code, Some(64), "{}", again.stderr);
    assert!(
        again.stderr.contains("outbox_not_in_session:"),
        "a flag that would do nothing is refused: {}",
        again.stderr
    );
    assert_eq!(chats(&server).len(), 1, "and nothing was sent");
    Ok(())
}

#[tokio::test]
async fn the_inbox_and_the_outbox_may_not_be_one_file_nor_the_outbox_go_without_tools() -> Res<()> {
    let rig = Rig::new()?;
    let file = rig.launcher("both.jsonl").display().to_string();
    let url = "http://127.0.0.1:9";
    let same = rig
        .run(url, &["--inbox", &file, "--outbox", &file], "go")
        .await?;
    assert_eq!(same.code, Some(64), "{}", same.stderr);
    assert!(same.stderr.contains("inbox_is_outbox:"), "{}", same.stderr);
    let none = rig
        .run(url, &["--no-tools", "--outbox", &file], "go")
        .await?;
    assert_eq!(none.code, Some(64), "{}", none.stderr);
    assert!(
        none.stderr.contains("conflicting_flags:"),
        "{}",
        none.stderr
    );
    let folder = rig
        .run(
            url,
            &["--inbox", &rig.tmp.path().display().to_string()],
            "go",
        )
        .await?;
    assert_eq!(folder.code, Some(64), "{}", folder.stderr);
    assert!(
        folder.stderr.contains("inbox_path_unusable:"),
        "a folder is no file: {}",
        folder.stderr
    );
    Ok(())
}
