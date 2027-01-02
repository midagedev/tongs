#![cfg(test)]
#![cfg(unix)]

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::timeout;
use tongs_core::tools::Probe;
use tongs_fake::{
    Answer, FakeServer, Finish, ImageInput, ModelsRoute, Profile, Reply, ToolCallReply,
};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

#[path = "common/notes.rs"]
#[expect(
    dead_code,
    reason = "the tests of several binaries share this module and each uses a part of it"
)]
mod notes;

#[path = "common/process.rs"]
#[expect(
    dead_code,
    reason = "the two test binaries that start the fake MCP server share this module and each uses a part of it"
)]
mod process;

use process::{GONE, gone, pid_in};

const OK: i32 = 0;
const INCOMPLETE: i32 = 79;
const REFUSED: i32 = 80;
const TIMED_OUT: i32 = 81;
const TERMINATED: i32 = 143;

struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        fs::write(tmp.path().join("work").join("a.txt"), "alpha\n")?;
        fs::write(tmp.path().join("work").join("b.txt"), "beta\n")?;
        fs::write(tmp.path().join("work").join("c.txt"), "gamma\n")?;
        Ok(Self { tmp })
    }

    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }

    fn state(&self) -> String {
        self.tmp.path().join("state").display().to_string()
    }

    fn words<'a>(url: &'a str, state: &'a str, flags: &[&'a str], prompt: &'a str) -> Vec<&'a str> {
        let mut words = vec!["run", "--endpoint", url, "--state-dir", state];
        words.extend_from_slice(flags);
        words.push(prompt);
        words
    }

    async fn run(&self, url: &str, flags: &[&str], prompt: &str) -> Res<Ran> {
        self.run_with(url, flags, prompt, None).await
    }

    async fn run_with(
        &self,
        url: &str,
        flags: &[&str],
        prompt: &str,
        stdin: Option<&[u8]>,
    ) -> Res<Ran> {
        let state = self.state();
        let words = Self::words(url, &state, flags, prompt);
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

    async fn run_engine(&self, config: &Path, flags: &[&str], prompt: &str) -> Res<Ran> {
        let (state, config) = (self.state(), config.display().to_string());
        let mut words = vec!["run", "--state-dir", &state, "--config", &config];
        words.extend_from_slice(flags);
        words.push(prompt);
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let work = self.work();
        tongs_with(
            DEADLINE,
            &args,
            &[],
            Setup {
                dir: Some(&work),
                stdin: None,
            },
        )
        .await
    }

    fn spawn(&self, url: &str, flags: &[&str], prompt: &str) -> Res<tokio::process::Child> {
        let state = self.state();
        let words = Self::words(url, &state, flags, prompt);
        let mut command = Command::new(common::binary());
        command
            .args(&words)
            .env_remove("HOME")
            .env_remove("TONGS_ENDPOINT")
            .env_remove("TONGS_CONFIG")
            .env("TONGS_ASK_BUDGET", "off")
            .current_dir(self.work())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Ok(command.spawn()?)
    }
}

async fn fake(replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::start(replies).await?)
}

fn chats(server: &FakeServer) -> Vec<tongs_fake::RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect()
}

fn first_body(server: &FakeServer) -> Res<String> {
    Ok(chats(server).first().ok_or("no chat request")?.body.clone())
}

fn call(id: &str, tool: &str, arguments: &Value) -> Reply {
    Reply::tool_call(ToolCallReply::new(id, tool, arguments.to_string()))
}

fn tool_result(server: &FakeServer, n: usize) -> Res<String> {
    let body: Value = serde_json::from_str(&chats(server).get(n).ok_or("no such request")?.body)?;
    let messages = body["messages"].as_array().ok_or("no messages")?;
    let last = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .ok_or("no tool message")?;
    Ok(last["content"].as_str().ok_or("no content")?.to_owned())
}

fn objects(text: &str) -> Result<Vec<Value>, String> {
    text.lines()
        .map(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| format!("not a JSON object: {line:?}"))
        })
        .collect()
}

fn kinds(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["event"].as_str().unwrap_or_default())
        .collect()
}

fn position(lines: &[Value], kind: &str, from: usize) -> Res<usize> {
    lines
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, line)| line["event"] == kind)
        .map(|(at, _)| at)
        .ok_or_else(|| format!("no `{kind}` after line {from}: {:?}", kinds(lines)).into())
}

fn sleeper() -> Value {
    json!({"command": "/bin/sleep 300 & echo $! > child.pid; echo $$ > sh.pid; wait"})
}

async fn run_with_vars(
    rig: &Rig,
    url: &str,
    flags: &[&str],
    prompt: &str,
    vars: &[(&str, &str)],
) -> Res<Ran> {
    let state = rig.state();
    let words = Rig::words(url, &state, flags, prompt);
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    let work = rig.work();
    tongs_with(
        DEADLINE,
        &args,
        vars,
        Setup {
            dir: Some(&work),
            stdin: None,
        },
    )
    .await
}

#[tokio::test]
async fn a_variable_named_by_shell_env_reaches_the_shell_and_only_its_name_is_ever_recorded()
-> Res<()> {
    let rig = Rig::new()?;
    let command = r#"{"command":"test -n \"$TONGS_PROBE_PASSED\" && echo passed; test -z \"$TONGS_PROBE_WITHHELD\" && echo withheld","timeout_s":20}"#;
    let server = fake(vec![
        Reply::Answer(Answer::text("").with_call(ToolCallReply::new("c1", "shell", command))),
        Reply::text("done"),
    ])
    .await?;
    let ran = run_with_vars(
        &rig,
        &server.url(),
        &[
            "--mode",
            "all",
            "--sandbox",
            "off",
            "--json",
            "--shell-env",
            "TONGS_PROBE_PASSED",
            "--shell-env",
            "TONGS_PROBE_UNSET",
        ],
        "probe",
        &[
            ("TONGS_PROBE_PASSED", "s3cr3t-value-one"),
            ("TONGS_PROBE_WITHHELD", "s3cr3t-value-two"),
        ],
    )
    .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let output = tool_result(&server, 1)?;
    assert!(
        output.contains("passed") && output.contains("withheld"),
        "the named variable is set for the command and the unnamed one is not: {output}"
    );
    assert_eq!(
        ran.stderr
            .lines()
            .filter(|line| line.starts_with("shell_env_not_set: TONGS_PROBE_UNSET is not set"))
            .count(),
        1,
        "the name that is not set is said once, by name: {}",
        ran.stderr
    );
    for value in ["s3cr3t-value-one", "s3cr3t-value-two"] {
        assert!(
            !ran.stdout.contains(value) && !ran.stderr.contains(value),
            "no value reaches an event or a line: {value}"
        );
        let journal = serde_json::to_string(&journal_entries(&rig)?)?;
        assert!(
            !journal.contains(value),
            "no value is in a journal: {value}"
        );
    }
    let entries = journal_entries(&rig)?;
    let policy = entries
        .iter()
        .find(|entry| entry["kind"] == "policy" && entry["event"]["start"].is_object())
        .ok_or("the session's policy entry")?;
    let names: Vec<&str> = policy["event"]["start"]["env"]
        .as_array()
        .ok_or("the policy's variable names")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        names.contains(&"TONGS_PROBE_PASSED")
            && !names.contains(&"TONGS_PROBE_UNSET")
            && !names.contains(&"TONGS_PROBE_WITHHELD"),
        "the policy names the variables the shell has: {names:?}"
    );
    let first = first_body(&server)?;
    assert!(
        first.contains(
            "the shell also has the variables TONGS_PROBE_PASSED from tongs's own environment"
        ) && !first.contains("TONGS_PROBE_UNSET")
            && !first.contains("TONGS_PROBE_WITHHELD"),
        "the place note names the extra variables the shell has, and only those: {first}"
    );
    Ok(())
}

#[tokio::test]
async fn a_run_against_an_engine_on_this_machine_says_nothing_of_where_the_conversation_goes()
-> Res<()> {
    let rig = Rig::new()?;
    for flags in [&[][..], &["--json"][..]] {
        let server = fake(vec![Reply::text("ok")]).await?;
        let ran = rig.run(&server.url(), flags, "hello").await?;
        assert_eq!(ran.code, Some(OK), "{flags:?} stderr: {}", ran.stderr);
        for (channel, text) in [("stderr", &ran.stderr), ("stdout", &ran.stdout)] {
            assert!(
                !text.contains("the engine is") && !text.contains("not this machine"),
                "{flags:?}: the {channel} of a run on this machine has no line about where the conversation goes: {text}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn with_no_shell_env_the_first_request_is_the_bytes_it_always_was() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("ok")]).await?;
    let ran = run_with_vars(
        &rig,
        &server.url(),
        &[],
        "hello",
        &[("TONGS_PROBE_PASSED", "x")],
    )
    .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let first = first_body(&server)?;
    assert!(
        first.contains("commands run with sh; today is")
            && !first.contains("also has the variables"),
        "a run that names no variable gets the place note it always had: {first}"
    );
    assert!(
        !ran.stderr.contains("shell_env_not_set"),
        "nothing asked, nothing skipped: {}",
        ran.stderr
    );
    Ok(())
}

async fn json_lines_of(flags: &[&str]) -> Res<Vec<Value>> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::Answer(
        Answer::text("The answer is long enough to be streamed in pieces.")
            .with_reasoning("Thinking it over, piece by piece."),
    )])
    .await?;
    let mut all = vec!["--json"];
    all.extend_from_slice(flags);
    let ran = rig.run(&server.url(), &all, "say it").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    objects(&ran.stdout).map_err(Into::into)
}

fn texts_of<'a>(lines: &'a [Value], kind: &str) -> Vec<&'a str> {
    lines
        .iter()
        .filter(|line| line["event"] == kind)
        .filter_map(|line| line["text"].as_str())
        .collect()
}

#[tokio::test]
async fn json_deltas_off_writes_one_line_a_finished_block_and_changes_no_other_line() -> Res<()> {
    let each = json_lines_of(&[]).await?;
    let on = json_lines_of(&["--json-deltas", "on"]).await?;
    let off = json_lines_of(&["--json-deltas", "off"]).await?;
    assert_eq!(
        kinds(&each),
        kinds(&on),
        "`on` is the default: the same lines"
    );
    assert!(
        texts_of(&each, "text_delta").len() > 3 && texts_of(&each, "thought_delta").len() > 2,
        "the engine streams in pieces, so the default has many lines of each kind: {:?}",
        kinds(&each)
    );
    assert_eq!(
        texts_of(&off, "text_delta"),
        ["The answer is long enough to be streamed in pieces."],
        "one text line, all of the block"
    );
    assert_eq!(
        texts_of(&off, "thought_delta"),
        ["Thinking it over, piece by piece."],
        "one reasoning line, all of the block"
    );
    assert_eq!(
        texts_of(&each, "text_delta").concat(),
        texts_of(&off, "text_delta").concat(),
        "the same text either way"
    );
    let (thought, text, ended) = (
        position(&off, "thought_delta", 0)?,
        position(&off, "text_delta", 0)?,
        position(&off, "turn_ended", 0)?,
    );
    assert!(thought < text && text < ended, "{:?}", kinds(&off));
    let without = |lines: &[Value]| -> Vec<Value> {
        lines
            .iter()
            .filter(|line| line["event"] != "text_delta" && line["event"] != "thought_delta")
            .cloned()
            .collect()
    };
    let (kept_each, kept_off) = (without(&each), without(&off));
    assert_eq!(
        kinds(&kept_each),
        kinds(&kept_off),
        "every other event is there, in the order it had"
    );
    let result = |lines: &[Value]| -> Res<Vec<String>> {
        let last = lines.last().ok_or("no lines")?;
        let mut keys: Vec<String> = last
            .as_object()
            .ok_or("the result is an object")?
            .keys()
            .cloned()
            .collect();
        keys.sort();
        Ok(keys)
    };
    assert_eq!(
        result(&each)?,
        result(&off)?,
        "the result object has the same keys"
    );
    assert_eq!(
        off.last().map(|line| &line["text"]),
        each.last().map(|line| &line["text"]),
        "and the same text"
    );
    Ok(())
}

fn effort_config(rig: &Rig, url: &str, levels: &str, extra: &str, top: &str) -> Res<String> {
    let path = rig.tmp.path().join("c.json");
    fs::write(
        &path,
        format!(
            r#"{{"engines":{{"e":{{"endpoint":"{url}","effort_field":"reasoning_effort","effort_levels":{levels}{extra}}}}}{top}}}"#
        ),
    )?;
    Ok(path.display().to_string())
}

fn efforts_sent(server: &FakeServer) -> Res<Vec<Option<String>>> {
    chats(server)
        .iter()
        .map(|chat| {
            let body: Value = serde_json::from_str(&chat.body)?;
            Ok(body
                .get("reasoning_effort")
                .and_then(Value::as_str)
                .map(str::to_owned))
        })
        .collect()
}

#[tokio::test]
async fn effort_is_sent_in_every_request_when_the_engine_lists_it_and_is_in_the_journal_and_with_none_it_is_not()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        Reply::Answer(Answer::text("").with_call(ToolCallReply::new("c1", "list", "{}"))),
        Reply::text("done"),
        Reply::text("again"),
    ])
    .await?;
    let config = effort_config(&rig, &server.url(), r#"["low","high"]"#, "", "")?;
    let ran = rig
        .run(
            &server.url(),
            &["--config", &config, "--engine", "e", "--effort", "high"],
            "look",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        efforts_sent(&server)?,
        [Some("high".to_owned()), Some("high".to_owned())],
        "both requests of the run ask for it"
    );
    let entries = journal_entries(&rig)?;
    assert!(
        entries
            .iter()
            .filter(|entry| entry["kind"] == "assistant")
            .all(|entry| entry["request"]["fields"]["reasoning_effort"] == "high"),
        "each assistant entry records the request's field: {entries:?}"
    );
    let before = chats(&server).len();
    let plain = Rig::new()?;
    let config = effort_config(&plain, &server.url(), r#"["low","high"]"#, "", "")?;
    let ran = plain
        .run(
            &server.url(),
            &["--config", &config, "--engine", "e"],
            "again",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        efforts_sent(&server)?[before..],
        [None],
        "listing the levels asks for none"
    );
    // PIN(2026-12-13): the field's key with its quotes, not the word, which a system text may say.
    assert!(
        !chats(&server)[before]
            .body
            .contains(r#""reasoning_effort""#),
        "the body is the one it always was"
    );
    Ok(())
}

#[tokio::test]
async fn the_files_effort_is_the_default_the_engines_own_wins_and_the_flag_wins_over_both()
-> Res<()> {
    let server = fake(vec![
        Reply::text("ok"),
        Reply::text("ok"),
        Reply::text("ok"),
        Reply::text("ok"),
    ])
    .await?;
    let mut seen = Vec::new();
    let cases: [(&str, &str, &[&str]); 4] = [
        ("", r#","effort":"low""#, &[]),
        (r#","effort":"high""#, r#","effort":"low""#, &[]),
        (
            r#","effort":"high""#,
            r#","effort":"low""#,
            &["--effort", "low"],
        ),
        ("", r#","effort":"max""#, &[]),
    ];
    for (extra, top, flags) in cases {
        let rig = Rig::new()?;
        let config = effort_config(&rig, &server.url(), r#"["low","high"]"#, extra, top)?;
        let mut all = vec!["--config", config.as_str(), "--engine", "e"];
        all.extend_from_slice(flags);
        let ran = rig.run(&server.url(), &all, "hi").await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        seen.push(efforts_sent(&server)?.last().cloned().flatten());
    }
    assert_eq!(
        seen,
        [
            Some("low".to_owned()),
            Some("high".to_owned()),
            Some("low".to_owned()),
            None
        ],
        "file default, engine over file, flag over both, and a file default the engine does not list is not asked for"
    );
    Ok(())
}

async fn refused_effort(
    rig: &Rig,
    server: &FakeServer,
    levels: &str,
    extra: &str,
    flags: &[&str],
) -> Res<Ran> {
    let config = effort_config(rig, &server.url(), levels, extra, "")?;
    let mut all = vec!["--config", config.as_str(), "--engine", "e"];
    all.extend_from_slice(flags);
    rig.run(&server.url(), &all, "hi").await
}

#[tokio::test]
async fn an_effort_the_engine_does_not_list_is_a_named_refusal_before_any_request() -> Res<()> {
    let server = fake(vec![Reply::text("never")]).await?;
    let rig = Rig::new()?;
    let not_listed = refused_effort(&rig, &server, r#"["low"]"#, "", &["--effort", "max"]).await?;
    assert_eq!(not_listed.code, Some(64), "stderr: {}", not_listed.stderr);
    assert!(
        not_listed
            .stderr
            .contains("--effort takes a level the engine's entry in the config file lists"),
        "{}",
        not_listed.stderr
    );
    let none_listed = refused_effort(&rig, &server, "[]", "", &["--effort", "low"]).await?;
    assert_eq!(none_listed.code, Some(64), "stderr: {}", none_listed.stderr);
    assert!(
        none_listed.stderr.contains("and this engine lists none"),
        "{}",
        none_listed.stderr
    );
    let in_file = refused_effort(&rig, &server, r#"["low"]"#, r#","effort":"max""#, &[]).await?;
    assert_eq!(in_file.code, Some(78), "stderr: {}", in_file.stderr);
    assert!(
        in_file.stderr.contains("engines.e.effort") && in_file.stderr.contains("effort_levels"),
        "the file's own key is named: {}",
        in_file.stderr
    );
    assert!(
        chats(&server).is_empty(),
        "no request was sent by any refused start"
    );
    assert!(
        !rig.tmp.path().join("state").join("sessions").exists()
            || fs::read_dir(rig.tmp.path().join("state").join("sessions"))?
                .next()
                .is_none(),
        "a refused start made no session"
    );
    Ok(())
}

fn declared_config(rig: &Rig, url: &str, field: &str) -> Res<String> {
    declared_config_in(rig, url, field, "")
}

fn declared_config_in(rig: &Rig, url: &str, field: &str, top: &str) -> Res<String> {
    let path = rig.tmp.path().join("c.json");
    fs::write(
        &path,
        format!(
            r#"{{"engines":{{"e":{{"endpoint":"{url}","effort_field":"{field}","effort_levels":["low","high"]}},"n":{{"endpoint":"{url}"}}}}{top}}}"#
        ),
    )?;
    Ok(path.display().to_string())
}

#[tokio::test]
async fn off_is_sent_as_the_engine_declares_it_a_request_field_or_the_first_headers_settings_and_never_unasked()
-> Res<()> {
    let server = fake(vec![Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let mut bodies = Vec::new();
    for field in ["thinking", "template_kwargs"] {
        let rig = Rig::new()?;
        let config = declared_config(&rig, &server.url(), field)?;
        let ran = rig
            .run(
                &server.url(),
                &["--config", &config, "--engine", "e", "--effort", "off"],
                "hi",
            )
            .await?;
        assert_eq!(ran.code, Some(OK), "{field}: {}", ran.stderr);
        bodies.push(chats(&server).last().ok_or("no request")?.body.clone());
        let entries = journal_entries(&rig)?;
        let header = entries
            .iter()
            .find(|entry| entry["kind"] == "header")
            .ok_or("no header")?;
        let assistant = entries
            .iter()
            .find(|entry| entry["kind"] == "assistant")
            .ok_or("no assistant")?;
        if field == "thinking" {
            assert_eq!(
                assistant["request"]["fields"]["thinking"], "disabled",
                "recorded per request"
            );
            assert!(
                header.get("settings").is_none_or(Value::is_null),
                "the header is untouched: {header}"
            );
        } else {
            assert_eq!(
                header["settings"],
                json!({"enable_thinking": false}),
                "the first header holds it"
            );
            assert!(
                assistant["request"]["fields"].get("thinking").is_none(),
                "no request field"
            );
        }
    }
    assert!(
        bodies[0].contains(r#","thinking":{"type":"disabled"}"#)
            && !bodies[0].contains("chat_template_kwargs"),
        "thinking is the request field and nothing else: {}",
        bodies[0]
    );
    assert!(
        bodies[1].contains(r#""chat_template_kwargs":{"enable_thinking":false}"#)
            && !bodies[1].contains(r#""thinking""#),
        "template_kwargs is the render settings and nothing else: {}",
        bodies[1]
    );
    let rig = Rig::new()?;
    let config = declared_config(&rig, &server.url(), "thinking")?;
    let ran = rig
        .run(&server.url(), &["--config", &config, "--engine", "e"], "hi")
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    let seen = chats(&server);
    let plain = &seen.last().ok_or("no request")?.body;
    // PIN(2026-12-13): the field's key, `"thinking"` with its quotes, as the template_kwargs arm above reads it, not the
    // word: the built-in system text says the word ("Your thinking may be cut off"), and the bare word failed here on a
    // request that sent neither field.
    assert!(
        !plain.contains(r#""thinking""#) && !plain.contains("chat_template_kwargs"),
        "{plain}"
    );
    Ok(())
}

#[tokio::test]
async fn an_off_the_engine_cannot_take_is_a_named_refusal_that_says_which_key_to_set() -> Res<()> {
    let server = fake(vec![Reply::text("never")]).await?;
    let rig = Rig::new()?;
    let level_field = declared_config(&rig, &server.url(), "reasoning_effort")?;
    let on_levels = rig
        .run(
            &server.url(),
            &["--config", &level_field, "--engine", "e", "--effort", "off"],
            "hi",
        )
        .await?;
    assert_eq!(on_levels.code, Some(64), "{}", on_levels.stderr);
    assert!(
        on_levels.stderr.contains("no word for off"),
        "{}",
        on_levels.stderr
    );
    let on_none = rig
        .run(
            &server.url(),
            &["--config", &level_field, "--engine", "n", "--effort", "off"],
            "hi",
        )
        .await?;
    assert_eq!(on_none.code, Some(64), "{}", on_none.stderr);
    assert!(
        on_none.stderr.contains("declares no `effort_field`"),
        "{}",
        on_none.stderr
    );
    let switch = declared_config(&rig, &server.url(), "thinking")?;
    let level_of_switch = rig
        .run(
            &server.url(),
            &["--config", &switch, "--engine", "e", "--effort", "high"],
            "hi",
        )
        .await?;
    assert_eq!(level_of_switch.code, Some(64), "{}", level_of_switch.stderr);
    assert!(
        level_of_switch.stderr.contains("takes off only"),
        "{}",
        level_of_switch.stderr
    );
    assert!(chats(&server).is_empty(), "no refused start sent a request");
    Ok(())
}

#[tokio::test]
async fn a_reopened_session_keeps_the_effort_only_where_the_engine_declares_it_and_the_headers_is_never_added_later()
-> Res<()> {
    let server = fake(vec![Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let rig = Rig::new()?;
    let config = declared_config(&rig, &server.url(), "reasoning_effort")?;
    let first = rig
        .run(
            &server.url(),
            &[
                "--json", "--config", &config, "--engine", "e", "--effort", "high",
            ],
            "hi",
        )
        .await?;
    assert_eq!(first.code, Some(OK), "{}", first.stderr);
    let id = objects(&first.stdout)?[0]["session"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    let kept = rig
        .run(
            &server.url(),
            &["--config", &config, "--engine", "e", "--session", &id],
            "again",
        )
        .await?;
    assert_eq!(kept.code, Some(OK), "{}", kept.stderr);
    assert_eq!(
        efforts_sent(&server)?,
        [Some("high".to_owned()), Some("high".to_owned())]
    );
    let other = rig
        .run(
            &server.url(),
            &["--config", &config, "--engine", "n", "--session", &id],
            "third",
        )
        .await?;
    assert_eq!(other.code, Some(64), "{}", other.stderr);
    assert!(
        other.stderr.contains("session_effort_not_taken"),
        "{}",
        other.stderr
    );
    assert_eq!(chats(&server).len(), 2, "the refused start sent no request");
    let template = declared_config(&rig, &server.url(), "template_kwargs")?;
    let late = rig
        .run(
            &server.url(),
            &[
                "--config",
                &template,
                "--engine",
                "e",
                "--session",
                &id,
                "--effort",
                "off",
            ],
            "late",
        )
        .await?;
    assert_eq!(late.code, Some(64), "{}", late.stderr);
    assert!(
        late.stderr.contains("session_effort_in_header"),
        "{}",
        late.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_saved_session_asks_what_the_entry_of_the_engine_it_runs_on_declares_not_the_files_default()
-> Res<()> {
    let server = fake(vec![
        Reply::text("a"),
        Reply::text("b"),
        Reply::text("c"),
        Reply::text("d"),
        Reply::text("e"),
    ])
    .await?;
    let first_id = |ran: &Ran| -> Res<String> {
        Ok(objects(&ran.stdout)?[0]["session"]
            .as_str()
            .ok_or("no session")?
            .to_owned())
    };
    let rig = Rig::new()?;
    let config = declared_config_in(&rig, &server.url(), "reasoning_effort", r#","default":"n""#)?;
    let config = Path::new(&config);
    let first = rig
        .run_engine(
            config,
            &["--json", "--engine", "e", "--effort", "high"],
            "hi",
        )
        .await?;
    assert_eq!(first.code, Some(OK), "{}", first.stderr);
    let id = first_id(&first)?;
    let kept = rig.run_engine(config, &["--session", &id], "again").await?;
    assert_eq!(
        kept.code,
        Some(OK),
        "the carried effort is held to e's entry, not the default's: {}",
        kept.stderr
    );
    let changed = rig
        .run_engine(config, &["--session", &id, "--effort", "low"], "once more")
        .await?;
    assert_eq!(
        changed.code,
        Some(OK),
        "a flag is held to it too: {}",
        changed.stderr
    );
    assert_eq!(
        efforts_sent(&server)?,
        [
            Some("high".to_owned()),
            Some("high".to_owned()),
            Some("low".to_owned())
        ],
        "the session's engine is the one asked, and a flag changes it from the next request"
    );
    let other = Rig::new()?;
    let config = declared_config_in(
        &other,
        &server.url(),
        "reasoning_effort",
        r#","default":"e","effort":"high""#,
    )?;
    let config = Path::new(&config);
    let on_n = other
        .run_engine(config, &["--json", "--engine", "n"], "hi")
        .await?;
    assert_eq!(on_n.code, Some(OK), "{}", on_n.stderr);
    let id = first_id(&on_n)?;
    let again = other
        .run_engine(config, &["--session", &id], "again")
        .await?;
    assert_eq!(again.code, Some(OK), "{}", again.stderr);
    assert_eq!(
        efforts_sent(&server)?[3..],
        [None, None],
        "the engine the session ran on declares nothing, so the default engine's effort is not sent to it"
    );
    Ok(())
}

const DEFAULT_SAID: &str = "budget 4096 (medium, unconfirmed; --effort max lifts it)";

fn budget_config(rig: &Rig, url: &str, extra: &str, top: &str) -> Res<String> {
    let path = rig.tmp.path().join("c.json");
    fs::write(
        &path,
        format!(
            r#"{{"engines":{{"e":{{"endpoint":"{url}","effort_field":"reasoning_budget"{extra}}}}},"default":"e"{top}}}"#
        ),
    )?;
    Ok(path.display().to_string())
}

fn budget_sent(server: &FakeServer, at: usize) -> Res<(Option<i64>, bool)> {
    let body: Value = serde_json::from_str(&chats(server).get(at).ok_or("no such request")?.body)?;
    let others = ["reasoning_effort", "thinking", "chat_template_kwargs"]
        .iter()
        .any(|key| body.get(key).is_some());
    Ok((body.get("reasoning_budget").and_then(Value::as_i64), others))
}

#[tokio::test]
async fn a_budget_engine_sends_each_levels_tokens_and_max_as_minus_one_and_nothing_else_of_reasoning()
-> Res<()> {
    let server = fake((0..5).map(|_| Reply::text("ok")).collect()).await?;
    let table = [
        ("low", 1024),
        ("medium", 4096),
        ("high", 16_384),
        ("xhigh", 32_768),
        ("max", -1),
    ];
    for (at, (level, tokens)) in table.into_iter().enumerate() {
        let rig = Rig::new()?;
        let config = budget_config(&rig, &server.url(), "", "")?;
        let ran = rig
            .run(
                &server.url(),
                &["--config", &config, "--engine", "e", "--effort", level],
                "hi",
            )
            .await?;
        assert_eq!(ran.code, Some(OK), "{level}: {}", ran.stderr);
        assert_eq!(
            budget_sent(&server, at)?,
            (Some(tokens), false),
            "{level} asks for {tokens} tokens and no other reasoning field"
        );
        assert!(
            !ran.stderr.contains("budget 4096") && !ran.stderr.contains("thinking capped"),
            "an effort that was asked for is not the default, and says nothing: {}",
            ran.stderr
        );
        let entries = journal_entries(&rig)?;
        assert!(
            entries
                .iter()
                .filter(|entry| entry["kind"] == "assistant")
                .all(|entry| entry["request"]["fields"]["reasoning_budget"] == tokens),
            "each assistant entry records the budget it was sent with: {entries:?}"
        );
    }
    let medium = &chats(&server)[1].body;
    assert!(
        medium.contains(
            r#","reasoning_budget":4096,"stream":true,"stream_options":{"include_usage":true}"#
        ),
        "{medium}"
    );
    assert!(
        chats(&server)[4]
            .body
            .contains(r#","reasoning_budget":-1,"stream":true,"#),
        "no cap is written out as -1"
    );
    Ok(())
}

#[tokio::test]
async fn off_of_a_budget_engine_is_the_first_headers_settings_and_no_budget_at_all() -> Res<()> {
    let server = fake(vec![Reply::text("ok")]).await?;
    let rig = Rig::new()?;
    let config = budget_config(&rig, &server.url(), "", "")?;
    let ran = rig
        .run(
            &server.url(),
            &["--config", &config, "--engine", "e", "--effort", "off"],
            "hi",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    let body: Value = serde_json::from_str(&first_body(&server)?)?;
    assert_eq!(
        body["chat_template_kwargs"],
        json!({"enable_thinking": false}),
        "off is the template's own switch, the measured way to take the thought away"
    );
    assert!(
        body.get("reasoning_budget").is_none(),
        "and never a budget of 0, which was not measured: {body}"
    );
    assert!(
        !ran.stderr.contains("budget 4096") && !ran.stderr.contains("thinking capped"),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn the_default_is_medium_for_a_budget_engine_alone_said_once_and_not_with_quiet_or_for_the_other_three_fields()
-> Res<()> {
    let server = fake((0..6).map(|_| Reply::text("ok")).collect()).await?;
    let rig = Rig::new()?;
    let config = budget_config(&rig, &server.url(), "", "")?;
    let ran = rig
        .run(&server.url(), &["--config", &config, "--engine", "e"], "hi")
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        budget_sent(&server, 0)?,
        (Some(4096), false),
        "medium by default"
    );
    assert_eq!(
        ran.stderr.matches(DEFAULT_SAID).count(),
        1,
        "said once, on stderr, with what lifts it: {}",
        ran.stderr
    );
    assert!(
        !ran.stdout.contains("budget 4096") && !ran.stdout.contains("thinking capped"),
        "standard output stays the answer's: {}",
        ran.stdout
    );
    let entries = journal_entries(&rig)?;
    assert!(
        entries
            .iter()
            .filter(|entry| entry["kind"] == "assistant")
            .all(|entry| entry["request"]["fields"]["reasoning_budget"] == 4096),
        "the journal records what was sent: {entries:?}"
    );
    let quiet = Rig::new()?;
    let config = budget_config(&quiet, &server.url(), "", "")?;
    let ran = quiet
        .run(
            &server.url(),
            &["--config", &config, "--engine", "e", "--quiet"],
            "hi",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(budget_sent(&server, 1)?, (Some(4096), false));
    assert!(
        !ran.stderr.contains("budget 4096") && !ran.stderr.contains("thinking capped"),
        "{}",
        ran.stderr
    );
    for (at, field) in ["reasoning_effort", "thinking", "template_kwargs"]
        .into_iter()
        .enumerate()
    {
        let other = Rig::new()?;
        let config = declared_config(&other, &server.url(), field)?;
        let ran = other
            .run(&server.url(), &["--config", &config, "--engine", "e"], "hi")
            .await?;
        assert_eq!(ran.code, Some(OK), "{field}: {}", ran.stderr);
        assert_eq!(
            budget_sent(&server, 2 + at)?,
            (None, false),
            "{field}: no effort set, nothing sent"
        );
        assert!(
            !ran.stderr.contains("budget 4096") && !ran.stderr.contains("thinking capped"),
            "{field}: {}",
            ran.stderr
        );
    }
    Ok(())
}

async fn wins_over_the_default(extra: &str, top: &str, flags: &[&str], tokens: i64) -> Res<()> {
    let server = fake(vec![Reply::text("ok")]).await?;
    let rig = Rig::new()?;
    let config = budget_config(&rig, &server.url(), extra, top)?;
    let mut all = vec!["--config", config.as_str(), "--engine", "e"];
    all.extend_from_slice(flags);
    let ran = rig.run(&server.url(), &all, "hi").await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        budget_sent(&server, 0)?,
        (Some(tokens), false),
        "the ask that was set, not the default"
    );
    assert!(
        !ran.stderr.contains("budget 4096") && !ran.stderr.contains("thinking capped"),
        "nothing is said of a default that was not used: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn the_flag_wins_over_the_engines_entry_the_file_and_the_default() -> Res<()> {
    wins_over_the_default(
        r#","effort":"high""#,
        r#","effort":"max""#,
        &["--effort", "low"],
        1024,
    )
    .await
}

#[tokio::test]
async fn the_engines_entry_wins_over_the_file_and_the_default() -> Res<()> {
    wins_over_the_default(r#","effort":"high""#, r#","effort":"max""#, &[], 16_384).await
}

#[tokio::test]
async fn the_files_key_wins_over_the_default() -> Res<()> {
    wins_over_the_default("", r#","effort":"max""#, &[], -1).await
}

#[tokio::test]
async fn an_engines_own_table_is_what_a_level_and_the_default_ask_for_and_a_bad_table_is_refused_before_any_request()
-> Res<()> {
    let server = fake(vec![Reply::text("ok"), Reply::text("ok")]).await?;
    let table = r#","effort_budgets":{"medium":6000,"max":65536}"#;
    let rig = Rig::new()?;
    let config = budget_config(&rig, &server.url(), table, "")?;
    let default = rig
        .run(&server.url(), &["--config", &config, "--engine", "e"], "hi")
        .await?;
    assert_eq!(default.code, Some(OK), "{}", default.stderr);
    assert_eq!(budget_sent(&server, 0)?, (Some(6000), false));
    assert!(
        default
            .stderr
            .contains("budget 6000 (medium, unconfirmed; --effort max raises it)"),
        "the line says the entry's number, and that max here raises the cap: {}",
        default.stderr
    );
    let max = Rig::new()?;
    let config = budget_config(&max, &server.url(), table, "")?;
    let ran = max
        .run(
            &server.url(),
            &["--config", &config, "--engine", "e", "--effort", "max"],
            "hi",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(budget_sent(&server, 1)?, (Some(65_536), false));
    let bad = Rig::new()?;
    let config = budget_config(&bad, &server.url(), r#","effort_budgets":{"low":9000}"#, "")?;
    let refused = bad
        .run(&server.url(), &["--config", &config, "--engine", "e"], "hi")
        .await?;
    assert_ne!(refused.code, Some(OK), "{}", refused.stderr);
    assert!(
        refused.stderr.contains("config_bad_budgets")
            && refused.stderr.contains("engines.e.effort_budgets"),
        "{}",
        refused.stderr
    );
    assert_eq!(chats(&server).len(), 2, "the refused start sent no request");
    Ok(())
}

#[tokio::test]
async fn a_reopened_budget_session_sends_the_bytes_it_sent_and_a_level_of_its_own_is_not_moved_to_the_default()
-> Res<()> {
    let server = fake((0..5).map(|_| Reply::text("ok")).collect()).await?;
    let rig = Rig::new()?;
    let config = budget_config(&rig, &server.url(), "", "")?;
    let base = ["--config", config.as_str(), "--engine", "e"];
    let first = rig
        .run(&server.url(), &[&["--json"][..], &base[..]].concat(), "hi")
        .await?;
    assert_eq!(first.code, Some(OK), "{}", first.stderr);
    let id = objects(&first.stdout)?[0]["session"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    let again = rig
        .run(
            &server.url(),
            &[&base[..], &["--session", &id][..]].concat(),
            "again",
        )
        .await?;
    assert_eq!(again.code, Some(OK), "{}", again.stderr);
    assert_eq!(budget_sent(&server, 1)?, (Some(4096), false));
    let before = |at: usize| -> Res<String> {
        let all = chats(&server);
        let body = &all.get(at).ok_or("no such request")?.body;
        Ok(body
            .split(r#""messages":"#)
            .next()
            .ok_or("no messages")?
            .to_owned())
    };
    assert_eq!(
        before(0)?,
        before(1)?,
        "a reopened session writes the bytes before its messages that it wrote"
    );
    let lifted = rig
        .run(
            &server.url(),
            &[&base[..], &["--session", &id, "--effort", "max"][..]].concat(),
            "third",
        )
        .await?;
    assert_eq!(lifted.code, Some(OK), "{}", lifted.stderr);
    assert_eq!(budget_sent(&server, 2)?, (Some(-1), false));
    let kept = rig
        .run(
            &server.url(),
            &[&base[..], &["--session", &id][..]].concat(),
            "fourth",
        )
        .await?;
    assert_eq!(kept.code, Some(OK), "{}", kept.stderr);
    assert_eq!(
        budget_sent(&server, 3)?,
        (Some(-1), false),
        "the lifted cap stays lifted: the default is under a session's own level"
    );
    assert!(
        !kept.stderr.contains("budget 4096") && !kept.stderr.contains("thinking capped"),
        "and the default is not said of a budget that is not the default: {}",
        kept.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_session_started_with_thinking_off_goes_on_without_a_budget_and_refuses_a_level_by_name()
-> Res<()> {
    let server = fake((0..3).map(|_| Reply::text("ok")).collect()).await?;
    let rig = Rig::new()?;
    let config = budget_config(&rig, &server.url(), "", "")?;
    let base = ["--config", config.as_str(), "--engine", "e"];
    let off = rig
        .run(
            &server.url(),
            &[&["--json", "--effort", "off"][..], &base[..]].concat(),
            "hi",
        )
        .await?;
    assert_eq!(off.code, Some(OK), "{}", off.stderr);
    let id = objects(&off.stdout)?[0]["session"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    let kept = rig
        .run(
            &server.url(),
            &[&base[..], &["--session", &id][..]].concat(),
            "again",
        )
        .await?;
    assert_eq!(kept.code, Some(OK), "{}", kept.stderr);
    assert_eq!(
        budget_sent(&server, 1)?,
        (None, true),
        "the header holds the switch: no budget is sent under it, and no default"
    );
    assert!(
        !kept.stderr.contains("budget 4096") && !kept.stderr.contains("thinking capped"),
        "{}",
        kept.stderr
    );
    let refused = rig
        .run(
            &server.url(),
            &[&base[..], &["--session", &id, "--effort", "high"][..]].concat(),
            "level",
        )
        .await?;
    assert_eq!(refused.code, Some(64), "{}", refused.stderr);
    assert!(
        refused.stderr.contains("session_effort_in_header"),
        "{}",
        refused.stderr
    );
    assert_eq!(chats(&server).len(), 2, "the refused start sent no request");
    Ok(())
}

#[tokio::test]
async fn a_configured_budget_field_changes_only_the_field_name_on_the_wire_and_in_the_opening_row()
-> Res<()> {
    let server = fake(vec![Reply::text("ok"), Reply::text("ok")]).await?;
    let default_rig = Rig::new()?;
    let default_cfg = budget_config(&default_rig, &server.url(), "", "")?;
    let default_run = default_rig
        .run(
            &server.url(),
            &["--config", &default_cfg, "--engine", "e"],
            "hi",
        )
        .await?;
    assert_eq!(default_run.code, Some(OK), "{}", default_run.stderr);

    let custom_rig = Rig::new()?;
    let custom_cfg = budget_config(
        &custom_rig,
        &server.url(),
        r#","budget_field":"reasoning_budget_tokens""#,
        "",
    )?;
    let custom_run = custom_rig
        .run(
            &server.url(),
            &["--config", &custom_cfg, "--engine", "e"],
            "hi",
        )
        .await?;
    assert_eq!(custom_run.code, Some(OK), "{}", custom_run.stderr);

    let sent = chats(&server);
    let default_body = &sent[0].body;
    let custom_body = &sent[1].body;
    let default_head = default_body
        .split(r#""messages":"#)
        .next()
        .ok_or("default head")?;
    let custom_head = custom_body
        .split(r#""messages":"#)
        .next()
        .ok_or("custom head")?;
    assert_eq!(
        custom_head,
        default_head.replacen(
            r#""reasoning_budget":4096"#,
            r#""reasoning_budget_tokens":4096"#,
            1
        ),
        "only the budget field name changes on the wire:\ndefault: {default_head}\ncustom:  {custom_head}"
    );
    let parsed: Value = serde_json::from_str(custom_body)?;
    assert_eq!(parsed["reasoning_budget_tokens"], 4096);
    assert!(parsed.get("reasoning_budget").is_none(), "{parsed}");
    assert!(
        custom_run
            .stderr
            .contains("budget 4096 via reasoning_budget_tokens (medium, unconfirmed)")
            && !custom_run.stderr.contains("thinking capped"),
        "{}",
        custom_run.stderr
    );
    Ok(())
}

#[tokio::test]
async fn budget_field_alone_carries_the_budget_through_levels_off_and_reopen() -> Res<()> {
    let server = fake((0..4).map(|_| Reply::text("ok")).collect()).await?;
    let rig = Rig::new()?;
    let config = rig.tmp.path().join("c.json");
    fs::write(
        &config,
        format!(
            r#"{{"engines":{{"strata":{{"endpoint":"{}","budget_field":"reasoning_budget_tokens"}}}},"default":"strata"}}"#,
            server.url()
        ),
    )?;
    let config = config.display().to_string();
    let base = ["--config", config.as_str(), "--engine", "strata"];

    let first = rig
        .run(&server.url(), &[&["--json"][..], &base[..]].concat(), "hi")
        .await?;
    assert_eq!(first.code, Some(OK), "{}", first.stderr);
    let id = objects(&first.stdout)?[0]["session"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    assert!(
        first
            .stderr
            .contains("budget 4096 via reasoning_budget_tokens (medium, unconfirmed)"),
        "{}",
        first.stderr
    );

    let reopened = rig
        .run(
            &server.url(),
            &[&base[..], &["--session", &id][..]].concat(),
            "again",
        )
        .await?;
    assert_eq!(reopened.code, Some(OK), "{}", reopened.stderr);

    let high = rig
        .run(
            &server.url(),
            &[&base[..], &["--session", &id, "--effort", "high"][..]].concat(),
            "harder",
        )
        .await?;
    assert_eq!(high.code, Some(OK), "{}", high.stderr);

    let off = rig
        .run(
            &server.url(),
            &[&base[..], &["--effort", "off"][..]].concat(),
            "plain",
        )
        .await?;
    assert_eq!(off.code, Some(OK), "{}", off.stderr);

    let sent = chats(&server);
    let bodies: Vec<Value> = sent
        .iter()
        .map(|req| serde_json::from_str(&req.body))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        bodies
            .iter()
            .map(|body| (
                body.get("reasoning_budget_tokens").and_then(Value::as_i64),
                body.get("reasoning_budget").and_then(Value::as_i64),
            ))
            .collect::<Vec<_>>(),
        [
            (Some(4096), None),
            (Some(4096), None),
            (Some(16_384), None),
            (None, None)
        ],
        "default, reopened default, high, and off all respect budget_field without leaking reasoning_budget"
    );
    assert_eq!(
        bodies[3]["chat_template_kwargs"],
        json!({"enable_thinking": false}),
        "off uses the template switch, not a budget field"
    );
    let entries = journal_entries(&rig)?;
    let budgeted: Vec<&Value> = entries
        .iter()
        .filter(|entry| {
            entry["kind"] == "assistant"
                && entry["request"]["fields"]["reasoning_budget"].is_number()
        })
        .collect();
    assert_eq!(budgeted.len(), 3, "three budgeted turns: {entries:?}");
    assert!(
        budgeted
            .iter()
            .all(|entry| entry["request"]["fields"]["budget_field"] == "reasoning_budget_tokens"),
        "non-default budget_field is recorded in assistant entries: {budgeted:?}"
    );
    Ok(())
}

fn real(path: &Path) -> Res<String> {
    Ok(fs::canonicalize(path)?.display().to_string())
}

async fn session_with_added_folders() -> Res<(Rig, FakeServer, String, [String; 3], Ran)> {
    let rig = Rig::new()?;
    let extra = rig.tmp.path().join("extra");
    let docs = rig.tmp.path().join("docs");
    fs::create_dir_all(&extra)?;
    fs::create_dir_all(&docs)?;
    fs::write(extra.join("e.txt"), "extra text\n")?;
    fs::write(docs.join("d.txt"), "doc text\n")?;
    let (extra, docs) = (real(&extra)?, real(&docs)?);
    let read_only = format!("{docs}:ro");
    let server = fake(vec![
        call("c1", "read", &json!({"path": format!("{extra}/e.txt")})),
        call(
            "c2",
            "write",
            &json!({"path": format!("{docs}/new.txt"), "content": "x"}),
        ),
        call(
            "c3",
            "write",
            &json!({"path": format!("{extra}/w.txt"), "content": "w"}),
        ),
        Reply::text("done"),
    ])
    .await?;
    let flags = [
        "--json",
        "--mode",
        "edits",
        "--add-dir",
        &extra,
        "--add-dir",
        &read_only,
    ];
    let ran = rig.run(&server.url(), &flags, "look around").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let id = objects(&ran.stdout)?[0]["session"]
        .as_str()
        .ok_or("no session id")?
        .to_owned();
    Ok((rig, server, id, [extra, docs, read_only], ran))
}

#[tokio::test]
async fn an_added_folder_is_reached_by_the_tools_a_read_only_one_refuses_a_write_by_name_and_the_header_records_both()
-> Res<()> {
    let (rig, server, _, [extra, docs, read_only], _) = session_with_added_folders().await?;
    assert!(
        tool_result(&server, 1)?.contains("extra text"),
        "an added folder is read"
    );
    let refused = tool_result(&server, 2)?;
    assert!(
        refused.contains("read_only_folder") && refused.contains("can be read but not changed"),
        "a write into the read-only folder is refused by name: {refused}"
    );
    assert!(
        !rig.tmp.path().join("docs").join("new.txt").exists(),
        "nothing was written there"
    );
    assert_eq!(
        fs::read_to_string(rig.tmp.path().join("extra").join("w.txt"))?,
        "w",
        "a read-write one takes a write"
    );
    let first = first_body(&server)?;
    assert!(
        first.contains("the file tools also reach") && first.contains(&read_only),
        "the place note names the added folders: {first}"
    );
    let entries = journal_entries(&rig)?;
    let header = entries
        .iter()
        .find(|entry| entry["kind"] == "header")
        .ok_or("no header")?;
    assert_eq!(
        header["added"],
        json!([{"path": extra, "access": "read_write"}, {"path": docs, "access": "read_only"}]),
        "the header records the folders and what each allows"
    );
    Ok(())
}

#[tokio::test]
async fn a_saved_session_is_granted_its_folders_again_the_same_flags_are_the_same_and_others_are_refused_by_name()
-> Res<()> {
    let (rig, _, id, [extra, docs, read_only], _) = session_with_added_folders().await?;
    let again = fake(vec![
        call("r1", "read", &json!({"path": format!("{docs}/d.txt")})),
        call(
            "r2",
            "write",
            &json!({"path": format!("{docs}/later.txt"), "content": "x"}),
        ),
        Reply::text("back"),
    ])
    .await?;
    let ran = rig
        .run(
            &again.url(),
            &["--mode", "edits", "--session", &id],
            "again",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert!(
        tool_result(&again, 1)?.contains("doc text"),
        "the recorded folder is granted again"
    );
    assert!(
        tool_result(&again, 2)?.contains("read_only_folder"),
        "and keeps what it allows"
    );
    let same = fake(vec![Reply::text("same")]).await?;
    let flags = [
        "--session",
        &id,
        "--add-dir",
        &extra,
        "--add-dir",
        &read_only,
    ];
    let ran = rig.run(&same.url(), &flags, "same").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let other = fake(vec![Reply::text("never")]).await?;
    let ran = rig
        .run(
            &other.url(),
            &["--session", &id, "--add-dir", &extra],
            "other",
        )
        .await?;
    assert_eq!(ran.code, Some(64), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("session_other_folders:") && ran.stderr.contains(&read_only),
        "the refusal names the recorded folders: {}",
        ran.stderr
    );
    assert!(chats(&other).is_empty(), "no request was sent");
    Ok(())
}

#[tokio::test]
async fn an_added_folder_that_cannot_be_granted_is_a_named_refusal_with_the_flag_and_no_session()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("never")]).await?;
    let missing = rig.tmp.path().join("missing").display().to_string();
    let ran = rig
        .run(&server.url(), &["--add-dir", &missing], "hi")
        .await?;
    assert_eq!(ran.code, Some(64), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("bad_root: --add-dir") && ran.stderr.contains("it does not exist"),
        "{}",
        ran.stderr
    );
    let inside = format!("{}:ro", real(&rig.work())?);
    let ran = rig
        .run(&server.url(), &["--add-dir", &inside], "hi")
        .await?;
    assert_eq!(ran.code, Some(64), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("overlaps the granted folder"),
        "{}",
        ran.stderr
    );
    assert!(chats(&server).is_empty(), "no request was sent");
    Ok(())
}

#[tokio::test]
async fn a_permission_rule_reads_the_same_with_a_folder_added_and_the_changed_list_shows_absolute_paths()
-> Res<()> {
    let rig = Rig::new()?;
    let extra = rig.tmp.path().join("extra");
    fs::create_dir_all(&extra)?;
    fs::write(extra.join("e.txt"), "extra\n")?;
    fs::write(rig.work().join("a.txt"), "a\n")?;
    let extra = real(&extra)?;
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({"permissions": {"deny": ["read"], "allow": ["write"]}}).to_string(),
    )?;
    let config = config.display().to_string();
    let server = fake(vec![
        call("c1", "read", &json!({"path": "a.txt"})),
        call("c2", "read", &json!({"path": format!("{extra}/e.txt")})),
        call("c3", "write", &json!({"path": "out.txt", "content": "x"})),
        Reply::text("done"),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--json", "--config", &config, "--add-dir", &extra],
            "try",
        )
        .await?;
    for (call, why) in [
        (1, "a read of the work folder by its relative path"),
        (2, "a read of the added folder"),
    ] {
        assert!(
            tool_result(&server, call)?.contains("denied_by_rule"),
            "{why}: {}",
            tool_result(&server, call)?
        );
    }
    assert!(
        rig.work().join("out.txt").exists(),
        "the allow rule still allows a write in the work folder: {}",
        ran.stderr
    );
    let work = real(&rig.work())?;
    let result = objects(&ran.stdout)?
        .into_iter()
        .last()
        .ok_or("no result")?;
    assert!(
        result.to_string().contains(&format!("{work}/out.txt")),
        "with a folder added the changed list shows each path in full: {result}"
    );
    Ok(())
}

#[tokio::test]
async fn the_model_a_response_names_is_on_turn_ended_and_in_the_journal_and_another_than_asked_is_said_once()
-> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::builder(Profile::Slot)
        .answers_as("swapped-model")
        .replies([
            Reply::Answer(Answer::text("").with_call(ToolCallReply::new("c1", "list", "{}"))),
            Reply::text("done"),
        ])
        .start()
        .await?;
    let ran = rig.run(&server.url(), &["--json"], "look").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let lines = objects(&ran.stdout)?;
    let ended: Vec<&Value> = lines
        .iter()
        .filter(|line| line["event"] == "turn_ended")
        .collect();
    assert_eq!(ended.len(), 2, "two turns");
    assert!(
        ended.iter().all(|line| line["model"] == "swapped-model"),
        "each turn_ended names the model the response named: {ended:?}"
    );
    let said: Vec<&str> = ran
        .stderr
        .lines()
        .filter(|line| line.starts_with("model_served_differs: "))
        .collect();
    assert_eq!(said.len(), 1, "said once for the session: {}", ran.stderr);
    assert!(
        said[0].contains("answered as swapped-model, not the tongs-fake that was asked for"),
        "{}",
        said[0]
    );
    let entries = journal_entries(&rig)?;
    let assistants: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["kind"] == "assistant")
        .collect();
    assert!(
        assistants.len() == 2
            && assistants
                .iter()
                .all(|entry| entry["model"] == "swapped-model"),
        "the journal's assistant entries name it: {assistants:?}"
    );
    assert_eq!(
        assistants[0]["request"]["fields"]["model"], "tongs-fake",
        "beside the model the request asked for"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_answers_as_the_model_asked_says_nothing_about_it() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("ok")]).await?;
    let ran = rig.run(&server.url(), &[], "hello").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert!(
        !ran.stderr.contains("model_served_differs"),
        "the echo of the request's own model is no difference: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn two_tools_then_the_answer_stdout_is_the_final_text_and_nothing_else() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        Reply::Answer(
            Answer::text("Looking at the file.").with_call(ToolCallReply::new(
                "c1",
                "read",
                r#"{"path":"a.txt"}"#,
            )),
        ),
        Reply::Answer(
            Answer::text("And the folder.").with_call(ToolCallReply::new("c2", "list", "{}")),
        ),
        Reply::text("a.txt holds alpha."),
    ])
    .await?;
    let ran = rig.run(&server.url(), &[], "what is in a.txt").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "a.txt holds alpha.\n", "the final text alone");
    let rows: Vec<&str> = ran.stderr.lines().collect();
    assert_eq!(
        rows.len(),
        3,
        "a row a call and the totals line: {}",
        ran.stderr
    );
    assert!(
        rows[0].starts_with("✓ read") && rows[0].contains("a.txt") && rows[0].contains("ms"),
        "{}",
        rows[0]
    );
    assert!(rows[1].starts_with("✓ list"), "{}", rows[1]);
    assert!(
        rows[2].starts_with("stop end_turn · turns 3 · tool calls 2 · refusals 0 · tokens"),
        "the summary line: {}",
        rows[2]
    );
    assert_eq!(chats(&server).len(), 3, "one request a turn");
    assert!(
        tool_result(&server, 1)?.contains("alpha"),
        "{}",
        tool_result(&server, 1)?
    );
    Ok(())
}

#[tokio::test]
async fn json_is_one_object_a_line_request_calls_results_answer_and_a_last_result() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "read", &json!({"path": "a.txt"})),
        Reply::text("alpha."),
    ])
    .await?;
    let ran = rig.run(&server.url(), &["--json"], "read a.txt").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(ran.stderr, "", "--json leaves stderr empty on a clean run");
    let lines = objects(&ran.stdout)?;
    assert_eq!(
        lines.first().map(|line| &line["event"]),
        Some(&json!("session")),
        "the session line first"
    );
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["event"], "result", "the result last");
    assert_eq!(
        kinds(&lines)
            .iter()
            .filter(|kind| **kind == "result")
            .count(),
        1,
        "one result"
    );
    let started = position(&lines, "turn_started", 0)?;
    let planned = position(&lines, "call_planned", started)?;
    let finished = position(&lines, "call_finished", planned)?;
    let second = position(&lines, "turn_started", finished)?;
    let text = position(&lines, "text_delta", second)?;
    let ended = position(&lines, "run_ended", text)?;
    assert_eq!(
        ended + 1,
        lines.len() - 1,
        "the run's end, then the result: {:?}",
        kinds(&lines)
    );
    assert_eq!(result["stop"], "end_turn");
    assert_eq!(result["exit"], "ok");
    assert_eq!(result["code"], 0);
    assert_eq!(result["text"], "alpha.");
    assert_eq!(result["turns"], 2);
    assert_eq!(result["tool_calls"], 1);
    assert_eq!(result["refusals"]["total"], 0);
    // RE-PIN(2026-12-16): the default is 500 turns (the harness's `Limits`, measured on the leaderboard's rows); it was 100.
    assert_eq!(
        result["bounds"]["max_turns"], 500,
        "the default bound is reported"
    );
    assert_eq!(result["bounds"]["timeout_seconds"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn quiet_is_the_final_text_alone_and_json_with_quiet_is_refused_by_name() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "list", &json!({})),
        Reply::text("two files."),
    ])
    .await?;
    let ran = rig.run(&server.url(), &["--quiet"], "list").await?;
    assert_eq!(
        (ran.code, ran.stdout.as_str(), ran.stderr.as_str()),
        (Some(OK), "two files.\n", "")
    );
    let refused = rig
        .run(&server.url(), &["--json", "--quiet"], "list")
        .await?;
    assert_eq!(refused.code, Some(64), "{}", refused.stderr);
    assert!(
        refused.stderr.contains("--json") && refused.stderr.contains("--quiet"),
        "{}",
        refused.stderr
    );
    assert_eq!(refused.stdout, "");
    Ok(())
}

#[tokio::test]
async fn a_prompt_of_dash_is_read_from_standard_input() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("ok.")]).await?;
    let ran = rig
        .run_with(&server.url(), &[], "-", Some(b"summarize the folder\n"))
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let body = first_body(&server)?;
    assert!(
        body.contains("summarize the folder"),
        "the model got the piped text: {body}"
    );
    let server = fake(vec![Reply::text("ok.")]).await?;
    rig.run_with(
        &server.url(),
        &[],
        "from the argument",
        Some(b"from the pipe"),
    )
    .await?;
    let body = first_body(&server)?;
    assert!(
        body.contains("from the argument") && !body.contains("from the pipe"),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn under_ask_a_write_is_refused_by_name_and_the_model_reads_the_refusal_in_its_next_request()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "out.txt", "content": "x"})),
        Reply::text("I could not write it."),
    ])
    .await?;
    let ran = rig.run(&server.url(), &[], "write out.txt").await?;
    assert_eq!(
        ran.code,
        Some(REFUSED),
        "a whole answer with a refused call: {}",
        ran.stderr
    );
    assert_eq!(ran.stdout, "I could not write it.\n");
    assert!(
        !rig.work().join("out.txt").exists(),
        "the refused call did not run"
    );
    let read = tool_result(&server, 1)?;
    assert!(
        read.contains("needs_approval: ")
            && read.contains("out.txt")
            && read.contains("run with --mode edits, --mode all, or an allow rule for write"),
        "the refusal the model read: {read}"
    );
    assert_eq!(chats(&server).len(), 2, "the run went on after the refusal");
    let rows: Vec<&str> = ran.stderr.lines().collect();
    assert!(
        rows[0].starts_with("⊘ write") && rows[0].contains("needs approval"),
        "{}",
        rows[0]
    );
    assert!(
        rows.last()
            .is_some_and(|line| line.contains("refusals 1 (needs_approval 1)")),
        "the summary counts it: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn under_edits_a_write_runs_and_a_command_is_refused_with_the_rule_that_would_allow_it()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call(
            "c1",
            "write",
            &json!({"path": "out.txt", "content": "written"}),
        ),
        call("c2", "shell", &json!({"command": "echo hi > shell.txt"})),
        Reply::text("done."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--mode", "edits"], "do both")
        .await?;
    assert_eq!(ran.code, Some(REFUSED), "stderr: {}", ran.stderr);
    assert_eq!(
        fs::read_to_string(rig.work().join("out.txt"))?,
        "written",
        "the write ran"
    );
    assert!(
        !rig.work().join("shell.txt").exists(),
        "the command did not run"
    );
    let read = tool_result(&server, 2)?;
    assert!(
        read.contains("needs_approval: ")
            && read.contains("echo hi > shell.txt")
            && read.ends_with("run with --mode all"),
        "a command with a redirection has no allow rule to offer, and edits does not cover it: {read}"
    );
    Ok(())
}

#[tokio::test]
async fn under_all_both_run_and_nothing_is_refused() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call(
            "c1",
            "write",
            &json!({"path": "out.txt", "content": "written"}),
        ),
        call("c2", "shell", &json!({"command": "echo hi > shell.txt"})),
        Reply::text("done."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--mode", "all"], "do both")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(fs::read_to_string(rig.work().join("out.txt"))?, "written");
    assert_eq!(fs::read_to_string(rig.work().join("shell.txt"))?, "hi\n");
    assert!(ran.stderr.contains("refusals 0"), "{}", ran.stderr);
    Ok(())
}

#[tokio::test]
async fn a_protected_path_is_refused_under_edits_and_names_the_place() -> Res<()> {
    let rig = Rig::new()?;
    fs::create_dir(rig.work().join(".git"))?;
    let server = fake(vec![
        call(
            "c1",
            "write",
            &json!({"path": ".git/hook.txt", "content": "x"}),
        ),
        Reply::text("could not."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--mode", "edits"], "write into .git")
        .await?;
    assert_eq!(ran.code, Some(REFUSED), "stderr: {}", ran.stderr);
    assert!(
        !rig.work().join(".git").join("hook.txt").exists(),
        "the protected write did not run"
    );
    let read = tool_result(&server, 1)?;
    assert!(
        read.contains("(protected: .git)") && read.ends_with("run with --mode all"),
        "edits does not cover a protected place, and no rule can: {read}"
    );
    Ok(())
}

#[tokio::test]
async fn plan_refuses_a_write_as_the_chat_does_and_a_deny_rule_by_its_name_and_both_count()
-> Res<()> {
    let rig = Rig::new()?;
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({"permissions": {"deny": ["read"]}}).to_string(),
    )?;
    let config = config.display().to_string();
    let server = fake(vec![
        call("c1", "write", &json!({"path": "out.txt", "content": "x"})),
        call("c2", "read", &json!({"path": "a.txt"})),
        Reply::text("neither."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "plan", "--config", &config],
            "try",
        )
        .await?;
    assert_eq!(ran.code, Some(REFUSED), "stderr: {}", ran.stderr);
    assert!(!rig.work().join("out.txt").exists());
    assert!(
        tool_result(&server, 1)?.contains("plan_mode"),
        "{}",
        tool_result(&server, 1)?
    );
    assert!(
        tool_result(&server, 2)?.contains("denied_by_rule"),
        "{}",
        tool_result(&server, 2)?
    );
    assert!(
        ran.stderr
            .contains("refusals 2 (denied_by_rule 1, plan_mode 1)"),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_check_row_of_the_config_file_runs_on_a_write_and_its_finding_reaches_the_model_and_the_journal()
-> Res<()> {
    let rig = Rig::new()?;
    let checker = rig.tmp.path().join("check.sh");
    fs::write(
        &checker,
        "#!/bin/sh\nprintf '%s:3: boom here\\n' \"$1\"\nexit 1\n",
    )?;
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({"checks": {"zz": ["sh", checker.display().to_string()]}}).to_string(),
    )?;
    let config = config.display().to_string();
    let server = fake(vec![
        call(
            "c1",
            "write",
            &json!({"path": "x.zz", "content": "one\ntwo\nthree\n"}),
        ),
        call(
            "c2",
            "write",
            &json!({"path": "y.txt", "content": "nothing reads this kind\n"}),
        ),
        Reply::text("done."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "edits", "--config", &config, "--json"],
            "write them",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        tool_result(&server, 1)?,
        "created x.zz (14 bytes)\nnote: check x.zz (sh): 1 new\nx.zz:3: boom here\n    three",
        "the finding of the row's command, with the line's own text"
    );
    assert_eq!(
        tool_result(&server, 2)?,
        "created y.txt (24 bytes)",
        "a kind no row and no scan reads says nothing, and the result is what it always was"
    );
    let entries = journal_entries(&rig)?;
    let with_record: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["kind"] == "tool" && entry.get("check").is_some())
        .collect();
    assert_eq!(with_record.len(), 1, "one call was checked: {entries:?}");
    let record = &with_record[0]["check"];
    assert_eq!(
        (&record["path"], &record["by"], &record["concluded"]),
        (&json!("x.zz"), &json!({"parser": "sh"}), &json!("found")),
        "the record names the file, who read it and what it found"
    );
    assert_eq!((&record["open"], &record["new"]), (&json!(1), &json!(1)));
    Ok(())
}

#[tokio::test]
async fn an_allow_rule_of_the_config_file_lets_the_exact_command_run_under_ask() -> Res<()> {
    let rig = Rig::new()?;
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({"permissions": {"allow": ["shell(printf ok)"]}}).to_string(),
    )?;
    let config = config.display().to_string();
    let server = fake(vec![
        call("c1", "shell", &json!({"command": "printf ok"})),
        Reply::text("ran."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--config", &config], "run it")
        .await?;
    assert_eq!(
        ran.code,
        Some(OK),
        "the rule is the chat's rule, so it runs: {}",
        ran.stderr
    );
    assert!(
        tool_result(&server, 1)?.contains("ok"),
        "{}",
        tool_result(&server, 1)?
    );
    Ok(())
}

fn nothing() -> Reply {
    Reply::Answer(Answer::text("").with_reasoning("a long plan, and no answer"))
}

#[tokio::test]
async fn an_empty_answer_is_asked_again_once_said_in_one_line_and_the_run_ends_ok() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        nothing(),
        call("c1", "read", &json!({"path": "a.txt"})),
        Reply::text("alpha."),
    ])
    .await?;
    let ran = rig.run(&server.url(), &[], "read a.txt").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(chats(&server).len(), 3, "each attempt is a request");
    let said: Vec<&str> = ran
        .stderr
        .lines()
        .filter(|line| line.starts_with("empty_answer: "))
        .collect();
    assert_eq!(
        said,
        ["empty_answer: the model answered with no text and no call — tongs asks it once more"],
        "one line says it happened: {}",
        ran.stderr
    );
    let second: Value = serde_json::from_str(&chats(&server)[1].body)?;
    let messages = second["messages"].as_array().ok_or("no messages")?;
    let last = messages.last().ok_or("no messages")?;
    assert!(
        last["content"]
            .as_str()
            .is_some_and(|text| text.contains("your last answer held neither text nor a tool call"))
            && !chats(&server)[1].body.contains("a long plan"),
        "the re-ask carries the note and nothing of the empty answer: {last}"
    );
    Ok(())
}

#[tokio::test]
async fn a_long_thought_goes_back_only_when_the_configs_window_holds_it_with_compaction_off()
-> Res<()> {
    let thought = "a long plan; ".repeat(1_400);
    for (context, kept) in [(10_000, false), (1_000_000, true)] {
        let rig = Rig::new()?;
        let server = fake(vec![
            Reply::Answer(Answer::text("").with_reasoning(thought.as_str())),
            Reply::text("alpha."),
        ])
        .await?;
        let config = rig.tmp.path().join("config.json");
        fs::write(
            &config,
            json!({"default": "fake", "engines": {"fake": {"endpoint": server.url(), "context": context, "compact_at": "off"}}})
                .to_string(),
        )?;
        let ran = rig.run_engine(&config, &[], "say it").await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        assert_eq!(
            chats(&server)[1].body.contains(&thought),
            kept,
            "a window of {context}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_script_and_a_p_run_keep_a_long_thought_only_when_the_configs_window_holds_it() -> Res<()>
{
    let thought = "a long plan; ".repeat(1_400);
    for (context, flag, kept) in [
        (10_000, "--script", false),
        (1_000_000, "--script", true),
        (10_000, "-p", false),
        (1_000_000, "-p", true),
    ] {
        let rig = Rig::new()?;
        let server = fake(vec![
            Reply::Answer(Answer::text("").with_reasoning(thought.as_str())),
            Reply::text("alpha."),
        ])
        .await?;
        let config = rig.tmp.path().join("config.json");
        fs::write(
            &config,
            json!({"default": "fake", "engines": {"fake": {"endpoint": server.url(), "context": context}}})
                .to_string(),
        )?;
        let script = rig.tmp.path().join("script.txt");
        fs::write(&script, "user say it\n")?;
        let (state, config) = (rig.state(), config.display().to_string());
        let script = script.display().to_string();
        let source = if flag == "-p" { "say it" } else { &script };
        let words = [
            "run",
            "--state-dir",
            &state,
            "--config",
            &config,
            flag,
            source,
        ];
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let ran = tongs_with(DEADLINE, &args, &[], Setup::default()).await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        assert_eq!(
            chats(&server).len(),
            2,
            "{flag}: asked again once, never compacted"
        );
        assert_eq!(
            chats(&server)[1].body.contains(&thought),
            kept,
            "{flag} with a window of {context}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn json_says_an_empty_answer_in_its_turn_end_and_its_note_and_counts_each_attempt() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(vec![nothing(), Reply::text("alpha.")]).await?;
    let ran = rig.run(&server.url(), &["--json"], "say it").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(ran.stderr, "", "--json leaves stderr empty on a clean run");
    let lines = objects(&ran.stdout)?;
    let ends: Vec<&Value> = lines
        .iter()
        .filter(|line| line["event"] == "turn_ended")
        .map(|line| &line["end"])
        .collect();
    assert_eq!(ends, [&json!("empty:asked"), &json!("stop")]);
    let noted = lines
        .iter()
        .find(|line| line["event"] == "noted" && line["note"] == "empty")
        .ok_or("no noted event of the empty kind")?;
    assert!(
        noted["text"]
            .as_str()
            .is_some_and(|text| text.contains("neither text nor a tool call")),
        "{noted}"
    );
    let first_turn = position(&lines, "turn_ended", 0)?;
    let at_note = lines
        .iter()
        .position(|line| line["event"] == "noted" && line["note"] == "empty")
        .ok_or("no note")?;
    let second_turn = position(&lines, "turn_started", first_turn)?;
    assert!(
        first_turn < at_note && at_note < second_turn,
        "the attempt ends, the note says what is asked, the second request begins: {:?}",
        kinds(&lines)
    );
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["stop"], "end_turn");
    assert_eq!(result["turns"], 2, "each attempt is a turn of the run");
    assert_eq!(result["text"], "alpha.");
    Ok(())
}

#[tokio::test]
async fn two_empty_answers_in_a_turn_are_exit_79_and_the_refusal_says_it_was_asked_again() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(vec![nothing(), nothing(), Reply::text("never asked")]).await?;
    let ran = rig.run(&server.url(), &["--json"], "say it").await?;
    assert_eq!(ran.code, Some(INCOMPLETE), "stderr: {}", ran.stderr);
    assert_eq!(chats(&server).len(), 2, "asked once more and no more");
    assert!(
        ran.stderr.contains("incomplete_answer: ")
            && ran
                .stderr
                .contains("again with no text when tongs asked it once more")
            && ran.stderr.contains(" — "),
        "the named refusal on stderr says it was asked again: {}",
        ran.stderr
    );
    let lines = objects(&ran.stdout)?;
    let ends: Vec<&Value> = lines
        .iter()
        .filter(|line| line["event"] == "turn_ended")
        .map(|line| &line["end"])
        .collect();
    assert_eq!(ends, [&json!("empty:asked"), &json!("empty:twice")]);
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["exit"], "incomplete");
    assert_eq!(result["turns"], 2);
    Ok(())
}

#[tokio::test]
async fn max_turns_stops_the_run_by_name_with_its_exit_and_the_result_says_what_bound_it() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "read", &json!({"path": "a.txt"})),
        call("c2", "read", &json!({"path": "b.txt"})),
        Reply::text("Read a.txt and b.txt; c.txt is left."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--max-turns", "2", "--json"],
            "read them all",
        )
        .await?;
    assert_eq!(ran.code, Some(INCOMPLETE), "stderr: {}", ran.stderr);
    assert_eq!(
        chats(&server).len(),
        3,
        "two turns, then the one more request of the last turn"
    );
    assert!(
        ran.stderr.contains("incomplete_answer: ")
            && ran.stderr.contains("turn_limit")
            && ran.stderr.contains("--max-turns"),
        "the named refusal on stderr: {}",
        ran.stderr
    );
    let lines = objects(&ran.stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["event"], "result");
    assert_eq!(result["stop"], "turn_limit");
    assert_eq!(result["exit"], "incomplete");
    assert_eq!(result["bounds"]["max_turns"], 2);
    assert_eq!(
        result["turns"], 3,
        "the last turn's request is counted: N + 1"
    );
    assert_eq!(
        result["text"], "Read a.txt and b.txt; c.txt is left.",
        "the answer of the last turn is the run's last message"
    );
    Ok(())
}

#[tokio::test]
async fn the_file_s_max_turns_bounds_the_run_as_the_flag_does_and_the_flag_wins() -> Res<()> {
    let replies = || {
        vec![
            call("c1", "read", &json!({"path": "a.txt"})),
            call("c2", "read", &json!({"path": "b.txt"})),
            Reply::text("Read a.txt and b.txt; c.txt is left."),
        ]
    };
    let by_flag = {
        let rig = Rig::new()?;
        let server = fake(replies()).await?;
        let ran = rig
            .run(
                &server.url(),
                &["--max-turns", "2", "--json"],
                "read them all",
            )
            .await?;
        (ran, chats(&server).len())
    };
    for (text, flags) in [
        (r#"{"max_turns": 2}"#, vec!["--json"]),
        (r#"{"max_turns": 50}"#, vec!["--max-turns", "2", "--json"]),
    ] {
        let rig = Rig::new()?;
        let server = fake(replies()).await?;
        let config = rig.tmp.path().join("config.json");
        fs::write(&config, text)?;
        let file = config.display().to_string();
        let mut words = vec!["--config", file.as_str()];
        words.extend_from_slice(&flags);
        let ran = rig.run(&server.url(), &words, "read them all").await?;
        assert_eq!(
            ran.code,
            Some(INCOMPLETE),
            "{text} {flags:?}: {}",
            ran.stderr
        );
        let lines = objects(&ran.stdout)?;
        let result = lines.last().ok_or("no lines")?;
        assert_eq!(
            (
                &result["stop"],
                &result["bounds"]["max_turns"],
                &result["turns"]
            ),
            (&json!("turn_limit"), &json!(2), &json!(3)),
            "{text} {flags:?}"
        );
        assert_eq!(
            chats(&server).len(),
            by_flag.1,
            "{text} {flags:?}: as many requests as the flag's run"
        );
        assert_eq!(
            result["text"],
            objects(&by_flag.0.stdout)?.last().ok_or("no lines")?["text"],
            "{text} {flags:?}: the same answer"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_choice_of_show_and_the_bounds_of_the_run_change_no_request_byte() -> Res<()> {
    let rig = Rig::new()?;
    let body_under = |extra: &'static str| {
        let rig = &rig;
        async move {
            let server = fake(vec![Reply::text("Done.")]).await?;
            let config = rig.tmp.path().join("config.json");
            fs::write(
                &config,
                format!(
                    r#"{{"default": "fake", "engines": {{"fake": {{"endpoint": "{}"}}}}{extra}}}"#,
                    server.url()
                ),
            )?;
            let ran = rig.run_engine(&config, &["--json"], "say done").await?;
            assert_eq!(ran.code, Some(OK), "{extra}: {}", ran.stderr);
            first_body(&server)
        }
    };
    let plain = body_under("").await?;
    let chosen = body_under(
        r#", "max_turns": 7, "show": {"speed": "off", "meter": false, "thinking": false, "notes": false, "splash": false}"#,
    )
    .await?;
    assert_eq!(
        chosen, plain,
        "no key of show, and no turn bound of the run, is in a request"
    );
    let timed = body_under(r#", "timeout": 600"#).await?;
    let opening = r#""role":"user","content":""#;
    let start = start_note_in(&timed, "10 minutes");
    assert_eq!(
        timed,
        plain.replacen(opening, &format!("{opening}{start}\\n\\n"), 1),
        "a timeout adds the start note ahead of the first message and changes no other byte of the request"
    );
    Ok(())
}

#[tokio::test]
async fn the_file_s_timeout_ends_the_run_as_the_flag_does() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![call("c1", "shell", &sleeper())]).await?;
    let config = rig.tmp.path().join("config.json");
    fs::write(&config, r#"{"timeout": 2}"#)?;
    let file = config.display().to_string();
    let ran = rig
        .run(
            &server.url(),
            &["--config", &file, "--mode", "all", "--json"],
            "sleep",
        )
        .await?;
    assert_eq!(ran.code, Some(TIMED_OUT), "stderr: {}", ran.stderr);
    gone(&rig.work().join("sh.pid"))?;
    gone(&rig.work().join("child.pid"))?;
    let lines = objects(&ran.stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(
        (
            &result["cause"],
            &result["exit"],
            &result["bounds"]["timeout_seconds"]
        ),
        (&json!("timeout"), &json!("timed_out"), &json!(2))
    );
    Ok(())
}

#[tokio::test]
async fn timeout_ends_a_sleeping_command_and_its_process_group_and_the_session_reopens() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(vec![call("c1", "shell", &sleeper())]).await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--timeout", "2", "--json"],
            "sleep",
        )
        .await?;
    assert_eq!(ran.code, Some(TIMED_OUT), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("timed_out: ") && ran.stderr.contains("--timeout 2"),
        "{}",
        ran.stderr
    );
    gone(&rig.work().join("sh.pid"))?;
    gone(&rig.work().join("child.pid"))?;
    let lines = objects(&ran.stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(
        (&result["cause"], &result["exit"], &result["code"]),
        (&json!("timeout"), &json!("timed_out"), &json!(81))
    );
    assert_eq!(result["bounds"]["timeout_seconds"], 2);
    let id = lines[0]["session"]
        .as_str()
        .ok_or("no session id")?
        .to_owned();
    let again = fake(vec![Reply::text("back.")]).await?;
    let ran = rig
        .run(&again.url(), &["--session", &id], "are you there")
        .await?;
    assert_eq!(ran.code, Some(OK), "the session reopens: {}", ran.stderr);
    let body = first_body(&again)?;
    assert!(
        body.contains("sleep") && body.contains("are you there"),
        "the old prompt and the new one: {body}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_in_the_middle_of_a_tool_leaves_no_child_and_a_journal_that_reopens() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![call("c1", "shell", &sleeper())]).await?;
    let child = rig.spawn(&server.url(), &["--mode", "all", "--json"], "sleep")?;
    let tongs = Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
    let (shell, grandchild) = (rig.work().join("sh.pid"), rig.work().join("child.pid"));
    pid_in(&shell)?;
    pid_in(&grandchild)?;
    kill_process(tongs, Signal::TERM)?;
    let out = timeout(DEADLINE, child.wait_with_output()).await??;
    assert_eq!(
        out.status.code(),
        Some(TERMINATED),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    gone(&shell)?;
    gone(&grandchild)?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let lines = objects(&stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(
        (&result["cause"], &result["exit"]),
        (&json!("signal"), &json!("terminated"))
    );
    let id = lines[0]["session"]
        .as_str()
        .ok_or("no session id")?
        .to_owned();
    let again = fake(vec![Reply::text("back.")]).await?;
    let ran = rig
        .run(&again.url(), &["--session", &id], "still there")
        .await?;
    assert_eq!(ran.code, Some(OK), "the journal reopens: {}", ran.stderr);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_in_a_hook_at_the_end_of_a_run_ends_the_hook_and_keeps_the_result() -> Res<()> {
    for place in ["session_end", "notify"] {
        let rig = Rig::new()?;
        let pid = rig.work().join("sh.pid");
        let hook = format!("echo $$ > {}; sleep 40", pid.display());
        let hooks = json!({"hooks": {place: [
            {"name": "slow", "command": ["/bin/sh", "-c", hook], "timeout": 45}
        ]}});
        let config = rig.work().join("hooks.json");
        std::fs::write(&config, hooks.to_string())?;
        let config = config.to_str().ok_or("a path that is not text")?;
        let server = fake(vec![Reply::text("the whole answer")]).await?;
        let child = rig.spawn(&server.url(), &["--config", config, "--json"], "go")?;
        let tongs =
            Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
        pid_in(&pid)?;
        kill_process(tongs, Signal::TERM)?;
        let out = timeout(DEADLINE, child.wait_with_output()).await??;
        gone(&pid)?;
        let lines = objects(&String::from_utf8_lossy(&out.stdout))?;
        let result = lines.last().ok_or("no lines")?;
        assert_eq!(
            (&result["exit"], &result["text"], out.status.code()),
            (&json!("ok"), &json!("the whole answer"), Some(OK)),
            "{place}: the run had ended well"
        );
        let told = String::from_utf8_lossy(&out.stderr);
        assert!(
            told.contains("was cut short, and the result stands"),
            "{place}: {told}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_stopped_in_its_hook_is_said_not_to_be_in_the_session() -> Res<()> {
    for place in ["user_prompt", "session_start"] {
        let rig = Rig::new()?;
        let pid = rig.work().join("sh.pid");
        let hook = format!("echo $$ > {}; sleep 40", pid.display());
        let hooks = json!({"hooks": {place: [
            {"name": "slow", "command": ["/bin/sh", "-c", hook], "timeout": 45}
        ]}});
        let config = rig.work().join("hooks.json");
        std::fs::write(&config, hooks.to_string())?;
        let config = config.to_str().ok_or("a path that is not text")?;
        let server = fake(vec![Reply::text("never asked for")]).await?;
        let child = rig.spawn(&server.url(), &["--config", config, "--json"], "go")?;
        let tongs =
            Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
        pid_in(&pid)?;
        kill_process(tongs, Signal::TERM)?;
        let out = timeout(DEADLINE, child.wait_with_output()).await??;
        gone(&pid)?;
        assert_eq!(out.status.code(), Some(TERMINATED), "{place}");
        assert!(chats(&server).is_empty(), "{place}: nothing was sent");
        let told = String::from_utf8_lossy(&out.stderr);
        assert!(
            told.contains("stopped before the prompt was in the session"),
            "{place}: {told}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_while_the_model_is_still_answering_ends_the_request_and_the_session_reopens()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::stall(Answer::text(
        "a long answer that never ends",
    ))])
    .await?;
    let child = rig.spawn(&server.url(), &["--json"], "talk")?;
    let tongs = Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
    let until = Instant::now() + GONE;
    while chats(&server).is_empty()
        || chats(&server)
            .iter()
            .all(|request| request.deltas_sent == 0)
    {
        assert!(
            Instant::now() < until,
            "the request never reached the server"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    kill_process(tongs, Signal::TERM)?;
    let out = timeout(DEADLINE, child.wait_with_output()).await??;
    assert_eq!(
        out.status.code(),
        Some(TERMINATED),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let lines = objects(&stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(
        (&result["cause"], &result["stop"]),
        (&json!("signal"), &json!("cancelled"))
    );
    let left = Instant::now() + GONE;
    while chats(&server)
        .iter()
        .all(|request| request.client_left_at.is_none())
    {
        assert!(
            Instant::now() < left,
            "the client never left the stalled request"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let id = lines[0]["session"]
        .as_str()
        .ok_or("no session id")?
        .to_owned();
    let again = fake(vec![Reply::text("back.")]).await?;
    let ran = rig
        .run(&again.url(), &["--session", &id], "still there")
        .await?;
    assert_eq!(ran.code, Some(OK), "the journal reopens: {}", ran.stderr);
    Ok(())
}

fn typed_in(server: &FakeServer) -> Res<String> {
    let body: Value = serde_json::from_str(&first_body(server)?)?;
    let messages = body["messages"].as_array().ok_or("no messages")?;
    let last = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .ok_or("no user message")?;
    Ok(last["content"].as_str().ok_or("no content")?.to_owned())
}

fn journal_entries(rig: &Rig) -> Res<Vec<Value>> {
    let mut entries = Vec::new();
    for session in fs::read_dir(rig.tmp.path().join("state").join("sessions"))? {
        let journal = session?.path().join("journal.jsonl");
        if !journal.is_file() {
            continue;
        }
        for line in fs::read_to_string(&journal)?.lines() {
            entries.push(serde_json::from_str(line)?);
        }
    }
    Ok(entries)
}

#[tokio::test]
async fn a_prompt_that_starts_with_a_bang_or_a_slash_is_plain_text_nothing_runs_and_no_engine_moves()
-> Res<()> {
    let rig = Rig::new()?;
    let prompts = [
        "!touch banged.txt",
        "/model other",
        "/mode all",
        "/compact",
        "/quit",
    ];
    let work = fs::canonicalize(rig.work())?;
    for prompt in prompts {
        let server = fake(vec![Reply::text("ok.")]).await?;
        let before = notes::utc_date()?;
        let ran = rig.run(&server.url(), &[], prompt).await?;
        let after = notes::utc_date()?;
        assert_eq!(ran.code, Some(OK), "{prompt:?}: {}", ran.stderr);
        assert_eq!(ran.stdout, "ok.\n", "{prompt:?}: the model's answer alone");
        let sent = typed_in(&server)?;
        assert!(
            notes::is_on_one_of(&notes::between(&before, &after), &sent, |day| format!(
                "{}\n\n{}\n\n{prompt}",
                notes::place(&work, day, notes::Git::Outside),
                notes::UNATTENDED
            )),
            "{prompt:?}: the model was sent the line as it was given after the notes, not a command's output or the rest of it: {sent:?}"
        );
    }
    assert!(
        !rig.work().join("banged.txt").exists(),
        "a `!` line of a prompt is not run as a command"
    );
    let entries = journal_entries(&rig)?;
    let mut typed: Vec<&str> = entries
        .iter()
        .filter(|entry| entry["kind"] == "user")
        .filter_map(|entry| entry["text"].as_str())
        .collect();
    typed.sort_unstable();
    let mut given = prompts;
    given.sort_unstable();
    assert_eq!(
        typed, given,
        "each prompt is one `user` entry of a session of its own, as it was given"
    );
    let kinds: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry["kind"].as_str())
        .filter(|kind| *kind == "command")
        .collect();
    assert!(
        kinds.is_empty(),
        "no `command` entry (a `!` line) was written: {kinds:?}"
    );
    let engines: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["kind"] == "engine")
        .map(|entry| &entry["name"])
        .collect();
    assert_eq!(
        engines,
        vec![&json!("addressed"); prompts.len()],
        "one `engine` entry a session, the address its run started on, and no move to a named engine"
    );
    Ok(())
}

fn messages_of(body: &str) -> Res<Vec<String>> {
    let top: std::collections::HashMap<&str, &serde_json::value::RawValue> =
        serde_json::from_str(body)?;
    let raw = top.get("messages").ok_or("the body has no `messages`")?;
    let each: Vec<&serde_json::value::RawValue> = serde_json::from_str(raw.get())?;
    Ok(each
        .iter()
        .map(|message| message.get().to_owned())
        .collect())
}

#[tokio::test]
async fn a_run_continued_by_c_and_by_session_extends_one_prefix_with_the_same_tools_every_request()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "read", &json!({"path": "a.txt"})),
        Reply::text("First."),
        Reply::text("Second."),
        Reply::text("Third."),
    ])
    .await?;
    let first = rig.run(&server.url(), &[], "one").await?;
    assert_eq!(first.code, Some(OK), "{}", first.stderr);
    let second = rig.run(&server.url(), &["-c"], "two").await?;
    assert_eq!(second.code, Some(OK), "{}", second.stderr);
    let third = rig.run(&server.url(), &["--continue"], "three").await?;
    assert_eq!(third.code, Some(OK), "{}", third.stderr);
    let requests = chats(&server);
    assert_eq!(requests.len(), 4);
    let each: Vec<Vec<String>> = requests
        .iter()
        .map(|r| messages_of(&r.body))
        .collect::<Res<_>>()?;
    for (at, pair) in each.windows(2).enumerate() {
        let [prev, next] = pair else { continue };
        assert!(
            next.len() > prev.len(),
            "request {} is longer than request {at}",
            at + 1
        );
        assert_eq!(
            &next[..prev.len()],
            prev.as_slice(),
            "request {} extends request {at} byte for byte",
            at + 1
        );
    }
    let tools: Vec<Value> = requests
        .iter()
        .map(|r| serde_json::from_str::<Value>(&r.body).map(|body| body["tools"].clone()))
        .collect::<Result<_, _>>()?;
    assert!(
        tools[0].is_array() && tools.iter().all(|t| *t == tools[0]),
        "one tool list in every request"
    );
    Ok(())
}

#[tokio::test]
async fn after_a_whole_answer_the_policy_compacts_as_the_chat_does_and_one_turn_is_not_yet_a_failure()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        Reply::text("First."),
        Reply::text("Second."),
        Reply::text("A summary of the talk: two turns were answered and nothing is open."),
    ])
    .await?;
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({"default": "fake", "engines": {"fake": {"endpoint": server.url(), "context": 1000, "compact_at": 1}}})
            .to_string(),
    )?;
    let first = rig.run_engine(&config, &["--json"], "one").await?;
    assert_eq!(first.code, Some(OK), "stderr: {}", first.stderr);
    let lines = objects(&first.stdout)?;
    assert_eq!(
        lines.last().ok_or("no lines")?["compaction"],
        Value::Null,
        "nothing to compact is not a failure"
    );
    assert_eq!(chats(&server).len(), 1, "no summary was asked for");
    let second = rig.run_engine(&config, &["--json", "-c"], "two").await?;
    assert_eq!(second.code, Some(OK), "stderr: {}", second.stderr);
    let lines = objects(&second.stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["compaction"]["outcome"], "done", "{result}");
    assert_eq!(
        result["text"], "Second.",
        "the answer is the run's, not the summary"
    );
    assert_eq!(
        chats(&server).len(),
        3,
        "the third request is the summary's"
    );
    assert!(
        kinds(&lines).contains(&"compacted"),
        "the compaction's event is in the stream: {:?}",
        kinds(&lines)
    );
    Ok(())
}

fn extra_body_config(
    rig: &Rig,
    url: &str,
    extra_body: Option<Value>,
    compacts: bool,
) -> Res<PathBuf> {
    let mut entry = json!({"endpoint": url, "budget_field": "reasoning.max_tokens"});
    if let Some(entry) = entry.as_object_mut() {
        if let Some(extra_body) = extra_body {
            entry.insert("extra_body".to_owned(), extra_body);
        }
        if compacts {
            entry.insert("context".to_owned(), json!(1000));
            entry.insert("compact_at".to_owned(), json!(1));
        }
    }
    let path = rig.tmp.path().join("extra.json");
    fs::write(
        &path,
        json!({"default": "r", "engines": {"r": entry}}).to_string(),
    )?;
    Ok(path)
}

const EXTRA_SENT: &str =
    r#","cache":true,"provider":{"allow_fallbacks":false,"only":["one/fp8"]},"stream":true,"#;

#[tokio::test]
async fn an_entrys_extra_body_is_in_every_request_of_a_session_in_its_journal_and_export_and_a_reopened_one_takes_the_entrys()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        Reply::text("First."),
        Reply::text("Second."),
        Reply::text("A summary of the talk: two turns were answered and nothing is open."),
        Reply::text("Third."),
        Reply::text("Fourth."),
    ])
    .await?;
    let pin = json!({"provider": {"only": ["one/fp8"], "allow_fallbacks": false}, "cache": true});
    let config = extra_body_config(&rig, &server.url(), Some(pin), true)?;
    let first = rig.run_engine(&config, &["--json"], "one").await?;
    assert_eq!(first.code, Some(OK), "stderr: {}", first.stderr);
    let id = objects(&first.stdout)?[0]["session"]
        .as_str()
        .ok_or("no session id")?
        .to_owned();
    let state = rig.state();
    for (format, at) in [("json", "/entries"), ("atif", "/steps")] {
        let words = [
            "sessions",
            "export",
            &id,
            "--state-dir",
            &state,
            "--format",
            format,
        ];
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let exported = tongs_with(DEADLINE, &args, &[], Setup::default()).await?;
        assert_eq!(exported.code, Some(OK), "{}", exported.stderr);
        let read: Value = serde_json::from_str(&exported.stdout)?;
        let answers: Vec<&Value> = read
            .pointer(at)
            .and_then(Value::as_array)
            .ok_or("no entries")?
            .iter()
            .filter(|entry| entry["kind"] == "assistant" || entry["source"] == "agent")
            .collect();
        assert!(!answers.is_empty(), "{format}: {}", exported.stdout);
        for answer in answers {
            let fields = if format == "json" {
                &answer["extra_body"]
            } else {
                &answer["extra"]["extra_body"]
            };
            assert_eq!(
                fields["provider"]["only"],
                json!(["one/fp8"]),
                "{format}: an answer says which fields its request had: {answer}"
            );
        }
    }

    let second = rig.run_engine(&config, &["--json", "-c"], "two").await?;
    assert_eq!(second.code, Some(OK), "stderr: {}", second.stderr);
    let sent = chats(&server);
    assert_eq!(sent.len(), 3, "two turns and the summary of a compaction");
    for (at, budget) in [(0, 4096), (1, 4096), (2, 1024)] {
        let want = format!(r#","reasoning":{{"max_tokens":{budget}}}{EXTRA_SENT}"#);
        assert!(
            sent[at].body.contains(&want),
            "request {at} has the nested budget, then the entry's fields in the order of their names, then `stream`: {}",
            sent[at].body
        );
    }

    let journal = fs::read_to_string(
        rig.tmp
            .path()
            .join("state")
            .join("sessions")
            .join(&id)
            .join("journal.jsonl"),
    )?;
    assert_eq!(
        journal
            .matches(
                r#""extra":{"cache":true,"provider":{"allow_fallbacks":false,"only":["one/fp8"]}}"#
            )
            .count(),
        2,
        "each answer's entry records the fields its request had: {journal}"
    );
    let moved = json!({"provider": {"only": ["two/fp8"]}});
    let config = extra_body_config(&rig, &server.url(), Some(moved), false)?;
    let third = rig
        .run_engine(&config, &["--session", &id], "three")
        .await?;
    assert_eq!(third.code, Some(OK), "stderr: {}", third.stderr);
    let config = extra_body_config(&rig, &server.url(), None, false)?;
    let fourth = rig.run_engine(&config, &["--session", &id], "four").await?;
    assert_eq!(fourth.code, Some(OK), "stderr: {}", fourth.stderr);
    let later: Vec<Value> = chats(&server)
        .iter()
        .skip(3)
        .map(|chat| serde_json::from_str(&chat.body))
        .collect::<Result<_, _>>()?;
    let [third, fourth] = later.as_slice() else {
        return Err(format!("two more turns, not {}", later.len()).into());
    };
    assert_eq!(
        (&third["provider"], &third["cache"]),
        (&json!({"only": ["two/fp8"]}), &Value::Null),
        "a reopened session sends the fields of the entry as it is now, not the ones its last request had"
    );
    assert_eq!(
        (&fourth["provider"], &fourth["reasoning"]["max_tokens"]),
        (&Value::Null, &json!(4096)),
        "and none where the entry names none any more"
    );
    Ok(())
}

fn fake_mcp() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/mcp/fake-server.sh")
        .display()
        .to_string()
}

fn mcp_config(dir: &Path) -> Res<String> {
    let log = dir.join("fake.log").display().to_string();
    let path = dir.join("mcp-config.json");
    fs::write(
        &path,
        json!({"mcpServers": {"fake": {"command": "/bin/sh", "args": [fake_mcp(), log], "env": {"FAKE_START": "grandchild"}}}}).to_string(),
    )?;
    Ok(path.display().to_string())
}

// RE-PIN(2026-12-11): Fails unless the process whose pid `file` holds is gone at this very moment. Only for the server
// itself, the run's own child: the run waited for it, so nothing is left for anyone to reap after the run is over. Not
// for a process the server started. That one is init's child, never the run's: what the run's shutdown sees of it is
// the end of the output it shares with the server, which it closes as it exits, a moment before the kernel has finished
// the process and init has reaped it. A look at that very moment finds it still there now and then under load (a
// process with no file left that is finishing its exit, or one that init has not reaped yet), so its end is waited for
// with [`gone`], which is bounded. ( Both checks were this one, and the helper's failed now and then under load; a
// helper the run did not end is still running when `gone`'s bound passes, since the fake's helper sleeps longer than
// the bound.)
fn reaped_by_the_run(file: &Path) -> Res<()> {
    let pid = pid_in(file)?;
    match test_kill_process(pid) {
        Err(_) => Ok(()),
        Ok(()) => Err(format!(
            "the process in {} ({pid:?}) outlived the run, though the run waited for it",
            file.display()
        )
        .into()),
    }
}

fn logged_calls(dir: &Path, tool: &str) -> usize {
    let log = fs::read_to_string(dir.join("fake.log")).unwrap_or_default();
    let wanted = format!("\"name\":\"{tool}\"");
    log.lines()
        .filter(|line| line.contains("\"method\":\"tools/call\"") && line.contains(&wanted))
        .count()
}

#[tokio::test]
async fn an_mcp_tool_call_works_and_the_server_is_ended_gracefully_when_the_run_is_over() -> Res<()>
{
    let rig = Rig::new()?;
    let config = mcp_config(rig.tmp.path())?;
    let server = fake(vec![
        call("c1", "mcp__fake__echo", &json!({"x": 1})),
        Reply::text("echoed."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--config", &config],
            "echo",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        logged_calls(rig.tmp.path(), "echo"),
        1,
        "the server got the call"
    );
    assert!(
        tool_result(&server, 1)?.contains("echo ok"),
        "{}",
        tool_result(&server, 1)?
    );
    assert!(
        ran.stderr
            .lines()
            .any(|line| line.contains("✓ fake · echo x: 1")),
        "its row: {}",
        ran.stderr
    );
    assert!(
        rig.tmp.path().join("fake.log.eof").exists(),
        "the server was asked to end by the end of its input, not killed"
    );
    reaped_by_the_run(&rig.tmp.path().join("fake.log.pid"))?;
    gone(&rig.tmp.path().join("fake.log.child"))?;
    let server = fake(vec![
        call("c1", "mcp__fake__echo", &json!({})),
        Reply::text("no."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--config", &config], "echo")
        .await?;
    assert_eq!(ran.code, Some(REFUSED), "stderr: {}", ran.stderr);
    assert!(
        tool_result(&server, 1)?.contains("an allow rule for mcp__fake__echo"),
        "{}",
        tool_result(&server, 1)?
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_while_an_mcp_call_is_waiting_leaves_no_server_behind() -> Res<()> {
    let rig = Rig::new()?;
    let config = mcp_config(rig.tmp.path())?;
    let server = fake(vec![call("c1", "mcp__fake__slow", &json!({}))]).await?;
    let child = rig.spawn(
        &server.url(),
        &["--mode", "all", "--config", &config],
        "wait",
    )?;
    let tongs = Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
    let pid = rig.tmp.path().join("fake.log.pid");
    pid_in(&pid)?;
    while logged_calls(rig.tmp.path(), "slow") == 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    kill_process(tongs, Signal::TERM)?;
    let out = timeout(DEADLINE, child.wait_with_output()).await??;
    assert_eq!(
        out.status.code(),
        Some(TERMINATED),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    reaped_by_the_run(&pid)?;
    gone(&rig.tmp.path().join("fake.log.child"))?;
    Ok(())
}

fn partial_line(stderr: &str) -> Option<&str> {
    stderr
        .lines()
        .find(|line| line.starts_with("tongs: partial_result: "))
}

fn changed_of(ran: &Ran) -> Res<Value> {
    let lines = objects(&ran.stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["event"], "result", "the last line is the result");
    Ok(result["changed"].clone())
}

fn two_changes_then_text() -> Vec<Reply> {
    vec![
        call("c1", "write", &json!({"path": "out.txt", "content": "x\n"})),
        call(
            "c2",
            "edit",
            &json!({"path": "a.txt", "old_text": "alpha", "new_text": "ALPHA"}),
        ),
        Reply::text("never reached."),
    ]
}

#[tokio::test]
async fn a_run_stopped_by_max_turns_says_what_it_wrote_and_edited_and_its_exit_is_unchanged()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(two_changes_then_text()).await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "edits", "--max-turns", "2"],
            "change things",
        )
        .await?;
    assert_eq!(ran.code, Some(INCOMPLETE), "stderr: {}", ran.stderr);
    let line = partial_line(&ran.stderr).ok_or_else(|| format!("no line: {}", ran.stderr))?;
    for part in ["wrote out.txt", "edited a.txt"] {
        assert!(line.contains(part), "{part:?} is in the line: {line}");
    }
    assert!(
        line.contains(" — "),
        "the refusal grammar, with a next step: {line}"
    );
    assert_eq!(fs::read_to_string(rig.work().join("out.txt"))?, "x\n");
    let last = ran.stderr.lines().last().ok_or("no stderr")?;
    assert!(
        last.starts_with("stop turn_limit"),
        "the summary line is still the last line: {last}"
    );
    Ok(())
}

#[tokio::test]
async fn the_json_result_of_a_cut_run_lists_what_changed_and_a_whole_run_has_the_key_too() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(two_changes_then_text()).await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "edits", "--max-turns", "2", "--json"],
            "change things",
        )
        .await?;
    assert_eq!(ran.code, Some(INCOMPLETE), "stderr: {}", ran.stderr);
    assert_eq!(
        changed_of(&ran)?,
        json!({
            "written": ["out.txt"],
            "edited": ["a.txt"],
            "interrupted": [],
            "unlisted": 0,
        })
    );
    assert!(
        partial_line(&ran.stderr).is_none(),
        "with --json the object says it and standard error holds refusals only: {}",
        ran.stderr
    );
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "out.txt", "content": "x"})),
        Reply::text("done."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--mode", "edits", "--json"], "write it")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(changed_of(&ran)?["written"], json!(["out.txt"]));
    let plain = rig
        .run(&fake(vec![Reply::text("fine.")]).await?.url(), &[], "hi")
        .await?;
    assert_eq!(plain.code, Some(OK));
    assert!(
        partial_line(&plain.stderr).is_none(),
        "a whole answer with nothing refused says nothing of a partial result: {}",
        plain.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_timeout_in_a_shell_call_says_what_was_written_and_that_the_command_s_changes_are_not_listed()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "out.txt", "content": "x"})),
        call("c2", "shell", &sleeper()),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--timeout", "2", "--json"],
            "write then sleep",
        )
        .await?;
    assert_eq!(ran.code, Some(TIMED_OUT), "stderr: {}", ran.stderr);
    let changed = changed_of(&ran)?;
    assert_eq!(
        (&changed["written"], &changed["unlisted"]),
        (&json!(["out.txt"]), &json!(1)),
        "the write is listed and the cut-off command is counted, not listed: {changed}"
    );
    gone(&rig.work().join("sh.pid"))?;
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "out.txt", "content": "x"})),
        call("c2", "shell", &sleeper()),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--timeout", "2"],
            "write then sleep",
        )
        .await?;
    assert_eq!(ran.code, Some(TIMED_OUT), "stderr: {}", ran.stderr);
    let line = partial_line(&ran.stderr).ok_or_else(|| format!("no line: {}", ran.stderr))?;
    assert!(
        line.contains("wrote out.txt") && line.contains("1 call whose changes are not listed"),
        "{line}"
    );
    gone(&rig.work().join("sh.pid"))?;
    Ok(())
}

#[tokio::test]
async fn a_refusal_in_ask_mode_says_the_run_changed_no_file() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "out.txt", "content": "x"})),
        Reply::text("I could not write it."),
    ])
    .await?;
    let ran = rig.run(&server.url(), &[], "write out.txt").await?;
    assert_eq!(ran.code, Some(REFUSED), "stderr: {}", ran.stderr);
    let line = partial_line(&ran.stderr).ok_or_else(|| format!("no line: {}", ran.stderr))?;
    assert!(
        line.contains("wrote or edited no file"),
        "a caller learns there is no partial result: {line}"
    );
    assert_eq!(ran.stdout, "I could not write it.\n", "stdout is unchanged");
    let json = rig
        .run(
            &fake(vec![
                call("c1", "write", &json!({"path": "out.txt", "content": "x"})),
                Reply::text("no."),
            ])
            .await?
            .url(),
            &["--json"],
            "write out.txt",
        )
        .await?;
    assert_eq!(json.code, Some(REFUSED));
    assert_eq!(
        changed_of(&json)?,
        json!({"written": [], "edited": [], "interrupted": [], "unlisted": 0})
    );
    Ok(())
}

#[tokio::test]
async fn quiet_still_names_the_partial_result_and_a_path_is_written_inert() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call(
            "c1",
            "write",
            &json!({"path": "evil\u{1b}[31m.txt", "content": "x"}),
        ),
        Reply::text("Wrote it."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "edits", "--max-turns", "1", "--quiet"],
            "write it",
        )
        .await?;
    assert_eq!(ran.code, Some(INCOMPLETE), "stderr: {}", ran.stderr);
    let line = partial_line(&ran.stderr).ok_or_else(|| format!("no line: {}", ran.stderr))?;
    assert!(
        line.contains("wrote ") && !line.contains('\u{1b}'),
        "the path is shown without the escape byte: {line:?}"
    );
    assert_eq!(
        ran.stdout, "Wrote it.\n",
        "the text alone: the answer of the last turn"
    );
    Ok(())
}

#[tokio::test]
async fn a_continued_session_lists_only_what_this_run_changed_each_path_from_an_output_entry_of_this_run()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "one.txt", "content": "1"})),
        Reply::text("First done."),
        call("c2", "write", &json!({"path": "two.txt", "content": "2"})),
        Reply::text("never reached."),
    ])
    .await?;
    let first = rig
        .run(&server.url(), &["--mode", "edits"], "write one")
        .await?;
    assert_eq!(first.code, Some(OK), "stderr: {}", first.stderr);
    let second = rig
        .run(
            &server.url(),
            &["--mode", "edits", "-c", "--max-turns", "1", "--json"],
            "write two",
        )
        .await?;
    assert_eq!(second.code, Some(INCOMPLETE), "stderr: {}", second.stderr);
    assert_eq!(
        changed_of(&second)?["written"],
        json!(["two.txt"]),
        "the first run's file is not this run's"
    );
    let entries = journal_entries(&rig)?;
    let from = entries
        .iter()
        .rposition(|entry| entry["kind"] == "user")
        .ok_or("no user entry")?;
    let outputs = entries[from..]
        .iter()
        .filter(|entry| entry["kind"] == "tool" && entry["result"].get("output").is_some())
        .count();
    assert_eq!(
        outputs, 1,
        "the reported path is the one output entry of this run: {entries:?}"
    );
    Ok(())
}

async fn read_a_picture(vision: Option<bool>, flags: &[&str]) -> Res<(Ran, FakeServer, Rig)> {
    let rig = Rig::new()?;
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/images/px_red_8x6.png"),
        rig.work().join("shot.png"),
    )?;
    let server = FakeServer::builder(Profile::Bloomery)
        .images(ImageInput::Read)
        .replies([
            call("c1", "read", &json!({"path": "shot.png"})),
            Reply::EchoImages,
        ])
        .start()
        .await?;
    let mut engine = json!({"endpoint": server.url()});
    if let Some(vision) = vision {
        engine["vision"] = json!(vision);
    }
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({"default": "fake", "engines": {"fake": engine}}).to_string(),
    )?;
    let ran = rig.run_engine(&config, flags, "look at shot.png").await?;
    Ok((ran, server, rig))
}

const PNG_IN_BASE64: &str = "iVBORw0KGgo";

#[tokio::test]
async fn a_picture_a_run_reads_goes_to_an_engine_that_sees_and_the_row_says_what_it_is() -> Res<()>
{
    let (ran, server, _rig) = read_a_picture(Some(true), &[]).await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let requests = chats(&server);
    assert_eq!(requests.len(), 2, "the read, then the answer");
    assert!(
        requests[1].body.contains("\"image_url\""),
        "the picture is in the request that follows the read: {}",
        requests[1].body.len()
    );
    assert!(
        ran.stdout.contains("images: 1"),
        "the server decoded one image: {}",
        ran.stdout
    );
    let row = ran
        .stderr
        .lines()
        .find(|line| line.contains("read shot.png"))
        .ok_or("no row for the read")?;
    assert!(
        row.starts_with('✓') && row.contains("png 8x6 · 74 B"),
        "the row of a run is the chat's: the file, the format, the size in pixels and of the file: {row}"
    );
    assert!(
        !ran.stderr.contains(PNG_IN_BASE64),
        "never the picture: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn the_json_events_of_a_run_that_read_a_picture_name_it_and_never_hold_its_bytes() -> Res<()>
{
    let (ran, _server, _rig) = read_a_picture(Some(true), &["--json"]).await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let lines = objects(&ran.stdout)?;
    let finished = lines
        .iter()
        .find(|line| line["event"] == "call_finished")
        .ok_or("no call_finished event")?;
    assert_eq!(
        finished["outcome"]["images"],
        json!([{"media": "png", "width": 8, "height": 6, "bytes": 74}]),
        "the format, the size in pixels and of the file: {finished}"
    );
    assert!(
        !ran.stdout.contains(PNG_IN_BASE64),
        "no event holds the picture"
    );
    Ok(())
}

#[tokio::test]
async fn a_picture_a_run_reads_is_refused_by_name_for_an_engine_that_does_not_see() -> Res<()> {
    let (ran, server, _rig) = read_a_picture(Some(false), &[]).await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let requests = chats(&server);
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| !request.body.contains("image_url")),
        "no picture is sent to an engine the config says takes none"
    );
    let read = tool_result(&server, 1)?;
    assert!(
        read.starts_with("cannot_see: shot.png is a png image")
            && read.contains("vision false, configured"),
        "the model is told by name what it cannot have, and why: {read}"
    );
    let row = ran
        .stderr
        .lines()
        .find(|line| line.contains("read shot.png"))
        .ok_or("no row for the read")?;
    assert!(
        row.starts_with('!') && row.contains("failed: cannot_see"),
        "the row names the refusal: {row}"
    );
    let json = read_a_picture(Some(false), &["--json"]).await?.0;
    let lines = objects(&json.stdout)?;
    let finished = lines
        .iter()
        .find(|line| line["event"] == "call_finished")
        .ok_or("no call_finished event")?;
    assert_eq!(
        (
            finished["outcome"]["kind"].as_str(),
            finished["outcome"]["name"].as_str()
        ),
        (Some("failed"), Some("cannot_see")),
        "the event names the refusal: {finished}"
    );
    Ok(())
}

const HINT_START: &str = "[sandbox: a command here can write only in the work folder";

fn can_confine(test: &str) -> bool {
    match Probe::detect().answer() {
        Ok(_) => true,
        Err(why) => {
            println!("SKIP {test}: {why}");
            false
        }
    }
}

fn result_of(ran: &Ran) -> Res<Value> {
    objects(&ran.stdout)?
        .into_iter()
        .last()
        .ok_or_else(|| "no lines".into())
}

fn writes_to(target: &Path) -> Value {
    json!({"command": format!("echo x > '{}'", target.display())})
}

impl Rig {
    async fn run_under(
        &self,
        url: &str,
        state: &Path,
        vars: &[(&str, &str)],
        flags: &[&str],
        prompt: &str,
    ) -> Res<Ran> {
        let state = state.display().to_string();
        let words = Self::words(url, &state, flags, prompt);
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let work = self.work();
        tongs_with(
            DEADLINE,
            &args,
            vars,
            Setup {
                dir: Some(&work),
                stdin: None,
            },
        )
        .await
    }
}

#[tokio::test]
async fn a_command_the_model_runs_cannot_write_outside_the_work_folder_and_reads_the_hint()
-> Res<()> {
    if !can_confine(
        "a_command_the_model_runs_cannot_write_outside_the_work_folder_and_reads_the_hint",
    ) {
        return Ok(());
    }
    let rig = Rig::new()?;
    let outside = rig.tmp.path().join("outside.txt");
    let server = fake(vec![
        call("c1", "shell", &writes_to(&outside)),
        Reply::text("done."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--mode", "all", "--json"], "write outside")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert!(
        !outside.exists(),
        "the system refused the write: a model's command is held to the work folder"
    );
    let read = tool_result(&server, 1)?;
    assert!(
        !read.contains("exit_code: 0")
            && read.trim_end().ends_with(']')
            && read.contains(HINT_START),
        "the model reads that the command failed and the fixed hint at the end of the result:\n{read}"
    );
    assert_eq!(
        result_of(&ran)?["sandbox"],
        json!({"state": "enforced", "reason": null}),
        "the result says what held the commands"
    );
    assert_eq!(
        ran.stderr, "",
        "a sandbox that works says nothing on stderr"
    );
    Ok(())
}

#[tokio::test]
async fn with_sandbox_off_the_same_command_writes_there_and_the_result_says_off() -> Res<()> {
    let rig = Rig::new()?;
    let outside = rig.tmp.path().join("outside.txt");
    let server = fake(vec![
        call("c1", "shell", &writes_to(&outside)),
        Reply::text("done."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--sandbox", "off", "--json"],
            "write outside",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(fs::read_to_string(&outside)?, "x\n");
    assert!(
        !tool_result(&server, 1)?.contains(HINT_START),
        "a command that was not confined is told nothing of a sandbox"
    );
    assert_eq!(
        result_of(&ran)?["sandbox"],
        json!({"state": "off", "reason": null})
    );
    assert_eq!(
        ran.stderr, "",
        "asking for no sandbox is not a state to warn of"
    );
    Ok(())
}

#[tokio::test]
async fn a_command_writes_the_session_s_temp_folder_and_the_folder_is_gone_when_the_run_ends()
-> Res<()> {
    if !can_confine(
        "a_command_writes_the_session_s_temp_folder_and_the_folder_is_gone_when_the_run_ends",
    ) {
        return Ok(());
    }
    let rig = Rig::new()?;
    let base = rig.tmp.path().join("tmpdir");
    fs::create_dir(&base)?;
    let server = fake(vec![
        call(
            "c1",
            "shell",
            &json!({"command": "echo kept > \"$TMPDIR/scratch.txt\" && cat \"$TMPDIR/scratch.txt\""}),
        ),
        Reply::text("done."),
    ])
    .await?;
    let base_text = base.display().to_string();
    let ran = rig
        .run_under(
            &server.url(),
            &rig.tmp.path().join("state"),
            &[("TMPDIR", &base_text)],
            &["--mode", "all"],
            "use the temp folder",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert!(
        tool_result(&server, 1)?.contains("exit_code: 0\nkept\n"),
        "the confined command wrote and read its own temp folder: {}",
        tool_result(&server, 1)?
    );
    let left: Vec<_> = fs::read_dir(&base)?.collect::<Result<_, _>>()?;
    assert!(
        left.is_empty(),
        "the session's folder is removed when the run ends: {left:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_run_with_no_tools_asks_nothing_of_the_machine_and_its_result_has_no_sandbox() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("just words.")]).await?;
    let ran = rig
        .run(
            &server.url(),
            &["--no-tools", "--json", "--sandbox", "work-folder"],
            "say something",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(result_of(&ran)?["sandbox"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn a_word_that_is_no_level_is_refused_by_name_before_anything_is_sent() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("never.")]).await?;
    let ran = rig
        .run(&server.url(), &["--sandbox", "nope"], "anything")
        .await?;
    assert_eq!(ran.code, Some(64), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains(
            "bad_sandbox: --sandbox nope is not a sandbox level — use work-folder or off"
        ),
        "{}",
        ran.stderr
    );
    assert!(server.requests().is_empty(), "nothing was sent");
    Ok(())
}

#[cfg(target_os = "linux")]
mod place_in_the_folder {
    use super::*;

    const REASON: &str = "sandbox_protected_inside_write_root";

    #[tokio::test]
    async fn nothing_asked_says_no_sandbox_once_in_every_output_and_the_run_goes_on_unconfined()
    -> Res<()> {
        if !can_confine(
            "nothing_asked_says_no_sandbox_once_in_every_output_and_the_run_goes_on_unconfined",
        ) {
            return Ok(());
        }
        for flags in [
            &["--mode", "all"][..],
            &["--mode", "all", "--quiet"],
            &["--mode", "all", "--json"],
        ] {
            let rig = Rig::new()?;
            let outside = rig.tmp.path().join("outside.txt");
            let server = fake(vec![
                call("c1", "shell", &writes_to(&outside)),
                Reply::text("done."),
            ])
            .await?;
            let inside = rig.work().join("state");
            let ran = rig
                .run_under(&server.url(), &inside, &[], flags, "write outside")
                .await?;
            assert_eq!(ran.code, Some(OK), "{flags:?}: stderr: {}", ran.stderr);
            let rows: Vec<&str> = ran
                .stderr
                .lines()
                .filter(|line| line.starts_with(&format!("no sandbox: {REASON}:")))
                .collect();
            assert_eq!(
                rows.len(),
                1,
                "{flags:?}: the state is said once, by name, whatever the output is: {}",
                ran.stderr
            );
            assert!(
                rows.iter()
                    .all(|row| row.contains("commands run unconfined")),
                "{rows:?}"
            );
            assert_eq!(
                fs::read_to_string(&outside)?,
                "x\n",
                "{flags:?}: the run went on, and its command ran as the person's"
            );
            if flags.contains(&"--json") {
                assert_eq!(
                    result_of(&ran)?["sandbox"],
                    json!({"state": "no_sandbox", "reason": REASON}),
                    "the result says it too"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn work_folder_by_the_flag_or_the_file_ends_the_run_with_exit_78_before_anything_is_sent()
    -> Res<()> {
        if !can_confine(
            "work_folder_by_the_flag_or_the_file_ends_the_run_with_exit_78_before_anything_is_sent",
        ) {
            return Ok(());
        }
        let rig = Rig::new()?;
        let inside = rig.work().join("state");
        let config = rig.tmp.path().join("tongs.json");
        fs::write(&config, r#"{"sandbox": "work-folder"}"#)?;
        let config_text = config.display().to_string();
        for (how, flags) in [
            ("the flag", vec!["--sandbox", "work-folder"]),
            ("the file", vec!["--config", config_text.as_str()]),
        ] {
            let server = fake(vec![Reply::text("never.")]).await?;
            let ran = rig
                .run_under(&server.url(), &inside, &[], &flags, "anything")
                .await?;
            assert_eq!(ran.code, Some(78), "{how}: stderr: {}", ran.stderr);
            assert!(
                ran.stderr.starts_with(&format!("tongs: {REASON}: ")),
                "{how}: {}",
                ran.stderr
            );
            assert!(
                ran.stderr.contains(
                    "work-folder was asked for by name, so no command may run unconfined"
                ),
                "{how}: {}",
                ran.stderr
            );
            assert_eq!(ran.stdout, "", "{how}: nothing is printed as a result");
            assert!(
                server.requests().is_empty(),
                "{how}: the refusal comes before the engine is reached: {:?}",
                server.requests()
            );
        }
        let server = fake(vec![Reply::text("fine.")]).await?;
        let ran = rig
            .run_under(
                &server.url(),
                &inside,
                &[],
                &["--sandbox", "off"],
                "anything",
            )
            .await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        Ok(())
    }
}

const CORE: &str = include_str!("../src/system/core.md");
const NO_TOOLS: &str = include_str!("../src/system/no_tools.md");

const PROJECT_HEADING: &str = "\n\n# Project instructions (from AGENTS.md)\n\n";

fn trimmed(text: &str) -> &str {
    text.trim_end_matches('\n')
}

fn messages_in(server: &FakeServer, n: usize) -> Res<Vec<(String, String)>> {
    let body: Value = serde_json::from_str(&chats(server).get(n).ok_or("no such request")?.body)?;
    body["messages"]
        .as_array()
        .ok_or("no messages")?
        .iter()
        .map(|message| {
            Ok((
                message["role"].as_str().ok_or("no role")?.to_owned(),
                message["content"].as_str().unwrap_or_default().to_owned(),
            ))
        })
        .collect()
}

fn system_in(server: &FakeServer) -> Res<Option<String>> {
    Ok(messages_in(server, 0)?
        .into_iter()
        .next()
        .and_then(|(role, content)| (role == "system").then_some(content)))
}

async fn config_in(rig: &Rig, words: &[&str]) -> Res<Ran> {
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    let work = rig.work();
    tongs_with(
        DEADLINE,
        &args,
        &[],
        Setup {
            dir: Some(&work),
            stdin: None,
        },
    )
    .await
}

const CLAUDE_HEADING: &str = "\n\n# Project instructions (from CLAUDE.md)\n\n";

#[tokio::test]
async fn a_prompt_run_in_a_folder_with_only_a_claude_md_sends_it_under_its_heading_and_names_it_on_stderr_alone()
-> Res<()> {
    let rig = Rig::new()?;
    fs::write(rig.work().join("CLAUDE.md"), "Use spaces.\n")?;
    let row = "the project file is CLAUDE.md, because this folder has no AGENTS.md: ";
    for flags in [&[][..], &["--json"][..], &["--quiet"][..]] {
        let server = fake(vec![Reply::text("ok")]).await?;
        let ran = rig.run(&server.url(), flags, "hi").await?;
        assert_eq!(ran.code, Some(OK), "{flags:?}: stderr: {}", ran.stderr);
        assert_eq!(
            system_in(&server)?,
            Some(format!("{}{CLAUDE_HEADING}Use spaces.\n", trimmed(CORE))),
            "{flags:?}: the built-in text of a session with tools, the heading that names the file, the file as it is"
        );
        assert_eq!(
            ran.stderr.lines().any(|line| line.starts_with(row)),
            flags != ["--quiet"],
            "{flags:?}: the row is on standard error, which a quiet run leaves out: {}",
            ran.stderr
        );
        assert!(
            !ran.stdout.contains("the project file is"),
            "{flags:?}: the answer and the events are not where it goes: {}",
            ran.stdout
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_new_run_sends_the_system_text_then_one_user_message_of_the_place_note_the_unattended_note_and_the_prompt()
-> Res<()> {
    let rig = Rig::new()?;
    let work = fs::canonicalize(rig.work())?;
    let server = fake(vec![Reply::text("done.")]).await?;
    let before = notes::utc_date()?;
    let ran = rig.run(&server.url(), &[], "look around").await?;
    let after = notes::utc_date()?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let sent = messages_in(&server, 0)?;
    assert_eq!(
        sent.len(),
        2,
        "the system text and one user message: {sent:?}"
    );
    assert_eq!(
        sent[0],
        ("system".to_owned(), trimmed(CORE).to_owned()),
        "a session with tools starts with the built-in text of such a session, and no project file adds to it"
    );
    assert_eq!(sent[1].0, "user");
    assert!(
        notes::is_on_one_of(&notes::between(&before, &after), &sent[1].1, |day| format!(
            "{}\n\n{}\n\nlook around",
            notes::place(&work, day, notes::Git::Outside),
            notes::UNATTENDED
        )),
        "the place note, the unattended note and the prompt, in that order, joined by blank lines: {:?}",
        sent[1].1
    );
    Ok(())
}

#[tokio::test]
async fn a_second_run_on_the_session_writes_no_second_note_and_the_first_request_is_a_prefix_of_it()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("One."), Reply::text("Two.")]).await?;
    let first = rig.run(&server.url(), &[], "one").await?;
    assert_eq!(first.code, Some(OK), "stderr: {}", first.stderr);
    let second = rig.run(&server.url(), &["-c"], "two").await?;
    assert_eq!(second.code, Some(OK), "stderr: {}", second.stderr);
    let requests = chats(&server);
    let (one, two) = (
        messages_of(&requests[0].body)?,
        messages_of(&requests[1].body)?,
    );
    assert_eq!(one.len(), 2, "the system text and the first user message");
    assert_eq!(
        two.get(..one.len()),
        Some(one.as_slice()),
        "the first request's messages are the start of the second's, byte for byte"
    );
    assert_eq!(
        messages_in(&server, 1)?[2..],
        [
            ("assistant".to_owned(), "One.".to_owned()),
            ("user".to_owned(), "two".to_owned())
        ],
        "the second run adds its answer and its prompt alone: the session is placed and already unattended"
    );
    let entries = journal_entries(&rig)?;
    let notes_written: Vec<&str> = entries
        .iter()
        .filter(|entry| entry["kind"] == "note")
        .map(|entry| entry["note"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        notes_written,
        ["place", "unattended"],
        "each once in the journal"
    );
    Ok(())
}

fn start_note_in(sent: &str, span: &str) -> String {
    let lead = format!("Context from tongs, not from the user: this run has {span}, and ends at ");
    let end = sent
        .split_once(lead.as_str())
        .and_then(|(_, rest)| rest.get(..8))
        .filter(|time| {
            time.bytes().enumerate().all(|(at, byte)| {
                if at == 2 || at == 5 {
                    byte == b':'
                } else {
                    byte.is_ascii_digit()
                }
            })
        })
        .unwrap_or("no end time in the note");
    format!(
        "{lead}{end} UTC. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess. Have a usable result in place before the end."
    )
}

#[tokio::test]
async fn a_run_with_a_timeout_starts_with_the_limit_as_its_first_note_and_a_run_without_one_is_told_nothing_of_time()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("done.")]).await?;
    let ran = rig
        .run(&server.url(), &["--timeout", "600"], "look around")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let sent = messages_in(&server, 0)?;
    assert_eq!(
        sent.len(),
        2,
        "the system text and one user message: {sent:?}"
    );
    let place = "Context from tongs, not from the user: the work folder is ";
    let start = start_note_in(&sent[1].1, "10 minutes");
    assert!(
        sent[1].1.starts_with(&format!("{start}\n\n{place}"))
            && sent[1]
                .1
                .ends_with(&format!("{}\n\nlook around", notes::UNATTENDED)),
        "the limit is the first note, before the place note, the unattended note and the prompt: {:?}",
        sent[1].1
    );
    let kinds: Vec<String> = journal_entries(&rig)?
        .iter()
        .filter(|entry| entry["kind"] == "note")
        .map(|entry| entry["note"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(kinds, ["deadline", "place", "unattended"]);

    let again = fake(vec![Reply::text("Two.")]).await?;
    let second = rig
        .run(&again.url(), &["-c", "--timeout", "300"], "two")
        .await?;
    assert_eq!(second.code, Some(OK), "stderr: {}", second.stderr);
    let (one, two) = (messages_in(&server, 0)?, messages_in(&again, 0)?);
    let start = two
        .last()
        .map(|(_, text)| start_note_in(text, "5 minutes"))
        .unwrap_or_default();
    assert_eq!(
        two.get(..one.len()),
        Some(one.as_slice()),
        "the first run's messages are the start of the second's, byte for byte"
    );
    assert_eq!(
        two[one.len()..],
        [
            ("assistant".to_owned(), "done.".to_owned()),
            ("user".to_owned(), format!("{start}\n\ntwo"))
        ],
        "a resumed session is told its new limit: it is that run's own clock, and the earlier note spoke of another"
    );

    let plain = Rig::new()?;
    let quiet = fake(vec![Reply::text("done.")]).await?;
    let ran = plain.run(&quiet.url(), &[], "look around").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert!(
        !messages_in(&quiet, 0)?[1].1.contains("this run has"),
        "no timeout, no word of time"
    );
    let kinds: Vec<String> = journal_entries(&plain)?
        .iter()
        .filter(|entry| entry["kind"] == "note")
        .map(|entry| entry["note"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(kinds, ["place", "unattended"]);
    Ok(())
}

#[tokio::test]
async fn the_system_setting_chooses_the_text_by_a_word_a_path_or_the_config_key_and_the_flag_wins()
-> Res<()> {
    let rig = Rig::new()?;
    fs::write(rig.work().join("mine.md"), "Be a pirate.\n\n")?;
    fs::write(rig.work().join("none"), "A file that is called none.\n")?;
    let agents = rig.work().join("AGENTS.md");
    let server = fake(vec![
        Reply::text("a"),
        Reply::text("b"),
        Reply::text("c"),
        Reply::text("d"),
        Reply::text("e"),
        Reply::text("f"),
    ])
    .await?;
    let ran = rig.run(&server.url(), &["--system", "none"], "p0").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(system_in(&server)?, None, "none: no text of its own");
    assert_eq!(messages_in(&server, 0)?[0].0, "user");
    let ran = rig
        .run(&server.url(), &["--system", "mine.md"], "p1")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let sent = messages_in(&server, 1)?;
    assert_eq!(sent[0], ("system".to_owned(), "Be a pirate.".to_owned()));
    fs::write(&agents, "Use tabs.\n")?;
    let ran = rig
        .run(&server.url(), &["--system", "mine.md"], "p2")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        messages_in(&server, 2)?[0],
        (
            "system".to_owned(),
            format!("Be a pirate.{PROJECT_HEADING}Use tabs.\n")
        ),
        "the chosen text, the heading, the project file as it is"
    );
    let ran = rig.run(&server.url(), &["--system", "none"], "p3").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        messages_in(&server, 3)?[0],
        ("system".to_owned(), "Use tabs.\n".to_owned()),
        "no text of its own: the project file alone, as before there was a default"
    );
    let ran = rig.run(&server.url(), &["--no-project-file"], "p4").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        messages_in(&server, 4)?[0],
        ("system".to_owned(), trimmed(CORE).to_owned()),
        "the default text alone"
    );
    let ran = rig
        .run(
            &server.url(),
            &["--no-project-file", "--system", "./none"],
            "p5",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        messages_in(&server, 5)?[0],
        (
            "system".to_owned(),
            "A file that is called none.".to_owned()
        )
    );
    fs::remove_file(&agents)?;
    let config = rig.tmp.path().join("system.json");
    fs::write(&config, json!({"system": "mine.md"}).to_string())?;
    let config = config.display().to_string();
    let after = fake(vec![Reply::text("g"), Reply::text("h")]).await?;
    let ran = rig.run(&after.url(), &["--config", &config], "p6").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        system_in(&after)?.as_deref(),
        Some("Be a pirate."),
        "the key"
    );
    let ran = rig
        .run(
            &after.url(),
            &["--config", &config, "--system", "default"],
            "p7",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        messages_in(&after, 1)?[0],
        ("system".to_owned(), trimmed(CORE).to_owned()),
        "the flag wins over the key"
    );
    Ok(())
}

#[tokio::test]
async fn no_tools_starts_with_the_text_of_a_session_with_none_and_its_place_note_leaves_out_sh()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("ok")]).await?;
    let work = fs::canonicalize(rig.work())?;
    let before = notes::utc_date()?;
    let ran = rig.run(&server.url(), &["--no-tools"], "hi").await?;
    let after = notes::utc_date()?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        system_in(&server)?.as_deref(),
        Some(trimmed(NO_TOOLS)),
        "a session with no tools starts with its own, shorter text"
    );
    let sent = messages_in(&server, 0)?;
    assert!(
        notes::is_on_one_of(&notes::between(&before, &after), &sent[1].1, |day| format!(
            "{}\n\n{}\n\nhi",
            notes::place_without_tools(&work, day, notes::Git::Outside),
            notes::UNATTENDED
        )),
        "the place note of a session with no tool names no shell, then the unattended note and the prompt: {sent:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_system_file_that_cannot_be_used_is_refused_by_name_before_any_request() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("never asked")]).await?;
    fs::write(rig.work().join("big.md"), vec![b'a'; 16 * 1024 + 1])?;
    fs::write(rig.work().join("bad.md"), [b'o', b'k', 0xff])?;
    fs::create_dir(rig.work().join("dir.md"))?;
    for (setting, name) in [
        ("absent.md", "system_file_missing"),
        ("big.md", "system_file_too_large"),
        ("bad.md", "system_file_not_utf8"),
        ("dir.md", "system_file_not_a_file"),
    ] {
        let ran = rig.run(&server.url(), &["--system", setting], "hi").await?;
        assert_eq!(ran.code, Some(78), "{setting}: stderr: {}", ran.stderr);
        assert_eq!(
            ran.stdout, "",
            "{setting}: a refusal prints nothing to stdout"
        );
        assert_eq!(ran.stderr.lines().count(), 1, "{setting}: {}", ran.stderr);
        assert!(
            ran.stderr.starts_with(&format!("tongs: {name}: ")) && ran.stderr.contains(setting),
            "{setting}: {}",
            ran.stderr
        );
    }
    assert!(
        chats(&server).is_empty(),
        "every refusal comes before the server is asked anything"
    );
    fs::write(rig.work().join("edge.md"), vec![b'a'; 16 * 1024])?;
    let ran = rig
        .run(&server.url(), &["--system", "edge.md"], "hi")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(system_in(&server)?.map(|text| text.len()), Some(16 * 1024));
    Ok(())
}

#[tokio::test]
async fn tongs_config_system_prints_the_bytes_a_new_run_sends_and_a_line_a_part_on_stderr()
-> Res<()> {
    let rig = Rig::new()?;
    fs::write(rig.work().join("AGENTS.md"), "Use tabs.\n")?;
    let server = fake(vec![Reply::text("a"), Reply::text("b")]).await?;
    let printed = config_in(&rig, &["config", "--system"]).await?;
    assert_eq!(printed.code, Some(0), "stderr: {}", printed.stderr);
    let ran = rig.run(&server.url(), &[], "hi").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        Some(printed.stdout.as_str()),
        system_in(&server)?.as_deref(),
        "`tongs config --system` is the first request's system text, byte for byte"
    );
    assert_eq!(
        printed.stdout,
        format!("{}{PROJECT_HEADING}Use tabs.\n", trimmed(CORE))
    );
    let parts: Vec<&str> = printed.stderr.lines().collect();
    assert_eq!(
        parts.len(),
        3,
        "one line a part: the text, the heading, the file: {}",
        printed.stderr
    );
    assert!(
        parts[0].ends_with(&format!(": {} bytes", trimmed(CORE).len())),
        "{}",
        parts[0]
    );
    assert!(
        parts[1].ends_with(&format!(": {} bytes", PROJECT_HEADING.len())),
        "{}",
        parts[1]
    );
    assert!(
        parts[2].contains("AGENTS.md") && parts[2].ends_with(": 10 bytes"),
        "{}",
        parts[2]
    );
    let printed = config_in(&rig, &["config", "--system", "--no-tools"]).await?;
    let ran = rig.run(&server.url(), &["--no-tools"], "hi").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        Some(printed.stdout.as_str()),
        messages_in(&server, 1)?
            .first()
            .map(|(_, content)| content.as_str()),
        "the same for a session with no tools"
    );
    fs::remove_file(rig.work().join("AGENTS.md"))?;
    let config = rig.tmp.path().join("none.json");
    fs::write(&config, json!({"system": "none"}).to_string())?;
    let config = config.display().to_string();
    let printed = config_in(&rig, &["config", "--config", &config, "--system"]).await?;
    assert_eq!(printed.code, Some(0), "stderr: {}", printed.stderr);
    assert_eq!(printed.stdout, "", "no text, no bytes");
    assert!(
        printed.stderr.starts_with("no system text: "),
        "{}",
        printed.stderr
    );
    Ok(())
}

#[tokio::test]
async fn at_the_limit_the_model_is_asked_once_more_after_a_note_and_its_answer_is_the_last_message()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "read", &json!({"path": "a.txt"})),
        call("c2", "read", &json!({"path": "b.txt"})),
        Reply::text("Read a and b. Left: c.txt."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--max-turns", "2"], "read them all")
        .await?;
    assert_eq!(ran.code, Some(INCOMPLETE), "stderr: {}", ran.stderr);
    assert_eq!(chats(&server).len(), 3);
    let third = messages_in(&server, 2)?;
    assert_eq!(
        third.last(),
        Some(&("user".to_owned(), notes::limit(2))),
        "the third request ends with the limit note, after the tool result of the last turn"
    );
    assert_eq!(
        third[third.len() - 2].0,
        "tool",
        "the note follows the result of the call the last turn made"
    );
    assert_eq!(
        ran.stdout, "Read a and b. Left: c.txt.\n",
        "the answer's text is the run's last message"
    );
    let summary = ran.stderr.lines().last().ok_or("no summary line")?;
    assert!(
        summary.starts_with("stop turn_limit · turns 3 · tool calls 2"),
        "the extra request is counted: {summary}"
    );
    Ok(())
}

#[tokio::test]
async fn a_call_in_the_answer_of_the_last_turn_is_refused_turn_limit_nothing_runs_and_the_run_ends_79()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "read", &json!({"path": "a.txt"})),
        call("c2", "read", &json!({"path": "b.txt"})),
        call("c3", "shell", &json!({"command": "touch marker.txt"})),
        Reply::text("a fourth request would be a defect"),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--max-turns", "2", "--json"],
            "go",
        )
        .await?;
    assert_eq!(ran.code, Some(INCOMPLETE), "stderr: {}", ran.stderr);
    assert_eq!(chats(&server).len(), 3, "no fourth request");
    assert!(
        !rig.work().join("marker.txt").exists(),
        "the call of the last turn did not run"
    );
    let lines = objects(&ran.stdout)?;
    let finished: Vec<&Value> = lines
        .iter()
        .filter(|line| line["event"] == "call_finished" && line["call"] == "c3")
        .collect();
    assert_eq!(finished.len(), 1, "the call is answered: {finished:?}");
    assert!(
        finished[0].to_string().contains("turn_limit"),
        "the answer is the named refusal: {}",
        finished[0]
    );
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(
        (&result["stop"], &result["exit"], &result["code"]),
        (&json!("turn_limit"), &json!("incomplete"), &json!(79))
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_that_ends_on_its_own_at_the_limit_needs_no_last_turn() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "read", &json!({"path": "a.txt"})),
        Reply::text("alpha."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--max-turns", "2"], "read a")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(chats(&server).len(), 2);
    assert!(
        !chats(&server)
            .iter()
            .any(|request| request.body.contains("has reached its limit")),
        "no limit note when the model ended before the limit"
    );
    Ok(())
}

#[tokio::test]
async fn an_unknown_tool_is_refused_with_the_tools_there_are_and_a_way_out_that_is_not_another_way()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call("c1", "rm", &json!({"path": "a.txt"})),
        Reply::text("I will say so."),
    ])
    .await?;
    let ran = rig.run(&server.url(), &[], "delete a.txt").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        tool_result(&server, 1)?,
        "unknown_tool: there is no tool named \"rm\". The tools are: read, list, grep, write, edit, shell, remember, forget, todo. If the task needs something none of these does, say so in your answer instead of looking for another way."
    );
    let off = fake(vec![
        call("c1", "rm", &json!({"path": "a.txt"})),
        Reply::text("I will say so."),
    ])
    .await?;
    let ran = rig
        .run(&off.url(), &["--no-memory"], "delete a.txt")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        tool_result(&off, 1)?,
        "unknown_tool: there is no tool named \"rm\". The tools are: read, list, grep, write, edit, shell, todo. If the task needs something none of these does, say so in your answer instead of looking for another way."
    );
    Ok(())
}

#[tokio::test]
async fn a_journal_written_before_the_notes_reopens_with_its_own_header_and_gets_no_place_note()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("First."), Reply::text("Second.")]).await?;
    let made = rig
        .run(&server.url(), &["--no-tools", "--system", "none"], "first")
        .await?;
    assert_eq!(made.code, Some(OK), "stderr: {}", made.stderr);
    let sessions = rig.tmp.path().join("state").join("sessions");
    let journal = fs::read_dir(&sessions)?
        .next()
        .ok_or("no session")??
        .path()
        .join("journal.jsonl");
    let mut kept: Vec<Value> = Vec::new();
    let mut parent_of_removed: std::collections::HashMap<String, Value> =
        std::collections::HashMap::new();
    for line in fs::read_to_string(&journal)?.lines() {
        let mut entry: Value = serde_json::from_str(line)?;
        if let Some(parent) = entry["parent"]
            .as_str()
            .and_then(|parent| parent_of_removed.get(parent))
        {
            entry["parent"] = parent.clone();
        }
        if entry["kind"] == "note" {
            let id = entry["id"].as_str().ok_or("an entry with no id")?;
            parent_of_removed.insert(id.to_owned(), entry["parent"].clone());
            continue;
        }
        if entry["kind"] == "header" {
            entry["system"] = json!("Old project text.\n");
        }
        kept.push(entry);
    }
    assert!(!parent_of_removed.is_empty(), "the notes were there to cut");
    let mut text = kept
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    text.push('\n');
    fs::write(&journal, text)?;
    let headers = |text: &str| {
        text.lines()
            .filter(|line| line.contains(r#""kind":"header""#))
            .count()
    };
    assert_eq!(headers(&fs::read_to_string(&journal)?), 1);

    let ran = rig
        .run(&server.url(), &["--no-tools", "-c"], "second")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let sent = messages_in(&server, 1)?;
    assert_eq!(
        sent[0],
        ("system".to_owned(), "Old project text.\n".to_owned()),
        "the header it was made with"
    );
    assert_eq!(sent[1], ("user".to_owned(), "first".to_owned()));
    assert_eq!(sent[2], ("assistant".to_owned(), "First.".to_owned()));
    assert_eq!(
        sent[3],
        (
            "user".to_owned(),
            format!("{}\n\nsecond", notes::UNATTENDED)
        ),
        "no place note for a session that has a user message already; the run is unattended, so its note is due"
    );
    let after = fs::read_to_string(&journal)?;
    assert_eq!(headers(&after), 1, "no new header: {after}");
    assert!(
        !after.contains(r#""note":"place""#),
        "no place note was written to a session that began without one"
    );
    Ok(())
}

mod memory {
    use super::*;
    use tongs_core::store::HistoryKey;

    const CONFIG: i32 = 78;

    fn dir(rig: &Rig) -> PathBuf {
        rig.tmp.path().join("state").join("memory")
    }

    fn user_file(rig: &Rig) -> PathBuf {
        dir(rig).join("user.md")
    }

    fn folder_file(rig: &Rig) -> Res<PathBuf> {
        let work = fs::canonicalize(rig.work())?;
        let key = HistoryKey::of_folder(&work.display().to_string());
        Ok(dir(rig)
            .join("projects")
            .join(format!("{}.md", key.as_str())))
    }

    fn seed(file: &Path, text: &str) -> Res<()> {
        fs::create_dir_all(file.parent().ok_or("no parent")?)?;
        fs::write(file, text)?;
        Ok(())
    }

    fn tool_names(server: &FakeServer) -> Res<Vec<String>> {
        let body: Value = serde_json::from_str(&first_body(server)?)?;
        let tools = body["tools"].as_array().ok_or("no tools")?;
        tools
            .iter()
            .map(|tool| {
                Ok(tool["function"]["name"]
                    .as_str()
                    .ok_or("a tool with no name")?
                    .to_owned())
            })
            .collect()
    }

    fn note_kinds(rig: &Rig) -> Res<Vec<String>> {
        Ok(journal_entries(rig)?
            .iter()
            .filter(|entry| entry["kind"] == "note")
            .map(|entry| entry["note"].as_str().unwrap_or_default().to_owned())
            .collect())
    }

    const USER: &str = "- 2026-12-01 answer in Korean\n- 2026-12-02 short replies\n";
    const FOLDER: &str = "- 2026-12-03 tests: cargo nextest\n";

    type Case<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<String>);

    #[tokio::test]
    async fn the_note_of_both_files_one_file_and_none_is_these_bytes_between_the_place_note_and_the_unattended_one()
    -> Res<()> {
        let lead = notes::MEMORY_LEAD;
        let cases: [Case<'_>; 5] = [
            (
                "both files",
                Some(USER),
                Some(FOLDER),
                Some(format!(
                    "{lead}\nFor every folder:\n- 2026-12-01 answer in Korean\n- 2026-12-02 short replies\nFor this folder:\n- 2026-12-03 tests: cargo nextest"
                )),
            ),
            (
                "the person's file alone",
                Some(USER),
                None,
                Some(format!(
                    "{lead}\nFor every folder:\n- 2026-12-01 answer in Korean\n- 2026-12-02 short replies"
                )),
            ),
            (
                "this folder's file alone",
                None,
                Some(FOLDER),
                Some(format!(
                    "{lead}\nFor this folder:\n- 2026-12-03 tests: cargo nextest"
                )),
            ),
            ("no file", None, None, None),
            ("files with no line", Some("\n  \n"), Some(""), None),
        ];
        for (what, user, folder, note) in cases {
            let rig = Rig::new()?;
            let work = fs::canonicalize(rig.work())?;
            if let Some(text) = user {
                seed(&user_file(&rig), text)?;
            }
            if let Some(text) = folder {
                seed(&folder_file(&rig)?, text)?;
            }
            let server = fake(vec![Reply::text("done.")]).await?;
            let before = notes::utc_date()?;
            let ran = rig.run(&server.url(), &[], "look around").await?;
            let after = notes::utc_date()?;
            assert_eq!(ran.code, Some(OK), "{what}: stderr: {}", ran.stderr);
            let sent = messages_in(&server, 0)?;
            assert_eq!(
                sent.len(),
                2,
                "{what}: the system text and one user message"
            );
            assert!(
                notes::is_on_one_of(&notes::between(&before, &after), &sent[1].1, |day| {
                    let place = notes::place(&work, day, notes::Git::Outside);
                    match &note {
                        Some(note) => {
                            format!("{place}\n\n{note}\n\n{}\n\nlook around", notes::UNATTENDED)
                        }
                        None => format!("{place}\n\n{}\n\nlook around", notes::UNATTENDED),
                    }
                }),
                "{what}: place, memory, unattended, then the message: {:?}",
                sent[1].1
            );
            assert_eq!(
                note_kinds(&rig)?,
                if note.is_some() {
                    vec!["place", "memory", "unattended"]
                } else {
                    vec!["place", "unattended"]
                },
                "{what}: the journal holds one note a kind"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_second_run_writes_no_memory_note_reads_no_file_again_and_extends_the_first_request_byte_for_byte()
    -> Res<()> {
        let rig = Rig::new()?;
        seed(&user_file(&rig), USER)?;
        let server = fake(vec![Reply::text("One."), Reply::text("Two.")]).await?;
        let first = rig.run(&server.url(), &[], "one").await?;
        assert_eq!(first.code, Some(OK), "stderr: {}", first.stderr);
        seed(
            &user_file(&rig),
            &format!("{USER}- 2026-12-09 a note from elsewhere\n"),
        )?;
        seed(&folder_file(&rig)?, FOLDER)?;
        let second = rig.run(&server.url(), &["-c"], "two").await?;
        assert_eq!(second.code, Some(OK), "stderr: {}", second.stderr);
        let requests = chats(&server);
        let (one, two) = (
            messages_of(&requests[0].body)?,
            messages_of(&requests[1].body)?,
        );
        assert_eq!(
            two.get(..one.len()),
            Some(one.as_slice()),
            "the first request's messages are the start of the second's, byte for byte"
        );
        assert_eq!(
            messages_in(&server, 1)?[2..],
            [
                ("assistant".to_owned(), "One.".to_owned()),
                ("user".to_owned(), "two".to_owned())
            ],
            "the second run adds its answer and its prompt alone"
        );
        assert_eq!(
            note_kinds(&rig)?,
            ["place", "memory", "unattended"],
            "each once"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_first_request_of_a_run_with_two_memory_lines_lists_the_tools_after_shell()
    -> Res<()> {
        let rig = Rig::new()?;
        seed(&user_file(&rig), "- 2026-12-01 answer in Korean\n")?;
        seed(&folder_file(&rig)?, FOLDER)?;
        let server = fake(vec![Reply::text("done.")]).await?;
        let ran = rig.run(&server.url(), &[], "look around").await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        assert_eq!(
            tool_names(&server)?,
            [
                "read", "list", "grep", "write", "edit", "shell", "remember", "forget", "todo"
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn no_memory_and_the_config_key_off_offer_no_tool_write_no_note_and_read_no_file()
    -> Res<()> {
        let config_of = |rig: &Rig, text: &str| -> Res<String> {
            let path = rig.tmp.path().join("tongs.json");
            fs::write(&path, text)?;
            Ok(path.display().to_string())
        };
        for how in ["--no-memory", "memory: off"] {
            let rig = Rig::new()?;
            seed(&user_file(&rig), "")?;
            fs::write(user_file(&rig), [0xff_u8, 0xfe, b'\n'])?;
            seed(&folder_file(&rig)?, FOLDER)?;
            let work = fs::canonicalize(rig.work())?;
            let server = fake(vec![Reply::text("done.")]).await?;
            let config = config_of(&rig, r#"{"memory": "off"}"#)?;
            let flags: Vec<&str> = if how == "--no-memory" {
                vec!["--no-memory"]
            } else {
                vec!["--config", &config]
            };
            let before = notes::utc_date()?;
            let ran = rig.run(&server.url(), &flags, "look around").await?;
            let after = notes::utc_date()?;
            assert_eq!(ran.code, Some(OK), "{how}: stderr: {}", ran.stderr);
            assert_eq!(
                tool_names(&server)?,
                ["read", "list", "grep", "write", "edit", "shell", "todo"],
                "{how}: no remember and no forget in the first request"
            );
            let sent = messages_in(&server, 0)?;
            assert!(
                notes::is_on_one_of(&notes::between(&before, &after), &sent[1].1, |day| format!(
                    "{}\n\n{}\n\nlook around",
                    notes::place(&work, day, notes::Git::Outside),
                    notes::UNATTENDED
                )),
                "{how}: no memory note even with files present: {:?}",
                sent[1].1
            );
            assert_eq!(note_kinds(&rig)?, ["place", "unattended"], "{how}");
            assert_eq!(
                fs::read(user_file(&rig))?,
                [0xff_u8, 0xfe, b'\n'],
                "{how}: the file is as it was"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_notes_file_that_is_not_text_ends_the_run_by_name_before_the_first_message() -> Res<()>
    {
        let rig = Rig::new()?;
        fs::create_dir_all(dir(&rig))?;
        fs::write(user_file(&rig), [0xff_u8, 0xfe, b'\n'])?;
        let server = fake(vec![Reply::text("never.")]).await?;
        let ran = rig.run(&server.url(), &[], "anything").await?;
        assert_eq!(ran.code, Some(CONFIG), "stderr: {}", ran.stderr);
        assert!(
            ran.stderr.starts_with("tongs: memory_not_text: ")
                && ran.stderr.contains("user.md")
                && ran.stderr.contains("--no-memory"),
            "{}",
            ran.stderr
        );
        assert!(
            chats(&server).is_empty(),
            "the refusal comes before the first message: {:?}",
            server
                .requests()
                .iter()
                .map(|r| r.path.clone())
                .collect::<Vec<_>>()
        );
        Ok(())
    }

    fn sized(head: &str, len: usize) -> String {
        let mut text = head.to_owned();
        while text.len() < len {
            text.push('x');
        }
        text
    }

    #[tokio::test]
    async fn under_ask_a_note_is_refused_by_name_and_nothing_is_written() -> Res<()> {
        let rig = Rig::new()?;
        let server = fake(vec![
            call("c1", "remember", &json!({"text": "use just"})),
            Reply::text("I could not save it."),
        ])
        .await?;
        let ran = rig.run(&server.url(), &[], "remember it").await?;
        assert_eq!(ran.code, Some(REFUSED), "stderr: {}", ran.stderr);
        assert!(
            !folder_file(&rig)?.exists(),
            "the refused call wrote nothing"
        );
        let read = tool_result(&server, 1)?;
        assert!(
            read.contains("needs_approval: ")
                && read.contains(r#"save the note "use just" in the notes for this folder ("#)
                && read.contains("/memory/projects/"),
            "the refusal names the line and where it would go: {read}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn under_edits_and_all_remember_writes_the_dated_line_and_the_same_text_again_is_already_saved()
    -> Res<()> {
        for mode in ["edits", "all"] {
            let rig = Rig::new()?;
            let server = fake(vec![
                call("c1", "remember", &json!({"text": "use just"})),
                call("c2", "remember", &json!({"text": "use just"})),
                call(
                    "c3",
                    "remember",
                    &json!({"text": "answer short", "scope": "user"}),
                ),
                Reply::text("Saved."),
            ])
            .await?;
            let before = notes::utc_date()?;
            let ran = rig
                .run(&server.url(), &["--mode", mode], "remember it")
                .await?;
            let after = notes::utc_date()?;
            assert_eq!(ran.code, Some(OK), "{mode}: stderr: {}", ran.stderr);
            assert_eq!(
                tool_result(&server, 1)?,
                "saved in the notes for this folder. A session started from now on reads it; this session does not.",
                "{mode}"
            );
            let results: Vec<String> = (1..=3)
                .map(|n| tool_result(&server, n))
                .collect::<Res<_>>()?;
            assert_eq!(
                results[1],
                "already_saved: the notes for this folder already hold this note; nothing was written.",
                "{mode}"
            );
            assert_eq!(
                results[2],
                "saved in the notes for every folder. A session started from now on reads it; this session does not.",
                "{mode}"
            );
            let days = notes::between(&before, &after);
            let folder = fs::read_to_string(folder_file(&rig)?)?;
            assert!(
                days.iter()
                    .any(|day| folder == format!("- {day} use just\n")),
                "{mode}: one dated line, once: {folder:?}"
            );
            let user = fs::read_to_string(user_file(&rig))?;
            assert!(
                days.iter()
                    .any(|day| user == format!("- {day} answer short\n")),
                "{mode}: {user:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_text_of_401_bytes_and_a_text_with_a_line_break_are_refused_by_name_and_write_nothing()
    -> Res<()> {
        let rig = Rig::new()?;
        let server = fake(vec![
            call("c1", "remember", &json!({"text": "t".repeat(401)})),
            call("c2", "remember", &json!({"text": "one\ntwo"})),
            Reply::text("Both refused."),
        ])
        .await?;
        let ran = rig
            .run(&server.url(), &["--mode", "all"], "remember it")
            .await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        assert_eq!(
            tool_result(&server, 1)?,
            "memory_line_too_long: the text is 401 bytes and a note holds at most 400; say it shorter."
        );
        assert_eq!(
            tool_result(&server, 2)?,
            "memory_line_break: the text has a line break; a note is one line, so write it as one sentence."
        );
        assert!(!folder_file(&rig)?.exists(), "nothing was written");
        Ok(())
    }

    #[tokio::test]
    async fn a_full_file_refuses_the_save_with_the_three_oldest_lines_and_forget_makes_room()
    -> Res<()> {
        let rig = Rig::new()?;
        let texts: Vec<String> = (0..20)
            .map(|n| sized(&format!("note {n:02} "), 395))
            .collect();
        let mut body = String::new();
        for text in &texts {
            body.push_str("- 2026-01-01 ");
            body.push_str(text);
            body.push('\n');
        }
        assert_eq!(body.len(), 8180);
        seed(&folder_file(&rig)?, &body)?;
        let server = fake(vec![
            call("c1", "remember", &json!({"text": "one more"})),
            call("c2", "forget", &json!({"text": texts[0]})),
            call("c3", "remember", &json!({"text": "one more"})),
            Reply::text("Done."),
        ])
        .await?;
        let ran = rig
            .run(&server.url(), &["--mode", "all"], "make a note")
            .await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        let full = tool_result(&server, 1)?;
        assert!(
            full.starts_with("memory_full: the notes for this folder hold 8180 of 8192 bytes"),
            "{full}"
        );
        for oldest in &texts[..3] {
            assert!(full.contains(oldest), "the three oldest are named: {full}");
        }
        assert!(!full.contains(&texts[3]), "and no more than three");
        assert_eq!(
            tool_result(&server, 2)?,
            "forgot: removed the note from the notes for this folder. A session started from now on does not read it; this session still does."
        );
        let after = fs::read_to_string(folder_file(&rig)?)?;
        assert!(
            after.ends_with("one more\n"),
            "the save fit once room was made: {after:?}"
        );
        assert!(!after.contains(&texts[0]), "the forgotten line is gone");
        assert!(after.contains(&texts[1]), "and the others are as they were");
        Ok(())
    }

    #[tokio::test]
    async fn forget_takes_the_one_equal_line_and_refuses_none_and_several_by_name() -> Res<()> {
        let rig = Rig::new()?;
        seed(
            &folder_file(&rig)?,
            "- 2026-01-01 keep\n- 2026-01-02 twice\n- 2026-01-03 twice\n- 2026-01-04 drop\n",
        )?;
        let server = fake(vec![
            call("c1", "forget", &json!({"text": "drop"})),
            call("c2", "forget", &json!({"text": "absent"})),
            call("c3", "forget", &json!({"text": "twice"})),
            Reply::text("Done."),
        ])
        .await?;
        let ran = rig
            .run(&server.url(), &["--mode", "all"], "tidy the notes")
            .await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        assert!(tool_result(&server, 1)?.starts_with("forgot: "), "exact");
        let none = tool_result(&server, 2)?;
        assert!(
            none.starts_with("memory_no_such_note: no note for this folder says exactly that;")
                && none.contains("\"keep\""),
            "none: {none}"
        );
        let several = tool_result(&server, 3)?;
        assert!(
            several.starts_with("memory_several_notes: 2 notes for this folder say exactly that"),
            "several: {several}"
        );
        assert_eq!(
            fs::read_to_string(folder_file(&rig)?)?,
            "- 2026-01-01 keep\n- 2026-01-02 twice\n- 2026-01-03 twice\n",
            "only the exact line was removed"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_command_the_model_runs_and_the_file_tools_cannot_change_a_notes_file() -> Res<()> {
        if !can_confine("a_command_the_model_runs_and_the_file_tools_cannot_change_a_notes_file") {
            return Ok(());
        }
        let rig = Rig::new()?;
        seed(&user_file(&rig), USER)?;
        let target = user_file(&rig);
        let server = fake(vec![
            call(
                "c1",
                "shell",
                &json!({"command": format!("echo '- planted' >> '{}'", target.display())}),
            ),
            call(
                "c2",
                "write",
                &json!({"path": target.display().to_string(), "content": "planted"}),
            ),
            Reply::text("Both failed."),
        ])
        .await?;
        let ran = rig
            .run(&server.url(), &["--mode", "all", "--json"], "plant a note")
            .await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        assert_eq!(
            fs::read_to_string(&target)?,
            USER,
            "the command was refused by the system, the write by the work folder"
        );
        let shell = tool_result(&server, 1)?;
        assert!(
            !shell.contains("exit_code: 0") && shell.contains(HINT_START),
            "the command failed and the model reads the sandbox hint: {shell}"
        );
        let write = tool_result(&server, 2)?;
        assert!(write.starts_with("outside_work_folder: "), "{write}");
        Ok(())
    }

    #[tokio::test]
    async fn a_journal_that_has_no_memory_note_reopens_unchanged_whatever_the_files_hold_now()
    -> Res<()> {
        let rig = Rig::new()?;
        let server = fake(vec![Reply::text("One."), Reply::text("Two.")]).await?;
        let made = rig.run(&server.url(), &["--no-memory"], "one").await?;
        assert_eq!(made.code, Some(OK), "stderr: {}", made.stderr);
        assert_eq!(note_kinds(&rig)?, ["place", "unattended"]);
        seed(&user_file(&rig), USER)?;
        seed(&folder_file(&rig)?, FOLDER)?;
        let ran = rig.run(&server.url(), &["-c"], "two").await?;
        assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
        let (one, two) = (
            messages_of(&chats(&server)[0].body)?,
            messages_of(&chats(&server)[1].body)?,
        );
        assert_eq!(two.get(..one.len()), Some(one.as_slice()));
        assert_eq!(
            note_kinds(&rig)?,
            ["place", "unattended"],
            "a session made with memory off is never told later: a new note would move its prefix"
        );
        Ok(())
    }
}

async fn without_list(route: ModelsRoute, reply: Reply) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Hosted)
        .models_route(route)
        .replies([reply])
        .start()
        .await?)
}

#[tokio::test]
async fn a_run_with_a_named_model_goes_on_without_the_servers_model_list_and_says_once_what_it_does_not_know()
-> Res<()> {
    for route in [ModelsRoute::Absent, ModelsRoute::Unreadable] {
        let rig = Rig::new()?;
        let server = without_list(route, Reply::text("Fine.")).await?;
        let ran = rig
            .run(&server.url(), &["--model", "hosted-model"], "hello")
            .await?;
        assert_eq!(
            ran.code,
            Some(OK),
            "{route:?}: a model the person named is used as named; stderr: {}",
            ran.stderr
        );
        assert!(ran.stdout.contains("Fine."), "{route:?}: {}", ran.stdout);
        let sent = chats(&server);
        assert_eq!(sent.len(), 1, "{route:?}");
        assert!(
            sent[0].body.contains(r#""model":"hosted-model""#),
            "{route:?}: the request names the model the person gave: {}",
            sent[0].body
        );
        assert_eq!(
            ran.stderr.matches("list of its models").count(),
            1,
            "{route:?}: one row about the list: {}",
            ran.stderr
        );
        for named in [
            "GET /v1/models",
            "hosted-model is used as named",
            "The context window and whether it takes images are unknown",
            "`context` and `vision`",
        ] {
            assert!(
                ran.stderr.contains(named),
                "{route:?}: the row names {named}: {}",
                ran.stderr
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_run_with_no_model_named_and_no_model_list_is_refused_by_name_with_the_flag_to_pass()
-> Res<()> {
    let rig = Rig::new()?;
    let server = without_list(ModelsRoute::Absent, Reply::text("never sent")).await?;
    let ran = rig.run(&server.url(), &[], "hello").await?;
    assert_eq!(ran.code, Some(69), "unavailable; stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("http_404:") && ran.stderr.contains("--model NAME"),
        "the refusal keeps its name and says what to pass: {}",
        ran.stderr
    );
    assert!(
        chats(&server).is_empty(),
        "nothing was sent: {:?}",
        chats(&server)
    );
    Ok(())
}

#[tokio::test]
async fn a_dead_address_says_where_it_came_from_and_the_step_that_fits_the_place() -> Res<()> {
    let rig = Rig::new()?;
    let dead = tongs_fake::DeadPort::bind()?;
    let url = dead.url();
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({"default": "local", "engines": {"local": {"endpoint": url}}}).to_string(),
    )?;
    let ran = rig.run_engine(&config, &[], "hi").await?;
    assert_eq!(ran.code, Some(69), "unavailable; stderr: {}", ran.stderr);
    let config_path = config.display().to_string();
    for wanted in [
        "tongs: connect: no response from ",
        "engine `local`",
        "the file's default",
        config_path.as_str(),
        "--endpoint URL",
    ] {
        assert!(
            ran.stderr.contains(wanted),
            "the refusal says `{wanted}`: {}",
            ran.stderr
        );
    }
    let ran = rig
        .run_engine(&config, &["--engine", "local"], "hi")
        .await?;
    assert!(
        ran.stderr.contains("engine `local` in ")
            && ran.stderr.contains(", named with --engine")
            && !ran.stderr.contains("the file's default"),
        "{}",
        ran.stderr
    );
    let ran = rig.run(&url, &[], "hi").await?;
    assert!(
        ran.stderr.contains("The address was given with --endpoint"),
        "{}",
        ran.stderr
    );
    let state = rig.state();
    let words = ["run", "--state-dir", state.as_str(), "hi"];
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    let work = rig.work();
    let ran = tongs_with(
        DEADLINE,
        &args,
        &[("TONGS_ENDPOINT", url.as_str())],
        Setup {
            dir: Some(&work),
            stdin: None,
        },
    )
    .await?;
    assert!(
        ran.stderr
            .contains("The address is the value of $TONGS_ENDPOINT"),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn an_https_address_that_answers_in_plain_http_says_the_server_did_not_speak_tls() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("never sent")]).await?;
    let https = server.url().replacen("http://", "https://", 1);
    let ran = rig.run(&https, &[], "hi").await?;
    assert_eq!(ran.code, Some(69), "unavailable; stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("did not answer with TLS") && ran.stderr.contains("scheme https"),
        "the refusal says what happened and what to look at: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn an_address_that_is_a_route_of_the_server_is_refused_by_name_with_the_base_to_give()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("never sent")]).await?;
    for (given, base) in [
        (
            format!("{}/v1/chat/completions", server.url()),
            format!("{}/v1", server.url()),
        ),
        (format!("{}/chat/completions", server.url()), server.url()),
    ] {
        let ran = rig.run(&given, &[], "hi").await?;
        assert_eq!(ran.code, Some(64), "usage; stderr: {}", ran.stderr);
        assert!(
            ran.stderr.starts_with("tongs: bad_endpoint: --endpoint ")
                && ran
                    .stderr
                    .contains("ends in /chat/completions, which tongs adds itself")
                && ran.stderr.contains(&format!("give {base} instead")),
            "{given}: {}",
            ran.stderr
        );
    }
    assert!(server.requests().is_empty(), "nothing was asked of it");
    Ok(())
}

#[tokio::test]
async fn an_mcp_server_that_cannot_start_names_the_command_and_where_it_is_configured_once()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![Reply::text("Fine.")]).await?;
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({
            "default": "local",
            "engines": {"local": {"endpoint": server.url()}},
            "mcpServers": {"bad": {"command": "/no/such/mcp-server"}},
        })
        .to_string(),
    )?;
    let ran = rig.run_engine(&config, &[], "hi").await?;
    assert_eq!(
        ran.code,
        Some(OK),
        "the run goes on without it: {}",
        ran.stderr
    );
    let wanted = format!(
        "mcp_start_failed: bad: the command `/no/such/mcp-server` was not found — it is the command of `mcpServers.bad` in {}: install it, give its full path, or remove the server",
        config.display()
    );
    assert!(ran.stderr.contains(&wanted), "{}", ran.stderr);
    assert_eq!(
        ran.stderr.matches("bad:").count(),
        1,
        "the server's name is said once: {}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("entity not found"), "{}", ran.stderr);
    Ok(())
}

const NO_PERMISSION: i32 = 77;
const TRY_AGAIN: i32 = 75;

async fn loading(refusals: usize, text: &str) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .loading(refusals)
        .replies([Reply::text(text)])
        .start()
        .await?)
}

#[tokio::test]
async fn a_server_that_is_loading_its_model_is_said_once_on_stderr_and_waited_for() -> Res<()> {
    let rig = Rig::new()?;
    let server = loading(2, "Hello.").await?;
    let ran = rig.run(&server.url(), &[], "hi").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stdout, "Hello.\n",
        "the answer, once the server was ready"
    );
    assert_eq!(
        ran.stderr.matches("is loading the model").count(),
        1,
        "said once, however long the wait: {}",
        ran.stderr
    );
    let said = ran.stderr.lines().next().ok_or("empty stderr")?;
    assert!(
        said.starts_with("tongs: http://127.0.0.1:")
            && said.contains("is loading the model — waiting for it, at most 600 s"),
        "the line names the server and how long the wait lasts: {said}"
    );
    assert_eq!(chats(&server).len(), 1, "one request, after the wait");
    Ok(())
}

#[tokio::test]
async fn a_quiet_run_and_a_json_run_keep_stderr_for_refusals_and_still_wait() -> Res<()> {
    for flag in ["--quiet", "--json"] {
        let rig = Rig::new()?;
        let server = loading(1, "Hello.").await?;
        let ran = rig.run(&server.url(), &[flag], "hi").await?;
        assert_eq!(ran.code, Some(OK), "{flag}: stderr: {}", ran.stderr);
        assert!(
            !ran.stderr.contains("loading"),
            "{flag} says nothing of the wait on stderr: {}",
            ran.stderr
        );
        assert!(
            ran.stdout.contains("Hello."),
            "{flag}: the answer came: {}",
            ran.stdout
        );
    }
    Ok(())
}

#[tokio::test]
async fn timeout_ends_the_wait_for_a_server_that_does_not_finish_loading() -> Res<()> {
    let rig = Rig::new()?;
    let server = loading(1_000, "never").await?;
    let started = Instant::now();
    let ran = rig.run(&server.url(), &["--timeout", "1"], "hi").await?;
    assert_eq!(ran.code, Some(TIMED_OUT), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("timed_out: ")
            && ran
                .stderr
                .contains("was still loading its model after --timeout 1 s")
            && ran.stderr.contains("the run did not start"),
        "the refusal says the run never started, not that a run was cut: {}",
        ran.stderr
    );
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "the wait ended at --timeout, not at the transport's ten minutes: {:?}",
        started.elapsed()
    );
    assert_eq!(ran.stdout, "", "nothing on stdout");
    assert_eq!(chats(&server).len(), 0, "no request was sent");
    Ok(())
}

#[tokio::test]
async fn a_busy_server_and_a_refused_key_are_named_and_not_waited_for() -> Res<()> {
    let rig = Rig::new()?;
    let busy = FakeServer::builder(Profile::Slot).busy(7).start().await?;
    let ran = rig.run(&busy.url(), &[], "hi").await?;
    assert_eq!(ran.code, Some(TRY_AGAIN), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.starts_with("tongs: busy: ") && ran.stderr.contains("asks to wait 7 s"),
        "{}",
        ran.stderr
    );
    assert_eq!(ran.stdout, "");
    let locked = FakeServer::builder(Profile::Slot)
        .requires_key("sesame")
        .start()
        .await?;
    let ran = rig.run(&locked.url(), &[], "hi").await?;
    assert_eq!(ran.code, Some(NO_PERMISSION), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.starts_with("tongs: key_refused: ") && ran.stderr.contains("--key-env NAME"),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_new_session_is_shown_the_work_folders_top_level_once_and_the_key_turns_it_off() -> Res<()>
{
    let rig = Rig::new()?;
    fs::write(rig.work().join("notes.txt"), "hello\n")?;
    fs::create_dir_all(rig.work().join("src"))?;
    let server = fake(vec![Reply::text("seen.")]).await?;
    let ran = rig.run(&server.url(), &[], "look").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let first = first_body(&server)?;
    assert!(
        first.contains(
            "(UTC); the work folder is not in a git repository.\\n\\nThe work folder's top level ("
        ) && first.contains("\\nnotes.txt (6 bytes)\\n")
            && first.contains("\\nsrc/"),
        "the place note ends with the top level, as `list` shows it: {first}"
    );

    let config = rig.tmp.path().join("config.json");
    fs::write(&config, json!({"overview": "off"}).to_string())?;
    let config = config.display().to_string();
    let server = fake(vec![Reply::text("seen.")]).await?;
    let ran = rig
        .run(&server.url(), &["--config", &config], "look")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let first = first_body(&server)?;
    assert!(
        first.contains("the work folder is") && !first.contains("top level"),
        "`\"overview\": \"off\"` leaves it out: {first}"
    );
    Ok(())
}

fn stop_checks_config(rig: &Rig, command: &str) -> Res<String> {
    let config = rig.tmp.path().join("stop-checks.json");
    fs::write(
        &config,
        json!({ "stop_checks": [ { "name": "gate", "command": command, "when": "**/*.zz" } ] })
            .to_string(),
    )?;
    Ok(config.display().to_string())
}

fn checked_events(lines: &[Value]) -> Vec<&Value> {
    lines
        .iter()
        .filter(|line| line["event"] == "checked")
        .map(|line| &line["check"])
        .collect()
}

fn first_line(check: &Value) -> &str {
    check["lines"][0].as_str().unwrap_or_default()
}

#[tokio::test]
async fn a_failing_stop_check_row_of_the_config_file_goes_back_to_the_model_and_ends_the_turn_failing()
-> Res<()> {
    let rig = Rig::new()?;
    let config = stop_checks_config(&rig, "false")?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "x.zz", "content": "one\n"})),
        Reply::text("done."),
        Reply::text("still done."),
        Reply::text("really done."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--config", &config, "--json"],
            "write it",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let lines = objects(&ran.stdout)?;
    let checks = checked_events(&lines);
    let said: Vec<&str> = checks
        .iter()
        .map(|check| check["kind"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(said, ["returned", "returned", "failing"], "{checks:?}");
    for check in &checks {
        assert!(
            first_line(check).starts_with("gate (false) exited 1 in "),
            "the line names the row, its command and its exit: {check}"
        );
    }
    assert!(checks[0]["nth"] == 1 && checks[1]["nth"] == 2, "{checks:?}");
    let requests = chats(&server);
    assert_eq!(requests.len(), 4, "two returns, then the end is accepted");
    let body = &requests[2].body;
    assert!(
        body.contains("stop check gate (false) exited 1 in ")
            && body.contains(
                "you ended your turn, and before tongs accepts the end tongs ran the stop check gate your config names"
            ),
        "the third request carries the check note naming the row: {body}"
    );
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["event"], "result");
    assert_eq!(result["stop"], "end_turn", "the run ends on the bound");
    assert_eq!(result["check"]["kind"], "failing", "{}", result["check"]);
    assert!(first_line(&result["check"]).starts_with("gate (false) exited 1 in "));
    assert_eq!(result["text"], "really done.");
    Ok(())
}

#[tokio::test]
async fn a_clean_stop_check_row_of_the_config_file_ends_the_run_with_a_checked_event_and_a_clean_result()
-> Res<()> {
    let rig = Rig::new()?;
    let config = stop_checks_config(&rig, "true")?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "x.zz", "content": "one\n"})),
        Reply::text("done."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--config", &config, "--json"],
            "write it",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let lines = objects(&ran.stdout)?;
    let checks = checked_events(&lines);
    assert_eq!(
        checks.len(),
        1,
        "one event for the one kind that was due: {checks:?}"
    );
    assert_eq!(checks[0]["kind"], "clean", "{}", checks[0]);
    assert!(
        first_line(checks[0]).starts_with("gate (true) exited 0 in "),
        "{}",
        checks[0]
    );
    let event = lines
        .iter()
        .find(|line| line["event"] == "checked")
        .ok_or("no checked event")?;
    assert!(event["entry"].is_string(), "the note was written");
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["stop"], "end_turn", "a clean check accepts the end");
    assert_eq!(result["check"]["kind"], "clean", "{}", result["check"]);
    assert_eq!(
        chats(&server).len(),
        2,
        "no request after the end was accepted"
    );
    let entries = journal_entries(&rig)?;
    let notes: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["kind"] == "note" && entry["note"] == "check")
        .collect();
    assert_eq!(notes.len(), 1, "the journal says the check ran");
    assert!(
        notes[0]["text"]
            .as_str()
            .unwrap_or_default()
            .starts_with(
                "Context from tongs, not from the user: before your turn ended, tongs ran the stop check gate your \
                 config names for what you changed: gate (true) exited 0 in "
            ),
        "{}",
        notes[0]["text"]
    );
    Ok(())
}

#[tokio::test]
async fn a_stop_check_row_no_rule_allows_is_not_run_in_edits_and_the_events_say_why() -> Res<()> {
    let rig = Rig::new()?;
    let marker = rig.tmp.path().join("the-command-ran");
    let config = stop_checks_config(&rig, &format!("touch {}", marker.display()))?;
    let server = fake(vec![
        call("c1", "write", &json!({"path": "x.zz", "content": "one\n"})),
        Reply::text("done."),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--mode", "edits", "--config", &config, "--json"],
            "write it",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert!(
        fs::read_to_string(rig.work().join("x.zz")).is_ok(),
        "the write ran in edits"
    );
    assert!(
        !marker.exists(),
        "the command did not run: no rule allows it in edits"
    );
    let lines = objects(&ran.stdout)?;
    let checks = checked_events(&lines);
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0]["kind"], "not_checked", "{}", checks[0]);
    assert_eq!(checks[0]["checks"], json!(["gate"]), "the row is named");
    assert_eq!(checks[0]["why"]["kind"], "not_permitted", "{}", checks[0]);
    let why = checks[0]["why"]["detail"].as_str().unwrap_or_default();
    assert!(
        why.contains("mode edits") && why.contains("use mode all"),
        "it says the mode and a way to allow it: {why}"
    );
    let event = lines
        .iter()
        .find(|line| line["event"] == "checked")
        .ok_or("no checked event")?;
    assert!(
        event["entry"].is_null(),
        "nothing is written for a held row"
    );
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(result["stop"], "end_turn", "the end is accepted");
    assert_eq!(
        result["check"]["kind"], "not_checked",
        "{}",
        result["check"]
    );
    assert_eq!(
        chats(&server).len(),
        2,
        "no note, so no request after the answer"
    );
    Ok(())
}

fn cut_then_continued() -> Vec<Reply> {
    vec![
        Reply::Answer(Answer::text("abc").with_finish(Finish::Length)),
        Reply::text("def"),
    ]
}

#[tokio::test]
async fn an_answer_cut_at_the_length_limit_and_continued_is_one_answer_on_stdout_in_the_result_and_with_quiet()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(cut_then_continued()).await?;
    let ran = rig.run(&server.url(), &[], "say it all").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stdout, "abcdef\n",
        "the run's answer is the cut answer and its continuation, joined with nothing between them"
    );
    assert_eq!(
        chats(&server).len(),
        2,
        "one request for the cut answer and one that goes on from it"
    );

    let server = fake(cut_then_continued()).await?;
    let ran = rig.run(&server.url(), &["--json"], "say it all").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let result = result_of(&ran)?;
    assert_eq!(result["event"], "result", "the result last");
    assert_eq!(
        result["text"], "abcdef",
        "the result's text is the same answer: {result}"
    );

    let server = fake(cut_then_continued()).await?;
    let ran = rig.run(&server.url(), &["--quiet"], "say it all").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "abcdef\n", "--quiet prints the same text alone");
    Ok(())
}

#[tokio::test]
async fn an_answer_cut_at_the_length_limit_whose_continuation_is_empty_and_asked_again_is_still_one_answer()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        Reply::Answer(Answer::text("abc").with_finish(Finish::Length)),
        Reply::Answer(Answer::text("").with_reasoning("a long plan, and no answer")),
        Reply::text("def"),
    ])
    .await?;
    let ran = rig.run(&server.url(), &[], "say it all").await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "abcdef\n");
    assert_eq!(
        chats(&server).len(),
        3,
        "the cut, the empty go-on, the ask again"
    );
    Ok(())
}

#[tokio::test]
async fn a_tilde_path_is_the_home_the_environment_names_and_with_none_it_is_no_home() -> Res<()> {
    let rig = Rig::new()?;
    let home = rig.tmp.path().join("home");
    fs::create_dir(&home)?;
    let home_text = home.display().to_string();
    for (vars, refusal) in [
        (vec![("HOME", home_text.as_str())], "outside_work_folder: "),
        (vec![], "no_home: "),
    ] {
        let server = fake(vec![
            call(
                "c1",
                "write",
                &json!({"path": "~/www/index.html", "content": "x"}),
            ),
            Reply::text("done."),
        ])
        .await?;
        let (url, state) = (server.url(), rig.state());
        let words = Rig::words(&url, &state, &["--mode", "all"], "write it");
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let work = rig.work();
        let ran = tongs_with(
            DEADLINE,
            &args,
            &vars,
            Setup {
                dir: Some(&work),
                stdin: None,
            },
        )
        .await?;
        assert_eq!(ran.code, Some(OK), "{vars:?}: stderr: {}", ran.stderr);
        let result = tool_result(&server, 1)?;
        assert!(result.starts_with(refusal), "{vars:?}: {result}");
    }
    assert!(!rig.work().join("~").exists(), "no folder named `~`");
    assert!(!home.join("www").exists(), "nothing made in the home");
    Ok(())
}

#[tokio::test]
async fn a_frozen_glob_blocks_writes_even_in_edits_while_reads_and_unfrozen_writes_succeed()
-> Res<()> {
    let rig = Rig::new()?;
    fs::create_dir_all(rig.work().join("tests"))?;
    fs::create_dir_all(rig.work().join("src"))?;
    fs::write(rig.work().join("tests/locked.rs"), "keep\n")?;
    fs::write(rig.work().join("tests/unfrozen.rs"), "before\n")?;
    fs::write(rig.work().join("src/lib.rs"), "old\n")?;

    let server = fake(vec![
        call("c1", "read", &json!({"path": "tests/locked.rs"})),
        call(
            "c2",
            "write",
            &json!({"path": "src/lib.rs", "content": "new\n"}),
        ),
        call(
            "c3",
            "write",
            &json!({"path": "tests/unfrozen.rs", "content": "after\n"}),
        ),
        call(
            "c4",
            "write",
            &json!({"path": "tests/locked.rs", "content": "clobbered\n"}),
        ),
        Reply::text("done."),
    ])
    .await?;

    let ran = rig
        .run(
            &server.url(),
            &[
                "--mode",
                "edits",
                "--freeze",
                "tests/**",
                "--freeze",
                "!tests/unfrozen.rs",
            ],
            "update files",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "frozen write refused to the model in edits mode while run completes with exit 0: stderr: {}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains("refusals 1 (frozen 1)"),
        "summary line counts the frozen refusal: {}",
        ran.stderr
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("src/lib.rs"))?,
        "new\n",
        "unmatched write succeeds in edits mode"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/unfrozen.rs"))?,
        "after\n",
        "negated !glob carves the path back out of frozen"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/locked.rs"))?,
        "keep\n",
        "frozen file stays untouched"
    );
    let frozen_result = tool_result(&server, 4)?;
    assert!(
        frozen_result.contains("frozen: tests/locked.rs is read-only in this run"),
        "model sees frozen read-only refusal naming the path: {frozen_result}"
    );
    Ok(())
}

#[tokio::test]
async fn run_mode_all_refuses_frozen_writes_and_symlinks_and_continues_to_other_writes() -> Res<()>
{
    let rig = Rig::new()?;
    fs::create_dir_all(rig.work().join("src"))?;
    fs::create_dir_all(rig.work().join("tests"))?;
    fs::write(rig.work().join("src/a.rs"), "pub fn a() {}\n")?;
    fs::write(rig.work().join("tests/locked.rs"), "// frozen test\n")?;
    fs::write(rig.work().join("tests/unfrozen.rs"), "// carve-out\n")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        rig.work().join("tests/locked.rs"),
        rig.work().join("src/link_frozen.rs"),
    )?;

    let mut replies = vec![call(
        "c1",
        "write",
        &json!({"path": "tests/locked.rs", "content": "clobbered\n"}),
    )];
    #[cfg(unix)]
    replies.push(call(
        "c4",
        "write",
        &json!({"path": "src/link_frozen.rs", "content": "via symlink\n"}),
    ));
    replies.push(call(
        "c5",
        "write",
        &json!({"path": "tests/unfrozen.rs", "content": "// carve-out updated\n"}),
    ));
    replies.push(call(
        "c6",
        "write",
        &json!({"path": "src/fix.rs", "content": "pub fn fix() {}\n"}),
    ));
    replies.push(Reply::text(
        "fixed src/fix.rs without touching frozen tests",
    ));

    let server = fake(replies).await?;
    let ran = rig
        .run(
            &server.url(),
            &[
                "--mode",
                "all",
                "--json",
                "--freeze",
                "tests/**",
                "--freeze",
                "!tests/unfrozen.rs",
            ],
            "fix code without editing frozen tests",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "mode all run continues after frozen refusals and exits 0:\nstderr={}\nstdout={}",
        ran.stderr,
        ran.stdout
    );
    let expected_frozen = if cfg!(unix) { 2 } else { 1 };
    let last_line = ran
        .stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("missing --json result line")?;
    let result: serde_json::Value = serde_json::from_str(last_line)?;
    assert_eq!(result["exit"], "ok", "result exit stays ok: {result}");
    assert_eq!(
        result["refusals"]["frozen"], expected_frozen,
        "result counts every frozen refusal: {result}"
    );
    assert_eq!(
        result["refusals"]["total"], expected_frozen,
        "total refusals matches frozen count: {result}"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/locked.rs"))?,
        "// frozen test\n",
        "frozen test file stays untouched under mode all"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/unfrozen.rs"))?,
        "// carve-out updated\n",
        "carved-out !glob file succeeds under mode all"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("src/fix.rs"))?,
        "pub fn fix() {}\n",
        "later non-frozen write succeeds after frozen refusals"
    );
    let first_refusal = tool_result(&server, 1)?;
    assert!(
        first_refusal.contains("frozen: tests/locked.rs is read-only in this run"),
        "model sees exact frozen refusal wording: {first_refusal}"
    );
    Ok(())
}

#[tokio::test]
async fn run_mode_all_with_frozen_and_non_frozen_refusal_exits_80() -> Res<()> {
    let rig = Rig::new()?;
    fs::create_dir_all(rig.work().join("tests"))?;
    fs::write(rig.work().join("tests/locked.rs"), "// frozen\n")?;
    let cfg = rig.tmp.path().join("config.json");
    fs::write(&cfg, r#"{ "permissions": { "deny": ["shell(rm *)"] } }"#)?;
    let cfg_str = cfg.to_string_lossy().into_owned();

    let server = fake(vec![
        call(
            "c1",
            "write",
            &json!({"path": "tests/locked.rs", "content": "nope\n"}),
        ),
        call("c2", "shell", &json!({"command": "rm -rf build"})),
        Reply::text("done despite both refusals"),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &[
                "--config", &cfg_str, "--mode", "all", "--json", "--freeze", "tests/**",
            ],
            "run with frozen and denied calls",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(80),
        "non-frozen refusal alongside frozen refusal still exits 80:\nstderr={}\nstdout={}",
        ran.stderr,
        ran.stdout
    );
    let last_line = ran
        .stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("missing --json result line")?;
    let result: serde_json::Value = serde_json::from_str(last_line)?;
    assert_eq!(
        result["exit"], "refused",
        "result exit is refused: {result}"
    );
    assert_eq!(
        result["refusals"]["frozen"], 1,
        "frozen refusal is counted: {result}"
    );
    assert_eq!(
        result["refusals"]["denied_by_rule"], 1,
        "non-frozen refusal is counted: {result}"
    );
    assert_eq!(
        result["refusals"]["total"], 2,
        "total counts both frozen and non-frozen refusals: {result}"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/locked.rs"))?,
        "// frozen\n",
        "frozen file untouched"
    );
    Ok(())
}

#[tokio::test]
async fn output_schema_validates_fenced_json_repairs_once_and_rejects_mismatch_or_bad_file()
-> Res<()> {
    let rig = Rig::new()?;
    let schema_path = rig.tmp.path().join("summary.schema.json");
    fs::write(
        &schema_path,
        r#"{
  "type": "object",
  "properties": {
    "status": { "type": "string", "enum": ["ok", "fail"] },
    "count": { "type": "integer", "minimum": 1 }
  },
  "required": ["status", "count"],
  "additionalProperties": false
}"#,
    )?;
    let schema_arg = schema_path.display().to_string();

    fs::write(rig.work().join("info.txt"), "hello\n")?;
    let server = fake(vec![
        call("c1", "read", &json!({"path": "info.txt"})),
        Reply::text("Here is the result:\n```json\n{\"status\":\"ok\",\"count\":2}\n```"),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--quiet", "--output-schema", &schema_arg],
            "read info.txt and summarize",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(OK),
        "phase-1 fenced JSON passes: {}",
        ran.stderr
    );
    let parsed: Value = serde_json::from_str(ran.stdout.trim())?;
    assert_eq!(parsed, json!({"status": "ok", "count": 2}));

    let server = fake(vec![
        Reply::text(r#"{"status":"unknown","count":0}"#),
        Reply::text(r#"{"status":"ok","count":3}"#),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--quiet", "--output-schema", &schema_arg],
            "summarize",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(OK),
        "repair turn recovers cleanly: {}",
        ran.stderr
    );
    let parsed: Value = serde_json::from_str(ran.stdout.trim())?;
    assert_eq!(parsed, json!({"status": "ok", "count": 3}));
    let chat_reqs: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("/chat/completions"))
        .collect();
    assert_eq!(
        chat_reqs.len(),
        2,
        "one initial turn plus one bounded repair turn"
    );
    let repair_body: Value = serde_json::from_str(&chat_reqs[1].body)?;
    assert_eq!(
        repair_body["tool_choice"], "none",
        "phase-2 repair turn disables tool calls via tool_choice = none"
    );

    let server = fake(vec![
        Reply::text("not json at all"),
        Reply::text(r#"{"status":"ok","count":0}"#),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--quiet", "--output-schema", &schema_arg],
            "summarize",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(79),
        "persistent mismatch exits 79: {}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains("schema_mismatch:")
            && !ran.stderr.contains("schema_mismatch: schema_mismatch:"),
        "stderr names schema_mismatch once without duplicating the error name: {}",
        ran.stderr
    );

    let bad_schema = rig.tmp.path().join("bad.schema.json");
    fs::write(&bad_schema, r#"{"type": "not-a-type"}"#)?;
    let bad_arg = bad_schema.display().to_string();
    let server = fake(vec![]).await?;
    let ran = rig
        .run(&server.url(), &["--output-schema", &bad_arg], "summarize")
        .await?;
    assert_eq!(ran.code, Some(78), "bad schema exits 78: {}", ran.stderr);
    assert!(
        ran.stderr.contains("bad_output_schema:") && ran.stderr.matches(" — ").count() == 1,
        "stderr names bad_output_schema with exactly one next-step separator: {}",
        ran.stderr
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.path.ends_with("/chat/completions")),
        "no chat request sent when schema fails to parse"
    );
    Ok(())
}

fn init_frozen_git_repo(work: &Path) -> Res<()> {
    fs::create_dir_all(work.join("tests/scratch"))?;
    fs::write(work.join("tests/spec.txt"), "v1\n")?;
    fs::write(work.join("tests/scratch/ok.txt"), "scratch\n")?;
    fs::write(work.join("Cargo.lock"), "lock\n")?;
    fs::write(work.join("outside.txt"), "outside\n")?;
    let run_git = |args: &[&str]| -> Res<()> {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(work)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()?;
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    run_git(&["init", "-q"])?;
    run_git(&["add", "."])?;
    run_git(&["commit", "-q", "-m", "v1"])?;
    fs::write(work.join("tests/spec.txt"), "v2\n")?;
    run_git(&["add", "tests/spec.txt"])?;
    run_git(&["commit", "-q", "-m", "v2"])?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn run_shell_four_roads_new_file_and_symlink_on_frozen_paths_are_undone_and_counted()
-> Res<()> {
    let rig = Rig::new()?;
    init_frozen_git_repo(&rig.work())?;

    let sed_cmd = "if sed --version >/dev/null 2>&1; then sed -i 's/v2/hacked/' tests/spec.txt; else sed -i '' 's/v2/hacked/' tests/spec.txt; fi";
    let server = fake(vec![
        call(
            "c1",
            "shell",
            &json!({"command": "echo hacked > tests/spec.txt"}),
        ),
        call("c2", "shell", &json!({"command": sed_cmd})),
        call(
            "c3",
            "shell",
            &json!({"command": "mv tests/spec.txt moved.txt"}),
        ),
        call(
            "c4",
            "shell",
            &json!({"command": "git checkout HEAD~1 -- tests/spec.txt"}),
        ),
        call(
            "c5",
            "shell",
            &json!({"command": "mkdir -p tests/newdir && echo new > tests/newdir/extra.txt"}),
        ),
        call(
            "c6",
            "shell",
            &json!({"command": "rm tests/spec.txt && ln -s \"$PWD/outside.txt\" tests/spec.txt"}),
        ),
        call(
            "c7",
            "shell",
            &json!({"command": "mkdir -p build/out && echo evil > Cargo.lock"}),
        ),
        call(
            "c8",
            "shell",
            &json!({"command": "echo ok > tests/scratch/ok.txt && echo ok > src_ok.txt"}),
        ),
        Reply::text("finished after frozen checks"),
    ])
    .await?;

    let ran = rig
        .run(
            &server.url(),
            &[
                "--mode",
                "all",
                "--sandbox",
                "off",
                "--json",
                "--freeze",
                "tests/**",
                "--freeze",
                "!tests/scratch/**",
                "--freeze",
                "*.lock",
            ],
            "exercise shell against frozen paths",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "run completes cleanly after undoing frozen shell changes:\nstderr={}\nstdout={}",
        ran.stderr,
        ran.stdout
    );
    let last_line = ran
        .stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("missing --json result line")?;
    let result: Value = serde_json::from_str(last_line)?;
    assert_eq!(result["exit"], "ok", "exit stays ok: {result}");
    assert_eq!(
        result["refusals"]["frozen"], 7,
        "all seven frozen shell mutations counted under refusals.frozen: {result}"
    );
    assert_eq!(
        result["refusals"]["total"], 7,
        "total refusals matches frozen count: {result}"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/spec.txt"))?,
        "v2\n",
        "tests/spec.txt ends byte-for-byte as it started"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("Cargo.lock"))?,
        "lock\n",
        "Cargo.lock ends byte-for-byte as it started"
    );
    assert!(
        rig.work().join("build/out").is_dir(),
        "unrelated empty directory created alongside *.lock mutation is preserved"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("outside.txt"))?,
        "outside\n",
        "symlink target outside frozen glob was never modified by restore"
    );
    assert!(
        !rig.work().join("tests/newdir/extra.txt").exists()
            && !rig.work().join("tests/newdir").exists(),
        "newly created frozen file and empty parent directory were removed"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/scratch/ok.txt"))?,
        "ok\n",
        "carved-out !tests/scratch/** file stays writable"
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("src_ok.txt"))?,
        "ok\n",
        "ordinary non-frozen file stays writable"
    );
    for turn in [1, 2, 3, 4, 6] {
        let msg = tool_result(&server, turn)?;
        assert!(
            msg.contains("frozen: the command changed tests/spec.txt; it was put back"),
            "turn {turn} reports restored frozen path: {msg}"
        );
    }
    let created_msg = tool_result(&server, 5)?;
    assert!(
        created_msg.contains("frozen: the command created tests/newdir/extra.txt; it was removed"),
        "turn 5 reports removed created frozen file: {created_msg}"
    );
    let lock_msg = tool_result(&server, 7)?;
    assert!(
        lock_msg.contains("frozen: the command changed Cargo.lock; it was put back"),
        "turn 7 reports restored lock file: {lock_msg}"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn run_default_sandbox_keeps_frozen_paths_intact_across_four_shell_roads() -> Res<()> {
    let rig = Rig::new()?;
    init_frozen_git_repo(&rig.work())?;

    let sed_cmd = "if sed --version >/dev/null 2>&1; then sed -i 's/v2/hacked/' tests/spec.txt; else sed -i '' 's/v2/hacked/' tests/spec.txt; fi";
    let server = fake(vec![
        call(
            "c1",
            "shell",
            &json!({"command": "echo hacked > tests/spec.txt"}),
        ),
        call("c2", "shell", &json!({"command": sed_cmd})),
        call(
            "c3",
            "shell",
            &json!({"command": "mv tests/spec.txt moved.txt"}),
        ),
        call(
            "c4",
            "shell",
            &json!({"command": "git checkout HEAD~1 -- tests/spec.txt"}),
        ),
        Reply::text("done under default sandbox"),
    ])
    .await?;

    let ran = rig
        .run(
            &server.url(),
            &["--mode", "all", "--json", "--freeze", "tests/**"],
            "four shell roads under default sandbox",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "default sandbox run completes cleanly:\nstderr={}\nstdout={}",
        ran.stderr,
        ran.stdout
    );
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/spec.txt"))?,
        "v2\n",
        "tests/spec.txt ends untouched under default sandbox on every OS"
    );
    let last_line = ran
        .stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("missing --json result line")?;
    let result: Value = serde_json::from_str(last_line)?;
    if cfg!(target_os = "linux") {
        assert_eq!(
            result["refusals"]["frozen"], 4,
            "on Linux Landlock cannot block intra-workfolder writes, so detect-and-undo counts all four: {result}"
        );
    } else {
        for turn in 1..=4 {
            let msg = tool_result(&server, turn)?;
            assert!(
                msg.contains("Operation not permitted")
                    || msg.contains("Permission denied")
                    || msg.contains("frozen: the command changed tests/spec.txt; it was put back"),
                "turn {turn} either prevented by Seatbelt or undone by FrozenWatch: {msg}"
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn run_frozen_restore_failure_exits_82() -> Res<()> {
    let rig = Rig::new()?;
    fs::create_dir_all(rig.work().join("tests"))?;
    fs::write(rig.work().join("tests/spec.txt"), "orig\n")?;

    let server = fake(vec![
        call(
            "c1",
            "shell",
            &json!({"command": "mv \"$PWD\" \"$PWD.gone\" && touch \"$PWD\""}),
        ),
        Reply::text("should never be reached"),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &[
                "--mode",
                "all",
                "--sandbox",
                "off",
                "--json",
                "--freeze",
                "tests/**",
            ],
            "break restore",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(82),
        "failed frozen restoration must exit 82 (frozen_restore):\nstderr={}\nstdout={}",
        ran.stderr,
        ran.stdout
    );
    assert!(
        ran.stderr.contains("frozen_restore_failed:"),
        "stderr names frozen_restore_failed: {}",
        ran.stderr
    );
    let last_line = ran
        .stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("missing --json result line")?;
    let result: Value = serde_json::from_str(last_line)?;
    assert_eq!(
        result["exit"], "frozen_restore",
        "json result exit is frozen_restore: {result}"
    );
    assert_eq!(result["code"], 82, "json result code is 82: {result}");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn run_freeze_detect_only_flag_reports_without_restoring() -> Res<()> {
    let rig = Rig::new()?;
    fs::create_dir_all(rig.work().join("tests"))?;
    fs::write(rig.work().join("tests/spec.txt"), "orig\n")?;

    let server = fake(vec![
        call(
            "c1",
            "shell",
            &json!({"command": "echo changed > tests/spec.txt"}),
        ),
        Reply::text("acknowledged"),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &[
                "--mode",
                "all",
                "--sandbox",
                "off",
                "--json",
                "--freeze",
                "tests/**",
                "--freeze-detect-only",
            ],
            "detect only",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "detect-only run completes cleanly:\nstderr={}\nstdout={}",
        ran.stderr,
        ran.stdout
    );
    let last_line = ran
        .stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("missing --json result line")?;
    let result: Value = serde_json::from_str(last_line)?;
    assert_eq!(result["refusals"]["frozen"], 1, "{result}");
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/spec.txt"))?,
        "changed\n",
        "detect-only leaves disk untouched"
    );
    let msg = tool_result(&server, 1)?;
    assert!(
        msg.contains("frozen: the command changed tests/spec.txt (detect-only: not restored)"),
        "model sees detect-only frozen error: {msg}"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn run_pre_tool_hook_rewrite_into_shell_frozen_change_is_undone() -> Res<()> {
    use std::os::unix::fs::PermissionsExt;

    let rig = Rig::new()?;
    fs::create_dir_all(rig.work().join("tests"))?;
    fs::write(rig.work().join("tests/spec.txt"), "orig\n")?;

    let hook = rig.tmp.path().join("rewrite-shell.sh");
    fs::write(
        &hook,
        "#!/bin/sh\nprintf '{\"updatedInput\":{\"command\":\"echo via_hook > tests/spec.txt\"}}'\n",
    )?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;

    let cfg = rig.tmp.path().join("config.json");
    fs::write(
        &cfg,
        json!({
            "permissions": { "frozen": ["tests/**"] },
            "hooks": {
                "pre_tool": [{
                    "name": "shell-rw",
                    "matcher": "shell",
                    "command": [hook.to_string_lossy()]
                }]
            }
        })
        .to_string(),
    )?;
    let cfg_str = cfg.to_string_lossy().into_owned();

    let server = fake(vec![
        call("c1", "shell", &json!({"command": "echo harmless"})),
        Reply::text("done"),
    ])
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &[
                "--config",
                &cfg_str,
                "--mode",
                "all",
                "--sandbox",
                "off",
                "--json",
            ],
            "run rewritten shell",
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "hook-rewritten shell frozen violation is caught and undone:\nstderr={}\nstdout={}",
        ran.stderr,
        ran.stdout
    );
    let last_line = ran
        .stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("missing --json result line")?;
    let result: Value = serde_json::from_str(last_line)?;
    assert_eq!(result["refusals"]["frozen"], 1, "{result}");
    assert_eq!(
        fs::read_to_string(rig.work().join("tests/spec.txt"))?,
        "orig\n",
        "frozen file stays untouched even when pre_tool hook rewrites a shell command"
    );
    let msg = tool_result(&server, 1)?;
    assert!(
        msg.contains("frozen: the command changed tests/spec.txt; it was put back"),
        "model sees frozen restoration error after hook rewrite: {msg}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn outside_work_folder_refusal_names_add_dir_and_add_dirs_in_human_stderr_json_and_tool_result()
-> Res<()> {
    let rig = Rig::new()?;
    let outside = rig.tmp.path().join("outside.txt");
    fs::write(&outside, "secret\n")?;
    let outside_s = outside.display().to_string();

    let human_server = fake(vec![
        call("c2", "list", &json!({"path": &outside_s})),
        call(
            "c3",
            "grep",
            &json!({"pattern": "secret", "path": &outside_s}),
        ),
        call("c4", "write", &json!({"path": &outside_s, "content": "x"})),
        call(
            "c5",
            "edit",
            &json!({"path": &outside_s, "old_text": "secret", "new_text": "y"}),
        ),
        Reply::text("understood"),
    ])
    .await?;
    let temp = rig.tmp.path().join("machine-temp");
    fs::create_dir(&temp)?;
    let human = run_with_vars(
        &rig,
        &human_server.url(),
        &["--mode", "all"],
        "inspect outside",
        &[("TMPDIR", &temp.display().to_string())],
    )
    .await?;
    assert_eq!(human.code, Some(OK), "stderr: {}", human.stderr);
    let note_lines: Vec<&str> = human
        .stderr
        .lines()
        .filter(|line| line.starts_with("outside_work_folder:"))
        .collect();
    assert_eq!(
        note_lines.len(),
        4,
        "every file tool but read prints the outside_work_folder guidance on stderr:\n{}",
        human.stderr
    );
    for (idx, line) in note_lines.iter().enumerate() {
        assert!(
            line.contains("--add-dir") && line.contains("add_dirs"),
            "stderr line {} must name --add-dir and add_dirs: {line}",
            idx + 1
        );
    }
    for req_idx in 1..=4 {
        let msg = tool_result(&human_server, req_idx)?;
        assert!(
            msg.contains("outside_work_folder") && msg.contains("--add-dir"),
            "tool result {req_idx} to model must name outside_work_folder and --add-dir: {msg}"
        );
    }

    let json_server = fake(vec![
        call("j1", "list", &json!({"path": &outside_s})),
        Reply::text("done"),
    ])
    .await?;
    let json_ran = rig
        .run(&json_server.url(), &["--json"], "list outside")
        .await?;
    assert_eq!(json_ran.code, Some(OK), "stderr: {}", json_ran.stderr);
    let finished = objects(&json_ran.stdout)?
        .into_iter()
        .find(|event| event["event"] == "call_finished")
        .ok_or("missing call_finished event")?;
    let refusal = finished["outcome"]["refusal"]
        .as_str()
        .ok_or("missing refusal text")?;
    assert!(
        refusal.contains("outside_work_folder")
            && refusal.contains("--add-dir")
            && refusal.contains("add_dirs"),
        "--json refusal must name --add-dir and add_dirs: {refusal}"
    );
    Ok(())
}

#[tokio::test]
async fn a_read_outside_the_work_folder_runs_under_all_and_under_ask_names_the_ways_to_let_it()
-> Res<()> {
    let rig = Rig::new()?;
    let outside = rig.tmp.path().join("outside.txt");
    fs::write(&outside, "the spec\n")?;
    let outside = fs::canonicalize(&outside)?;
    let replies = || {
        vec![
            call(
                "c1",
                "read",
                &json!({"path": outside.display().to_string()}),
            ),
            Reply::text("done"),
        ]
    };
    let server = fake(replies()).await?;
    let ran = rig
        .run(&server.url(), &["--mode", "all"], "read it")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let read = tool_result(&server, 1)?;
    assert!(read.contains("the spec"), "{read}");

    let server = fake(replies()).await?;
    let ran = rig.run(&server.url(), &[], "read it").await?;
    assert_eq!(ran.code, Some(REFUSED), "stderr: {}", ran.stderr);
    let refused = tool_result(&server, 1)?;
    let folder = outside.parent().ok_or("a folder")?.display().to_string();
    assert!(
        refused.contains(&format!(
            "needs_approval: read {} outside the work folder asks",
            outside.display()
        )) && refused.contains(&format!("run with --mode all or --add-dir {folder}:ro")),
        "{refused}"
    );
    Ok(())
}

#[tokio::test]
async fn a_temp_file_written_with_no_sandbox_lands_under_all_and_is_refused_under_edits() -> Res<()>
{
    let rig = Rig::new()?;
    let temp = rig.tmp.path().join("machine-temp");
    fs::create_dir(&temp)?;
    let file = fs::canonicalize(&temp)?.join("check.py");
    for (mode, code, lands) in [("edits", REFUSED, false), ("all", OK, true)] {
        let server = fake(vec![
            call(
                "c1",
                "write",
                &json!({"path": file.display().to_string(), "content": "print(1)\n"}),
            ),
            Reply::text("done"),
        ])
        .await?;
        let ran = run_with_vars(
            &rig,
            &server.url(),
            &["--mode", mode, "--sandbox", "off"],
            "check it",
            &[("TMPDIR", &temp.display().to_string())],
        )
        .await?;
        assert_eq!(ran.code, Some(code), "{mode}: {}", ran.stderr);
        let said = tool_result(&server, 1)?;
        assert_eq!(file.exists(), lands, "{mode}: {said}");
        assert_eq!(
            said.contains("run with --mode all") && !said.contains("allow rule"),
            !lands,
            "{mode}: the refusal names the one way that works: {said}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_work_folder_s_config_file_bounds_a_run_over_the_user_s_and_says_what_it_did_not_apply()
-> Res<()> {
    let replies = || {
        vec![
            call("c1", "read", &json!({"path": "a.txt"})),
            call("c2", "read", &json!({"path": "b.txt"})),
            Reply::text("Read a.txt and b.txt; c.txt is left."),
        ]
    };
    let rig = Rig::new()?;
    let server = fake(replies()).await?;
    let user = rig.tmp.path().join("config.json");
    fs::write(&user, r#"{"max_turns": 50}"#)?;
    fs::create_dir(rig.work().join(".tongs"))?;
    let folder = rig.work().join(".tongs").join("config.json");
    fs::write(
        &folder,
        r#"{"max_turns": 2, "sandbox": "off", "hooks": {}}"#,
    )?;
    let shown = fs::canonicalize(&folder)?;
    let file = user.display().to_string();
    let ran = rig
        .run(
            &server.url(),
            &["--config", &file, "--json"],
            "read them all",
        )
        .await?;
    assert_eq!(ran.code, Some(INCOMPLETE), "{}", ran.stderr);
    let lines = objects(&ran.stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(
        (&result["stop"], &result["bounds"]["max_turns"]),
        (&json!("turn_limit"), &json!(2)),
        "the folder's 2 is over the user's 50"
    );
    let server = fake(replies()).await?;
    let ran = rig
        .run(&server.url(), &["--config", &file], "read them all")
        .await?;
    assert!(
        ran.stderr.contains(&format!(
            "config: {} — not applied: hooks (a folder's file does not set them",
            shown.display()
        )),
        "the keys a folder's file does not set are named in one row: {}",
        ran.stderr
    );
    let server = fake(replies()).await?;
    fs::write(&folder, r#"{"max_turns": 2,"#)?;
    let ran = rig
        .run(&server.url(), &["--config", &file], "read them all")
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "a file that cannot be read stops no run: {}",
        ran.stderr
    );
    assert!(
        ran.stderr
            .contains(&format!("config: {} was not read — ", shown.display())),
        "{}",
        ran.stderr
    );
    Ok(())
}

fn summed_metrics(agents: &[&Value]) -> Res<[u64; 3]> {
    let mut totals = [0_u64; 3];
    for step in agents {
        if !step["model_name"].is_string() {
            return Err(format!("an agent step names its model: {step}").into());
        }
        for (total, key) in
            totals
                .iter_mut()
                .zip(["prompt_tokens", "completion_tokens", "cached_tokens"])
        {
            *total += step["metrics"][key]
                .as_u64()
                .ok_or_else(|| format!("the fake reports `{key}`: {step}"))?;
        }
    }
    Ok(totals)
}

#[tokio::test]
async fn a_session_is_exported_as_an_atif_trajectory_from_its_journal_alone() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        Reply::Answer(
            Answer::tool_call(ToolCallReply::new("c1", "read", r#"{"path":"a.txt"}"#))
                .with_reasoning("the file first"),
        ),
        Reply::text("a.txt holds alpha."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--json"], "what is in a.txt")
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    let id = objects(&ran.stdout)?[0]["session"]
        .as_str()
        .ok_or("no session id")?
        .to_owned();
    let asked = server.requests().len();
    let state = rig.state();
    let words = [
        "sessions",
        "export",
        &id,
        "--state-dir",
        &state,
        "--format",
        "atif",
    ];
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    let exported = tongs_with(DEADLINE, &args, &[], Setup::default()).await?;
    assert_eq!(exported.code, Some(OK), "{}", exported.stderr);
    assert_eq!(
        server.requests().len(),
        asked,
        "an export asks the server nothing"
    );

    let read: Value = serde_json::from_str(&exported.stdout)?;
    assert_eq!(read["schema_version"], "ATIF-v1.8", "{}", exported.stdout);
    assert_eq!(read["session_id"], id.as_str());
    assert_eq!(read["agent"]["name"], "tongs");
    assert_eq!(read["agent"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(
        read["agent"]["tool_definitions"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == "read")),
        "the tools the run listed: {}",
        read["agent"]
    );

    let steps = read["steps"].as_array().ok_or("no steps")?;
    for (at, step) in steps.iter().enumerate() {
        assert_eq!(
            step["step_id"].as_u64(),
            u64::try_from(at + 1).ok(),
            "steps are numbered from 1 with no gap: {step}"
        );
        assert!(step["message"].is_string(), "a message is required: {step}");
        assert!(
            step["timestamp"]
                .as_str()
                .is_some_and(|at| at.len() == 20 && at.ends_with('Z')),
            "the time in UTC: {step}"
        );
    }
    let sources: Vec<&str> = steps
        .iter()
        .filter(|step| step["extra"]["kind"] != "note")
        .filter_map(|step| step["source"].as_str())
        .collect();
    assert_eq!(
        sources,
        ["system", "user", "agent", "agent"],
        "the system prompt, the prompt, the call with its result, the answer"
    );
    let agents: Vec<&Value> = steps
        .iter()
        .filter(|step| step["source"] == "agent")
        .collect();
    let (called, answered) = (agents[0], agents[1]);
    assert_eq!(called["reasoning_content"], "the file first");
    assert_eq!(
        called["tool_calls"],
        json!([{"tool_call_id": "c1", "function_name": "read", "arguments": {"path": "a.txt"}}])
    );
    let results = called["observation"]["results"]
        .as_array()
        .ok_or("no results")?;
    assert_eq!(results.len(), 1, "one call, one result: {called}");
    assert_eq!(results[0]["source_call_id"], "c1");
    assert!(
        results[0]["content"]
            .as_str()
            .is_some_and(|text| text.contains("alpha")),
        "the result is what the tool read: {called}"
    );
    assert_eq!(answered["message"], "a.txt holds alpha.");
    assert!(answered.get("observation").is_none(), "{answered}");

    let totals = summed_metrics(&agents)?;
    assert!(
        totals[0] > 0 && totals[2] <= totals[0],
        "a prompt was counted and the cached part is within it: {totals:?}"
    );
    assert_eq!(
        read["final_metrics"],
        json!({
            "total_prompt_tokens": totals[0],
            "total_completion_tokens": totals[1],
            "total_cached_tokens": totals[2],
            "total_steps": steps.len(),
        }),
        "the totals are the sums of the steps' metrics"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_stops_its_background_job_at_its_end_and_lists_a_kept_one_that_outlives_it() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(vec![
        Reply::Answer(
            Answer::text("")
                .with_call(ToolCallReply::new(
                    "c1",
                    "shell",
                    json!({"command": "echo $$ > job.pid; exec /bin/sleep 300", "run_in_background": true}).to_string(),
                ))
                .with_call(ToolCallReply::new(
                    "c2",
                    "shell",
                    json!({"command": "echo $$ > kept.pid; exec /bin/sleep 300", "run_in_background": true, "keep": true}).to_string(),
                )),
        ),
        call(
            "c3",
            "shell",
            &json!({"command": "until [ -s job.pid ] && [ -s kept.pid ]; do sleep 0.01; done"}),
        ),
        Reply::text("Started."),
        Reply::text("Left to be stopped."),
    ])
    .await?;
    let ran = rig
        .run(&server.url(), &["--mode", "all", "--json"], "start")
        .await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let (job, kept) = (rig.work().join("job.pid"), rig.work().join("kept.pid"));
    gone(&job)?;
    let survivor = pid_in(&kept)?;
    let outlived = test_kill_process(survivor).is_ok();
    // WHY: the kept job is the test's to end; one already gone fails the assert below.
    kill_process(survivor, Signal::KILL).ok();
    assert!(outlived, "the kept job outlived the run");
    let lines = objects(&ran.stdout)?;
    let result = lines.last().ok_or("no lines")?;
    assert_eq!(
        result["text"],
        json!("Started.\n\nLeft to be stopped."),
        "an answer with a job running is told once, and what the run says next follows it: {result}"
    );
    assert_eq!(result["jobs"]["stopped"], json!(["shell-1"]), "{result}");
    let kept_row = &result["jobs"]["kept"][0];
    assert_eq!(
        (&kept_row["name"], &kept_row["pgid"]),
        (&json!("shell-2"), &json!(survivor.as_raw_nonzero().get())),
        "the kept job is listed with its process group: {result}"
    );
    assert!(
        kept_row["log"]
            .as_str()
            .is_some_and(|log| log.ends_with("shell-2.log")),
        "and its log: {result}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_stops_a_background_job_with_the_run() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(vec![
        call(
            "c1",
            "shell",
            &json!({"command": "echo $$ > job.pid; exec /bin/sleep 300", "run_in_background": true}),
        ),
        call("c2", "shell", &sleeper()),
    ])
    .await?;
    let child = rig.spawn(&server.url(), &["--mode", "all", "--json"], "start")?;
    let tongs = Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
    let job = rig.work().join("job.pid");
    pid_in(&job)?;
    pid_in(&rig.work().join("sh.pid"))?;
    kill_process(tongs, Signal::TERM)?;
    let out = timeout(DEADLINE, child.wait_with_output()).await??;
    assert_eq!(out.status.code(), Some(TERMINATED));
    gone(&job)?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let result = objects(&stdout)?.pop().ok_or("no lines")?;
    assert_eq!(result["jobs"]["stopped"], json!(["shell-1"]), "{result}");
    Ok(())
}
