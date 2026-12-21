use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use crate::support::{IO_LIMIT, Live, Res, chat, field, request, streaming, text, user};

fn script_file(name: &str, script: &Value) -> Res<PathBuf> {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("tongs-fake-{name}.json"));
    std::fs::write(&file, script.to_string())?;
    Ok(file)
}

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tongs-fake"));
    command.kill_on_drop(true);
    command
}

async fn ended_alone(arguments: &[&str]) -> Res<Output> {
    Ok(timeout(
        IO_LIMIT,
        command().args(arguments).stdin(Stdio::null()).output(),
    )
    .await??)
}

struct Running {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    line: String,
    addr: SocketAddr,
}

impl Running {
    async fn start(name: &str, script: &Value, flags: &[&str]) -> Res<Self> {
        let mut child = command()
            .arg("--script")
            .arg(script_file(name, script)?)
            .args(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take();
        let mut stdout = BufReader::new(child.stdout.take().ok_or("the command has no stdout")?);
        let mut line = String::new();
        timeout(IO_LIMIT, stdout.read_line(&mut line)).await??;
        let addr = line
            .strip_prefix("http://")
            .and_then(|rest| rest.strip_suffix('\n'))
            .ok_or_else(|| format!("the first line is not an address: {line:?}"))?
            .parse()?;
        Ok(Self {
            child,
            stdin,
            stdout,
            line,
            addr,
        })
    }

    fn signal(&self, name: &str) -> Res<()> {
        let pid = self.child.id().ok_or("the command has already ended")?;
        let sent = std::process::Command::new("kill")
            .args([format!("-{name}"), pid.to_string()])
            .status()?;
        if sent.success() {
            Ok(())
        } else {
            Err(format!("kill -{name} {pid} ended as {sent}").into())
        }
    }

    async fn ended(mut self) -> Res<(ExitStatus, String)> {
        let status = timeout(IO_LIMIT, self.child.wait()).await??;
        let mut rest = String::new();
        timeout(IO_LIMIT, self.stdout.read_to_string(&mut rest)).await??;
        Ok((status, rest))
    }
}

async fn said(addr: SocketAddr) -> Res<(u16, Value)> {
    let answer = chat(addr, &request(&[user("hi")])).await?;
    Ok((answer.status, answer.json()?))
}

#[tokio::test]
async fn the_command_prints_one_address_line_and_answers_its_script_file_in_order_then_is_exhausted()
-> Res<()> {
    let script = json!({"replies": [
        {"text": "first"},
        {"tool_calls": [{"name": "shell", "arguments": {"command": "ls"}}]},
    ]});
    let running = Running::start("in-order", &script, &[]).await?;
    assert_eq!(
        running.line,
        format!("http://127.0.0.1:{}\n", running.addr.port()),
        "the line is the loopback address and nothing else"
    );

    let (status, first) = said(running.addr).await?;
    assert_eq!(
        (status, text(&first, "/choices/0/message/content")?),
        (200, "first"),
        "the first request gets the first reply"
    );
    let (status, second) = said(running.addr).await?;
    let call = field(&second, "/choices/0/message/tool_calls/0")?;
    assert_eq!(
        (status, call),
        (
            200,
            &json!({"id": "call_2_1", "type": "function", "function": {"name": "shell", "arguments": "{\"command\":\"ls\"}"}})
        ),
        "the second request gets the call, its arguments as a JSON string"
    );
    let (status, third) = said(running.addr).await?;
    assert_eq!(
        (status, text(&third, "/error/code")?),
        (500, "script_exhausted"),
        "without --loop a request past the script is the named 500 the library gives"
    );

    running.signal("TERM")?;
    let (status, rest) = running.ended().await?;
    assert_eq!(
        (status.code(), rest.as_str()),
        (Some(0), ""),
        "SIGTERM ends the command with status 0, and it printed nothing after its address"
    );
    Ok(())
}

#[tokio::test]
async fn with_loop_the_command_answers_its_script_again_from_the_first_reply() -> Res<()> {
    let script = json!({"replies": [{"text": "one"}, {"text": "two"}]});
    let running = Running::start("loop", &script, &["--loop"]).await?;
    let mut seen = Vec::new();
    for _ in 0..5 {
        let (status, answer) = said(running.addr).await?;
        seen.push((
            status,
            text(&answer, "/choices/0/message/content")?.to_owned(),
        ));
    }
    let expected: Vec<(u16, String)> = ["one", "two", "one", "two", "one"]
        .into_iter()
        .map(|content| (200, content.to_owned()))
        .collect();
    assert_eq!(seen, expected, "five requests on a looped script of two");

    running.signal("INT")?;
    let (status, _) = running.ended().await?;
    assert_eq!(
        status.code(),
        Some(0),
        "SIGINT ends the command as SIGTERM does"
    );
    Ok(())
}

#[tokio::test]
async fn the_command_waits_as_its_script_file_says_before_and_within_a_reply() -> Res<()> {
    let script = json!({"replies": [
        {"text": "0123456701234567", "after_ms": 200, "chunk_ms": 150},
        {"error": {"status": 429, "message": "slow down", "retry_after_s": 7}, "after_ms": 200},
    ]});
    let running = Running::start("paced", &script, &["--profile", "plain"]).await?;

    let asked = Instant::now();
    let stream = chat(running.addr, &streaming(&[user("hi")], false)).await?;
    assert!(stream.complete, "the paced stream ends: {}", stream.body);
    assert!(
        asked.elapsed() >= Duration::from_millis(350),
        "two deltas after 200 ms and 150 ms apart end no sooner than 350 ms, got {:?}",
        asked.elapsed()
    );

    let asked = Instant::now();
    let refused = chat(running.addr, &request(&[user("hi")])).await?;
    assert_eq!(
        (refused.status, refused.header("retry-after")),
        (429, Some("7")),
        "the scripted error with its Retry-After: {}",
        refused.body
    );
    assert!(
        asked.elapsed() >= Duration::from_millis(200),
        "the error waits its after_ms too, got {:?}",
        asked.elapsed()
    );
    Ok(())
}

#[tokio::test]
async fn sigterm_ends_the_command_while_a_stalled_reply_and_an_open_stdin_are_held() -> Res<()> {
    let script = json!({"replies": [{"text": "It stops he", "end": "stall"}]});
    let running = Running::start("stalled", &script, &["--until-stdin-eof"]).await?;
    let mut held = Live::open(running.addr, &streaming(&[user("hi")], false)).await?;
    held.events(2).await?;
    assert!(
        held.silent_for(Duration::from_millis(100)).await?,
        "the stalled reply holds its connection open and silent"
    );

    running.signal("TERM")?;
    let (status, _) = running.ended().await?;
    assert_eq!(
        status.code(),
        Some(0),
        "neither the held connection nor the stdin that never ended keeps the command alive"
    );
    Ok(())
}

#[tokio::test]
async fn the_end_of_stdin_ends_the_command_only_when_it_was_told_to_watch_it() -> Res<()> {
    let script = json!({"replies": [{"text": "still here"}]});
    let mut deaf = Running::start("stdin-unwatched", &script, &[]).await?;
    drop(deaf.stdin.take());
    let (status, answer) = said(deaf.addr).await?;
    assert_eq!(
        (status, text(&answer, "/choices/0/message/content")?),
        (200, "still here"),
        "without --until-stdin-eof a closed stdin changes nothing"
    );

    let mut watching = Running::start("stdin-watched", &script, &["--until-stdin-eof"]).await?;
    let (status, _) = said(watching.addr).await?;
    assert_eq!(status, 200, "it serves while its stdin is open");
    drop(watching.stdin.take());
    let (status, _) = watching.ended().await?;
    assert_eq!(
        status.code(),
        Some(0),
        "with the flag, the end of stdin ends the command with status 0"
    );
    Ok(())
}

#[tokio::test]
async fn the_command_listens_on_the_port_it_is_given_and_says_so_when_it_is_taken() -> Res<()> {
    let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
    let script = json!({"replies": []});
    let port = free.to_string();
    let running = Running::start("port", &script, &["--port", &port]).await?;
    assert_eq!(
        running.line,
        format!("http://127.0.0.1:{free}\n"),
        "the address is the port asked for"
    );

    let file = script_file("port-taken", &script)?;
    let second = ended_alone(&["--script", &file.to_string_lossy(), "--port", &port]).await?;
    let said = String::from_utf8_lossy(&second.stderr);
    assert_eq!(
        (second.status.code(), second.stdout.as_slice()),
        (Some(69), &b""[..]),
        "a taken port is exit 69 and no address line: {said}"
    );
    assert!(
        said.starts_with(&format!(
            "tongs-fake: bind_failed: cannot bind 127.0.0.1:{free}:"
        )),
        "the refusal names the port: {said}"
    );
    Ok(())
}

#[tokio::test]
async fn a_command_that_cannot_serve_ends_with_a_named_line_and_its_own_exit_code() -> Res<()> {
    let typo = script_file("typo", &json!({"replies": [{"txt": "hi"}]}))?;
    let mixed = script_file(
        "mixed",
        &json!({"replies": [{"text": "a"}, {"text": "b", "error": {"status": 500, "message": "m"}}]}),
    )?;
    let absent = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("tongs-fake-no-such-file.json");
    let cases = [
        (vec![], 64, "tongs-fake: no_script: --script is required"),
        (
            vec!["--script", "s.json", "--speed", "9"],
            64,
            "tongs-fake: unknown_argument: `--speed`",
        ),
        (
            vec!["--script", typo.to_str().ok_or("a path that is not UTF-8")?],
            65,
            "unknown field `txt`",
        ),
        (
            vec![
                "--script",
                mixed.to_str().ok_or("a path that is not UTF-8")?,
            ],
            65,
            "reply 2 has an `error` and also",
        ),
        (
            vec![
                "--script",
                absent.to_str().ok_or("a path that is not UTF-8")?,
            ],
            66,
            "tongs-fake: no_script: cannot read",
        ),
    ];
    for (arguments, code, names) in cases {
        let ended = ended_alone(&arguments).await?;
        let said = String::from_utf8_lossy(&ended.stderr);
        assert_eq!(
            (ended.status.code(), ended.stdout.as_slice()),
            (Some(code), &b""[..]),
            "{arguments:?} ends as {code} with nothing on stdout: {said}"
        );
        assert!(
            said.contains(names) && said.ends_with('\n') && said.lines().count() == 1,
            "{arguments:?} says one line with `{names}`, got: {said}"
        );
    }

    let help = ended_alone(&["--help"]).await?;
    let shown = String::from_utf8_lossy(&help.stdout);
    assert_eq!(help.status.code(), Some(0), "--help is not a failure");
    assert!(
        shown.starts_with("tongs-fake: ") && shown.contains("usage: tongs-fake --script FILE"),
        "--help prints the usage on stdout: {shown}"
    );
    Ok(())
}
