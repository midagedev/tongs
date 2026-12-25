#![cfg(test)]

mod common;

use std::collections::BTreeSet;
use std::ffi::OsStr;

use tongs_fake::{Answer, DeadPort, FakeServer, Reply, StatusCode};

use common::{DEADLINE, Ran, Res, Tmp, tongs, tongs_with};

async fn run(words: &[&str]) -> Res<Ran> {
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    tongs(DEADLINE, &args, &[]).await
}

fn write(tmp: &Tmp, name: &str, text: &str) -> Res<std::path::PathBuf> {
    let path = tmp.path().join(name);
    std::fs::write(&path, text)?;
    Ok(path)
}

async fn run_script(endpoint: &str, text: &str, more: &[&str]) -> Res<Ran> {
    let tmp = Tmp::new()?;
    let script = write(&tmp, "s.txt", text)?;
    let state = tmp.path().join("state");
    let mut args: Vec<&OsStr> = vec![
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(endpoint),
        OsStr::new("--script"),
        script.as_os_str(),
        OsStr::new("--state-dir"),
        state.as_os_str(),
    ];
    args.extend(more.iter().map(OsStr::new));
    tongs(DEADLINE, &args, &[]).await
}

fn refusal(ran: &Ran, code: i32, name: &str) -> String {
    assert_eq!(ran.code, Some(code), "exit code; stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "", "a refusal prints nothing to stdout");
    assert_eq!(ran.stderr.lines().count(), 1, "one line: {}", ran.stderr);
    assert!(ran.stderr.ends_with('\n'), "ends in a line end");
    assert!(
        ran.stderr.starts_with(&format!("tongs: {name}: ")),
        "wanted `{name}`: {}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains(" — "),
        "it names a next step: {}",
        ran.stderr
    );
    ran.stderr.clone()
}

#[tokio::test]
async fn version_prints_the_crate_version_and_exits_zero() -> Res<()> {
    let ran = run(&["--version"]).await?;
    assert_eq!(ran.code, Some(0));
    assert_eq!(ran.stderr, "");
    let version = env!("CARGO_PKG_VERSION");
    let line = ran
        .stdout
        .strip_suffix('\n')
        .ok_or("the version is one line that ends in a newline")?;
    let rest = line
        .strip_prefix(&format!("tongs {version}"))
        .ok_or_else(|| format!("the line starts `tongs {version}`: {line:?}"))?;
    if !rest.is_empty() {
        let (commit, target) = rest
            .strip_prefix(" (")
            .and_then(|text| text.strip_suffix(')'))
            .and_then(|text| text.split_once(' '))
            .ok_or_else(|| {
                format!("` (<commit> <target>)` or nothing after the version: {rest:?}")
            })?;
        assert!(
            (7..=9).contains(&commit.len())
                && commit
                    .chars()
                    .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "the commit is 7 to 9 lowercase hex digits: {commit:?}"
        );
        assert!(
            target.split('-').count() >= 3
                && target
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'),
            "the target is a triple: {target:?}"
        );
    }
    let expected = match (
        option_env!("TONGS_BUILD_COMMIT"),
        option_env!("TONGS_BUILD_TARGET"),
    ) {
        (Some(commit), Some(target)) => format!(" ({commit} {target})"),
        _ => String::new(),
    };
    assert_eq!(rest, expected, "the line names the build the binary is");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn the_sessions_a_run_leaves_are_the_owners_alone() -> Res<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |path: &std::path::Path| -> Res<u32> {
        Ok(std::fs::metadata(path)?.permissions().mode() & 0o777)
    };
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let tmp = Tmp::new()?;
    let script = write(&tmp, "s.txt", "user hi\n")?;
    let state = tmp.path().join("state");
    let url = server.url();
    let args: Vec<&OsStr> = vec![
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(&url),
        OsStr::new("--script"),
        script.as_os_str(),
        OsStr::new("--state-dir"),
        state.as_os_str(),
    ];
    let ran = tongs(DEADLINE, &args, &[]).await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);

    let sessions = state.join("sessions");
    assert_eq!(mode(&state)?, 0o700, "the state directory the run made");
    assert_eq!(
        mode(&sessions)?,
        0o700,
        "the sessions directory the run made"
    );
    let mut found = 0;
    for entry in std::fs::read_dir(&sessions)? {
        let path = entry?.path();
        if path.join("journal.jsonl").exists() {
            found += 1;
            assert_eq!(mode(&path)?, 0o700, "the session directory");
            assert_eq!(mode(&path.join("journal.jsonl"))?, 0o600, "the journal");
            assert_eq!(mode(&path.join("lock"))?, 0o600, "the lock file");
        }
    }
    assert_eq!(found, 1, "the run left one session");
    Ok(())
}

#[tokio::test]
async fn help_is_complete_on_stdout_and_exits_zero() -> Res<()> {
    for words in [
        &["--help"][..],
        &["-h"],
        &["help"],
        &["run", "--help"],
        &["run", "-h"],
        &["chat", "--help"],
        &["chat", "-h"],
    ] {
        let ran = run(words).await?;
        assert_eq!(ran.code, Some(0), "{words:?}");
        assert_eq!(ran.stderr, "", "{words:?}");
        assert!(
            ran.stdout.contains("exit codes"),
            "{words:?}: {}",
            ran.stdout
        );
    }
    let text = run(&["run", "--help"]).await?.stdout;
    for flag in [
        "--endpoint",
        "--script",
        "--model",
        "--reuse",
        "--exclusive",
        "--state-dir",
        "--key-env",
        "--show",
        "--events",
    ] {
        assert!(text.contains(flag), "`tongs run --help` lacks {flag}");
    }
    let named: Vec<(u8, &str)> = text
        .lines()
        .skip_while(|line| !line.starts_with("exit codes"))
        .skip(1)
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some((words.next()?.parse().ok()?, words.next()?))
        })
        .collect();
    assert_eq!(named.len(), 20, "{named:?}");
    assert_eq!(
        named
            .iter()
            .map(|(code, _)| code)
            .collect::<BTreeSet<_>>()
            .len(),
        20,
        "distinct numbers"
    );
    assert_eq!(
        named
            .iter()
            .map(|(_, name)| name)
            .collect::<BTreeSet<_>>()
            .len(),
        20,
        "distinct names"
    );
    Ok(())
}

#[tokio::test]
async fn chat_help_lists_its_flags_and_its_keys() -> Res<()> {
    let text = run(&["chat", "--help"]).await?.stdout;
    for word in [
        "--endpoint",
        "--session",
        "--new",
        "--work",
        "--no-tools",
        "--theme",
        "--reduced-motion",
        "TONGS_ENDPOINT",
        "Ctrl-C",
        "Esc",
        "always",
    ] {
        assert!(
            text.contains(word),
            "`tongs chat --help` lacks {word}:\n{text}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn chat_refuses_by_name_before_it_takes_the_terminal() -> Res<()> {
    let tmp = Tmp::new()?;
    let state = tmp.path().join("state");
    let state = state.to_str().ok_or("a temporary path that is not UTF-8")?;
    let chat = |more: &[&'static str]| {
        let mut words = vec!["chat", "--state-dir", state];
        words.extend_from_slice(more);
        words
    };
    refusal(&run(&chat(&[])).await?, 64, "no_endpoint");
    let dead = DeadPort::bind()?;
    let endpoint = dead.url();
    let with = |more: &[&'static str]| {
        let mut words = chat(&["--endpoint"]);
        words.push(endpoint.as_str());
        words.extend_from_slice(more);
        words
    };
    refusal(&run(&with(&["--theme", "pink"])).await?, 64, "bad_theme");
    refusal(&run(&with(&["--session", "nope"])).await?, 64, "not_hex");
    refusal(
        &run(&with(&[
            "--session",
            "0123456789abcdef0123456789abcdef",
            "--new",
        ]))
        .await?,
        64,
        "conflicting_flags",
    );
    let text = refusal(
        &run(&with(&["--work", "/no/such/folder/here"])).await?,
        64,
        "bad_root",
    );
    assert!(text.contains("--work /no/such/folder/here"), "{text}");
    refusal(&run(&with(&[])).await?, 78, "not_a_terminal");
    Ok(())
}

#[tokio::test]
async fn typing_nothing_says_what_to_type() -> Res<()> {
    let text = refusal(&run(&[]).await?, 64, "no_command");
    assert!(
        text.contains("`tongs run PROMPT`")
            && text.contains("`tongs chat`")
            && text.contains("tongs --help"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn help_with_a_command_prints_that_commands_help_and_a_wrong_word_is_refused_by_name()
-> Res<()> {
    for command in ["run", "chat", "sessions", "config"] {
        let said = run(&["help", command]).await?;
        let flag = run(&[command, "--help"]).await?;
        assert_eq!(
            said.code,
            Some(0),
            "`tongs help {command}`: {}",
            said.stderr
        );
        assert_eq!(
            said.stdout, flag.stdout,
            "`tongs help {command}` prints what `tongs {command} --help` does"
        );
        assert!(
            !said.stdout.is_empty(),
            "`tongs help {command}` prints something"
        );
    }
    let text = refusal(&run(&["help", "nosuch"]).await?, 64, "unknown_command");
    assert!(
        text.contains("`nosuch`") && text.contains("`sessions`"),
        "{text}"
    );
    refusal(
        &run(&["help", "run", "extra"]).await?,
        64,
        "too_many_arguments",
    );
    Ok(())
}

#[tokio::test]
async fn an_unknown_command_or_flag_is_refused_by_name() -> Res<()> {
    let text = refusal(&run(&["probe"]).await?, 64, "unknown_command");
    assert!(
        text.contains("`probe`") && text.contains("tongs --help"),
        "{text}"
    );
    let text = refusal(
        &run(&[
            "run",
            "--endpoint",
            "http://127.0.0.1:1",
            "--script",
            "s.txt",
            "--verbose",
        ])
        .await?,
        64,
        "unknown_flag",
    );
    assert!(
        text.contains("--verbose") && text.contains("tongs run --help"),
        "{text}"
    );
    let text = refusal(
        &run(&["run", "--script", "s.txt"]).await?,
        64,
        "missing_flag",
    );
    assert!(text.contains("--endpoint"), "{text}");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn an_argument_that_is_not_utf8_is_a_refusal_not_a_crash() -> Res<()> {
    use std::os::unix::ffi::OsStrExt;
    let ran = tongs(
        DEADLINE,
        &[OsStr::new("run"), OsStr::from_bytes(&[0x66, 0xff, 0x6f])],
        &[],
    )
    .await?;
    refusal(&ran, 64, "not_unicode");
    let ran = tongs(DEADLINE, &[OsStr::from_bytes(&[0x66, 0xff, 0x6f])], &[]).await?;
    refusal(&ran, 64, "unknown_command");
    Ok(())
}

#[tokio::test]
async fn a_url_that_is_not_a_url_is_refused_before_any_connection() -> Res<()> {
    let ran = run_script("localhost", "user hi\n", &[]).await?;
    let text = refusal(&ran, 64, "bad_endpoint");
    assert!(
        text.contains("--endpoint localhost") && text.contains("http://127.0.0.1:8080"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_port_nobody_listens_on_says_the_server_is_not_there() -> Res<()> {
    let dead = DeadPort::bind()?;
    let url = dead.url();
    let text = refusal(&run_script(&url, "user hi\n", &[]).await?, 69, "connect");
    assert!(
        text.contains(&url) && text.contains("check that the server is running"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn the_repositorys_m0_script_is_a_script_the_binary_accepts() -> Res<()> {
    let dead = DeadPort::bind()?;
    let url = dead.url();
    let state = Tmp::new()?;
    let script = common::script("m0.txt");
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("run"),
            OsStr::new("--endpoint"),
            OsStr::new(&url),
            OsStr::new("--script"),
            script.as_os_str(),
            OsStr::new("--state-dir"),
            state.path().as_os_str(),
        ],
        &[],
    )
    .await?;
    refusal(&ran, 69, "connect");
    Ok(())
}

#[tokio::test]
async fn an_endpoint_that_ends_in_a_version_is_the_apis_base_and_a_wrong_path_says_what_to_give()
-> Res<()> {
    let server = FakeServer::start([Reply::text("asked")]).await?;
    let versioned = format!("{}/v1", server.url());
    let ran = run_script(&versioned, "user hi\n", &[]).await?;
    assert_eq!(
        ran.code,
        Some(0),
        "a base that ends in /v1 is asked for /v1/chat/completions, not /v1/v1/...: {}",
        ran.stderr
    );
    let wrong = format!("{}/nowhere", server.url());
    let ran = run_script(&wrong, "user hi\n", &[]).await?;
    server.shutdown().await?;
    let text = refusal(&ran, 69, "http_404");
    assert!(text.contains("ending in its version"), "{text}");
    Ok(())
}

#[tokio::test]
async fn a_model_the_server_does_not_serve_lists_the_ones_it_does() -> Res<()> {
    let server = FakeServer::builder(tongs_fake::Profile::Slot)
        .models(["alpha", "beta"])
        .replies([Reply::text("never asked")])
        .start()
        .await?;
    let url = server.url();
    let ran = run_script(&url, "user hi\n", &["--model", "gamma"]).await?;
    let ambiguous = run_script(&url, "user hi\n", &[]).await?;
    server.shutdown().await?;
    let text = refusal(&ran, 78, "model_not_served");
    assert_eq!(
        text,
        "tongs: model_not_served: the server serves alpha, beta, not gamma — pick one of them (tongs run --model NAME)\n"
    );
    let text = refusal(&ambiguous, 78, "model_ambiguous");
    assert!(
        text.contains("alpha, beta") && text.contains("--model NAME"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_script_typo_names_the_file_and_line_and_is_found_before_the_server_is_asked() -> Res<()>
{
    let server = FakeServer::start([Reply::text("never asked")]).await?;
    let ran = run_script(&server.url(), "user hi\nsay hello\n", &[]).await?;
    let asked = server.requests().len();
    server.shutdown().await?;
    let text = refusal(&ran, 65, "unknown_directive");
    assert!(
        text.contains("s.txt line 2:") && text.contains("`say`"),
        "{text}"
    );
    assert_eq!(asked, 0, "the script is read whole before any request");
    Ok(())
}

#[tokio::test]
async fn a_missing_script_file_is_exit_66_naming_the_path() -> Res<()> {
    let tmp = Tmp::new()?;
    let missing = tmp.path().join("nope.txt");
    let state = tmp.path().join("state");
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("run"),
            OsStr::new("--endpoint"),
            OsStr::new("http://127.0.0.1:1"),
            OsStr::new("--script"),
            missing.as_os_str(),
            OsStr::new("--state-dir"),
            state.as_os_str(),
        ],
        &[],
    )
    .await?;
    let text = refusal(&ran, 66, "no_script");
    assert!(
        text.contains("nope.txt") && text.contains("--script"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn no_state_directory_anywhere_is_a_config_error_that_names_the_flag() -> Res<()> {
    let tmp = Tmp::new()?;
    let script = write(&tmp, "s.txt", "user hi\n")?;
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("run"),
            OsStr::new("--endpoint"),
            OsStr::new("http://127.0.0.1:1"),
            OsStr::new("--script"),
            script.as_os_str(),
        ],
        &[],
    )
    .await?;
    let text = refusal(&ran, 78, "no_state_dir");
    assert!(text.contains("--state-dir DIR"), "{text}");
    Ok(())
}

#[tokio::test]
async fn an_error_in_the_middle_of_a_script_keeps_the_lines_before_it_and_names_the_script_line()
-> Res<()> {
    let server = FakeServer::start([
        Reply::text("Hi."),
        Reply::error(StatusCode::BAD_REQUEST, "unsupported parameter"),
    ])
    .await?;
    let ran = run_script(&server.url(), "user one\nuser two\n", &[]).await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(69), "{}", ran.stderr);
    assert_eq!(
        ran.lines().len(),
        1,
        "the first turn's line is out: {}",
        ran.stdout
    );
    assert!(ran.stdout.starts_with("1 "), "{}", ran.stdout);
    assert_eq!(ran.stderr.lines().count(), 1, "{}", ran.stderr);
    assert!(
        ran.stderr
            .starts_with("tongs: http: the server answered 400"),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains("unsupported parameter")
            && ran.stderr.contains("(script ")
            && ran.stderr.contains("line 2)"),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_key_points_to_the_key_flag() -> Res<()> {
    let server =
        FakeServer::start([Reply::error(StatusCode::UNAUTHORIZED, "invalid api key")]).await?;
    let ran = run_script(&server.url(), "user hi\n", &[]).await?;
    server.shutdown().await?;
    let text = refusal(&ran, 77, "http_401");
    assert!(
        text.contains("invalid api key") && text.contains("--key-env NAME"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_key_variable_that_is_not_set_is_refused_before_any_connection() -> Res<()> {
    let ran = run_script(
        "http://127.0.0.1:1",
        "user hi\n",
        &["--key-env", "TONGS_NO_SUCH_KEY_VARIABLE"],
    )
    .await?;
    let text = refusal(&ran, 78, "key_env_unset");
    assert!(
        text.contains("$TONGS_NO_SUCH_KEY_VARIABLE")
            && text.contains("export TONGS_NO_SUCH_KEY_VARIABLE=KEY"),
        "{text}"
    );
    Ok(())
}

fn ended_short(ran: &Ran, line: &str, name: &str) {
    assert_eq!(
        ran.code,
        Some(75),
        "a failure the server may recover from is exit 75; stderr: {}",
        ran.stderr
    );
    assert_eq!(
        ran.lines().len(),
        2,
        "the first turn's line, then the one that ended short: {}",
        ran.stdout
    );
    assert!(ran.stdout.starts_with("1 "), "{}", ran.stdout);
    assert_eq!(
        ran.lines()[1],
        line,
        "the turn that ended short prints its line before the refusal"
    );
    assert_eq!(ran.stderr.lines().count(), 1, "{}", ran.stderr);
    assert!(
        ran.stderr.starts_with(&format!("tongs: {name}: ")),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains("(script ") && ran.stderr.contains("line 2)"),
        "the refusal names the script line: {}",
        ran.stderr
    );
}

#[tokio::test]
async fn a_cut_stream_prints_a_cut_line_then_the_refusal_and_exits_75() -> Res<()> {
    let server = FakeServer::start([Reply::text("Hi."), Reply::cut("Half an ans")]).await?;
    let ran = run_script(&server.url(), "user one\nuser two\n", &[]).await?;
    server.shutdown().await?;
    ended_short(&ran, "2 - - - - not_reported cut", "stream_cut");
    Ok(())
}

#[tokio::test]
async fn an_error_in_the_stream_prints_its_type_in_the_line_then_the_refusal_and_exits_75()
-> Res<()> {
    let error = tongs_fake::ErrorObject::new("server_error", "the slot crashed");
    let server = FakeServer::start([
        Reply::text("Hi."),
        Reply::stream_error("Half an ans", error),
    ])
    .await?;
    let ran = run_script(&server.url(), "user one\nuser two\n", &[]).await?;
    server.shutdown().await?;
    ended_short(
        &ran,
        "2 - - - - not_reported error:server_error",
        "stream_error",
    );
    assert!(ran.stderr.contains("the slot crashed"), "{}", ran.stderr);
    Ok(())
}

#[tokio::test]
async fn with_events_a_refusal_is_the_last_stderr_line_after_the_run_failed_event() -> Res<()> {
    let server = FakeServer::start([
        Reply::text("Hi."),
        Reply::error(StatusCode::BAD_REQUEST, "unsupported parameter"),
    ])
    .await?;
    let ran = run_script(&server.url(), "user one\nuser two\n", &["--events"]).await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(69), "{}", ran.stderr);
    let lines: Vec<&str> = ran.stderr.lines().collect();
    let (last, events) = lines.split_last().ok_or("stderr is empty")?;
    assert!(
        last.starts_with("tongs: http: the server answered 400"),
        "the refusal, in plain text, last: {last}"
    );
    for line in events {
        let event: serde_json::Value = serde_json::from_str(line)?;
        assert!(
            event["event"].is_string(),
            "every other line is an event: {line}"
        );
    }
    assert!(
        events
            .iter()
            .any(|line| line.contains("\"event\":\"run_failed\"")),
        "the failed run's own event comes before it: {events:?}"
    );
    Ok(())
}

struct Setup {
    tmp: Tmp,
}

impl Setup {
    fn new(config: &str) -> Res<Self> {
        let tmp = Tmp::new()?;
        write(&tmp, "c.json", config)?;
        write(&tmp, "s.txt", "user hi\n")?;
        Ok(Self { tmp })
    }

    fn path(&self, name: &str) -> String {
        self.tmp.path().join(name).display().to_string()
    }

    async fn run(&self, more: &[&str], vars: &[(&str, &str)]) -> Res<Ran> {
        let (script, state) = (self.path("s.txt"), self.path("state"));
        let fixed = ["run", "--script", &script, "--state-dir", &state];
        let mut args: Vec<&OsStr> = fixed.iter().map(OsStr::new).collect();
        args.extend(more.iter().map(OsStr::new));
        tongs(DEADLINE, &args, vars).await
    }
}

const MODELS: [&str; 2] = ["cfg-model", "other-model"];

async fn serving(n: usize) -> Res<FakeServer> {
    let replies = (0..n).map(|_| Reply::text("ok"));
    Ok(FakeServer::builder(tongs_fake::Profile::Slot)
        .models(MODELS)
        .replies(replies)
        .start()
        .await?)
}

fn model_asked(server: &FakeServer) -> Res<String> {
    let request = server
        .requests()
        .into_iter()
        .find(|request| request.path.ends_with("/chat/completions"))
        .ok_or("no chat request was made")?;
    let body: serde_json::Value = serde_json::from_str(&request.body)?;
    Ok(body["model"].as_str().ok_or("no model")?.to_owned())
}

fn two_engines(url: &str, extra: &str) -> String {
    format!(
        r#"{{"default": "first", "engines": {{
            "first": {{"endpoint": "{url}", "model": "cfg-model"}},
            "second": {{"endpoint": "{url}", "model": "other-model"}}
        }}{extra}}}"#
    )
}

#[tokio::test]
async fn the_default_engine_of_the_config_file_serves_a_run_with_no_flags() -> Res<()> {
    let server = serving(1).await?;
    let setup = Setup::new(&two_engines(&server.url(), ""))?;
    let ran = setup.run(&["--config", &setup.path("c.json")], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        model_asked(&server)?,
        "cfg-model",
        "the default engine's model"
    );
    server.shutdown().await?;
    Ok(())
}

async fn reasoning_sent_back(engine_extra: &str) -> Res<Option<String>> {
    let replies = (0..2).map(|_| Reply::Answer(Answer::text("ok").with_reasoning("hmm")));
    let server = FakeServer::builder(tongs_fake::Profile::Slot)
        .models(MODELS)
        .replies(replies)
        .start()
        .await?;
    let config = format!(
        r#"{{"default": "first", "engines": {{"first": {{"endpoint": "{}", "model": "cfg-model"{engine_extra}}}}}}}"#,
        server.url()
    );
    let setup = Setup::new(&config)?;
    write(&setup.tmp, "s.txt", "user one\nuser two\n")?;
    let ran = setup.run(&["--config", &setup.path("c.json")], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let chats: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect();
    let [_, second] = chats.as_slice() else {
        return Err(format!("two chat requests, not {}", chats.len()).into());
    };
    let body: serde_json::Value = serde_json::from_str(&second.body)?;
    let assistant = body["messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message["role"] == "assistant")
        })
        .ok_or("the second request lists the first answer")?;
    let sent = assistant["reasoning_content"].as_str().map(str::to_owned);
    server.shutdown().await?;
    Ok(sent)
}

#[tokio::test]
async fn an_engines_reasoning_word_decides_whether_a_run_sends_reasoning_back() -> Res<()> {
    assert_eq!(
        reasoning_sent_back("").await?.as_deref(),
        Some("hmm"),
        "with no word, reasoning goes back as received"
    );
    assert_eq!(
        reasoning_sent_back(r#", "reasoning": "send""#)
            .await?
            .as_deref(),
        Some("hmm")
    );
    assert_eq!(
        reasoning_sent_back(r#", "reasoning": "drop""#).await?,
        None,
        "`drop` leaves the field out of the request, for a server that refuses it"
    );
    Ok(())
}

#[tokio::test]
async fn engine_names_another_entry_and_a_flag_overrides_the_field_it_names() -> Res<()> {
    let server = serving(2).await?;
    let setup = Setup::new(&two_engines(&server.url(), ""))?;
    let config = setup.path("c.json");
    let ran = setup
        .run(&["--config", &config, "--engine", "second"], &[])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let overridden = setup
        .run(
            &[
                "--config",
                &config,
                "--engine",
                "second",
                "--model",
                "cfg-model",
            ],
            &[],
        )
        .await?;
    assert_eq!(overridden.code, Some(0), "stderr: {}", overridden.stderr);
    let asked: Vec<String> = server
        .requests()
        .iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .filter_map(|request| serde_json::from_str::<serde_json::Value>(&request.body).ok())
        .filter_map(|body| body["model"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        asked,
        ["other-model", "cfg-model"],
        "--engine picks the engine, and --model beats its model"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn with_no_config_file_a_run_is_what_it_was() -> Res<()> {
    let server = FakeServer::builder(tongs_fake::Profile::Slot)
        .models(["only"])
        .replies([Reply::text("ok")])
        .start()
        .await?;
    let setup = Setup::new("{}")?;
    let home = setup.path("home");
    let ran = setup
        .run(&["--endpoint", &server.url()], &[("HOME", &home)])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(model_asked(&server)?, "only", "no engine, no model of ours");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn the_config_file_is_found_by_the_variable_then_the_xdg_folder_then_the_home_folder()
-> Res<()> {
    let server = serving(3).await?;
    let setup = Setup::new(&two_engines(&server.url(), ""))?;
    let place = |model: &str, folder: &str| -> Res<()> {
        let dir = setup.tmp.path().join(folder);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("config.json"),
            format!(
                r#"{{"engines": {{"e": {{"endpoint": "{}", "model": "{model}"}}}}, "default": "e"}}"#,
                server.url()
            ),
        )?;
        Ok(())
    };
    place("other-model", "xdg/tongs")?;
    place("cfg-model", "home/.config/tongs")?;
    let (xdg, home) = (setup.path("xdg"), setup.path("home"));
    let named = setup.path("c.json");
    let vars_of = |pairs: &'static [&'static str]| -> Vec<(&'static str, String)> {
        pairs
            .iter()
            .map(|name| {
                let value = match *name {
                    "XDG_CONFIG_HOME" => xdg.clone(),
                    "HOME" => home.clone(),
                    _ => named.clone(),
                };
                (*name, value)
            })
            .collect()
    };
    for names in [
        &["TONGS_CONFIG", "XDG_CONFIG_HOME", "HOME"][..],
        &["XDG_CONFIG_HOME", "HOME"],
        &["HOME"],
    ] {
        let owned = vars_of(names);
        let vars: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let ran = setup.run(&[], &vars).await?;
        assert_eq!(ran.code, Some(0), "{names:?}: {}", ran.stderr);
    }
    let models: Vec<String> = server
        .requests()
        .iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .filter_map(|request| serde_json::from_str::<serde_json::Value>(&request.body).ok())
        .filter_map(|body| body["model"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        models,
        ["cfg-model", "other-model", "cfg-model"],
        "$TONGS_CONFIG (c.json: first = cfg-model), then $XDG_CONFIG_HOME, then $HOME/.config"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_address_given_by_hand_leaves_the_default_engines_key_at_home() -> Res<()> {
    let server = serving(3).await?;
    let setup = Setup::new(
        r#"{"default": "keyed", "engines": {"keyed": {"endpoint": "http://127.0.0.1:1", "model": "cfg-model", "key_env": "TONGS_NO_SUCH_KEY_VARIABLE"}}}"#,
    )?;
    let config = setup.path("c.json");
    let url = server.url();
    let by_flag = setup
        .run(
            &[
                "--config",
                &config,
                "--endpoint",
                &url,
                "--model",
                "cfg-model",
            ],
            &[],
        )
        .await?;
    assert_eq!(by_flag.code, Some(0), "by --endpoint: {}", by_flag.stderr);
    let by_variable = setup
        .run(
            &["--config", &config, "--model", "cfg-model"],
            &[("TONGS_ENDPOINT", &url)],
        )
        .await?;
    assert_eq!(
        by_variable.code,
        Some(0),
        "by $TONGS_ENDPOINT: {}",
        by_variable.stderr
    );
    let named = setup
        .run(
            &["--config", &config, "--engine", "keyed", "--endpoint", &url],
            &[],
        )
        .await?;
    let text = refusal(&named, 78, "key_env_unset");
    assert!(
        text.contains("$TONGS_NO_SUCH_KEY_VARIABLE")
            && text.contains("remove `engines.keyed.key_env` from")
            && text.contains("c.json")
            && !text.contains("--key-env"),
        "it names the config key and not the flag: {text}"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_value_from_the_file_that_cannot_be_used_names_its_key_and_the_file() -> Res<()> {
    let setup = Setup::new(
        r#"{"default": "e", "engines": {"e": {"endpoint": "localhost", "reuse": "nonsense"}}}"#,
    )?;
    let config = setup.path("c.json");
    let ran = setup.run(&["--config", &config], &[]).await?;
    let text = refusal(&ran, 64, "unknown_reuse");
    assert!(
        text.contains("engines.e.reuse `nonsense`") && text.contains(&format!("(in {config})")),
        "{text}"
    );
    let ran = setup
        .run(&["--config", &config, "--reuse", "whole"], &[])
        .await?;
    let text = refusal(&ran, 64, "bad_endpoint");
    assert!(
        text.contains("engines.e.endpoint localhost") && text.contains(&format!("(in {config})")),
        "the reuse flag overrides the file's, and the endpoint is the next to be refused: {text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_run_reads_the_endpoint_variable_as_a_chat_does_and_still_asks_for_an_address() -> Res<()>
{
    let server = serving(1).await?;
    let setup = Setup::new("{}")?;
    let url = server.url();
    let ran = setup
        .run(&["--model", "cfg-model"], &[("TONGS_ENDPOINT", &url)])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    server.shutdown().await?;
    let setup = Setup::new(r#"{"engines": {"e": {"model": "m"}}, "default": "e"}"#)?;
    let ran = setup.run(&["--config", &setup.path("c.json")], &[]).await?;
    let text = refusal(&ran, 64, "missing_flag");
    assert!(
        text.contains("--endpoint") && text.contains("$TONGS_ENDPOINT or the chosen engine"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_config_that_is_wrong_is_refused_by_name_before_the_server_is_asked() -> Res<()> {
    let server = serving(1).await?;
    let url = server.url();
    for (text, name, wanted) in [
        (
            format!(r#"{{"engines": {{"a": {{"endpoint": "{url}", "apikey": "x"}}}}}}"#),
            "config_unknown_key",
            "`engines.a.apikey`",
        ),
        (
            r#"{"engines": {"a": {"endpoint": 8080}}}"#.to_owned(),
            "config_wrong_type",
            "`engines.a.endpoint` must be a string",
        ),
        (
            r#"{"mcpServers": {"my-server": {"command": "c"}}}"#.to_owned(),
            "config_bad_value",
            "`mcpServers.my-server` is not a server name: use 1 to 32 lowercase letters, digits or `_`",
        ),
        (
            r#"{"permissions": {"allow": ["read", "reed"]}}"#.to_owned(),
            "config_bad_rule",
            r#"`permissions.allow[1]` is not a rule — rule_unknown_tool: rule "reed" column 1"#,
        ),
        (
            r#"{"permissions": {"deny": ["shell(git *"]}}"#.to_owned(),
            "config_bad_rule",
            r#"`permissions.deny[0]` is not a rule — rule_unclosed_pattern: rule "shell(git *" column 11"#,
        ),
        (
            r#"{"permissions": {"allow": ["shell(git *)x)"]}}"#.to_owned(),
            "config_bad_rule",
            r#"rule_text_after_pattern: rule "shell(git *)x)" column 12"#,
        ),
        (
            r#"{"permissions": {"allow": ["shell"]}}"#.to_owned(),
            "config_bad_rule",
            "rule_shell_needs_pattern",
        ),
        (
            r#"{"permissions": {"allow": [1]}}"#.to_owned(),
            "config_wrong_type",
            "`permissions.allow[0]` must be a string",
        ),
        (
            r#"{"permissions": {"allw": []}}"#.to_owned(),
            "config_unknown_key",
            "`permissions.allw` is not a key of permissions — its keys are allow, deny, frozen",
        ),
        (
            r#"{"permissions": {"frozen": ["tests/["]}}"#.to_owned(),
            "config_bad_frozen_glob",
            "`permissions.frozen[0]` is not a glob pattern (\"tests/[\": ",
        ),
        (
            "{\n  \"engines\": oops\n}".to_owned(),
            "config_bad_json",
            "line 2 column",
        ),
        (
            r#"{"engines": {"a": {}, "a": {}}}"#.to_owned(),
            "config_bad_json",
            "duplicate key `a`",
        ),
        (
            format!(r#"{{"default": "zzz", "engines": {{"a": {{"endpoint": "{url}"}}}}}}"#),
            "unknown_engine",
            "the engines are a",
        ),
    ] {
        let setup = Setup::new(&text)?;
        let ran = setup
            .run(
                &["--config", &setup.path("c.json"), "--endpoint", &url],
                &[],
            )
            .await?;
        let line = refusal(&ran, 78, name);
        assert!(line.contains(wanted), "{text}: {line}");
        assert!(line.contains("c.json"), "it names the file: {line}");
    }
    let setup = Setup::new("{}")?;
    let missing = setup.path("typo.json");
    let ran = setup
        .run(&["--config", &missing, "--endpoint", &url], &[])
        .await?;
    let line = refusal(&ran, 78, "config_unreadable");
    assert!(
        line.contains("typo.json") && line.contains("check the path given to --config"),
        "a file named by hand that is not there is refused: {line}"
    );
    let ran = setup
        .run(
            &["--endpoint", &url, "--engine", "ghost"],
            &[("HOME", &setup.path("home"))],
        )
        .await?;
    let line = refusal(&ran, 78, "unknown_engine");
    assert!(
        line.contains("tongs config --init"),
        "an engine with no file at all points to init: {line}"
    );
    assert_eq!(server.requests().len(), 0, "no refusal reached the server");
    server.shutdown().await?;
    Ok(())
}

// RE-PIN(2026-12-12): the report gains the `KEY_source` line of each setting that had none (model, context, compact_at,
// reasoning, vision, theme, notify, history, memory), and the lines of `max_turns`, `timeout` and `show.*`, each with its
// source: the same lines the unit test of `tongs config` pins in src/config/command/tests.rs. No line that was there
// changed or moved. FAIL-first: this test against the tree before those lines.
// RE-PIN(2026-12-12): and the lines `shell_env`, `effort`, `effort_source`, `effort_field`, `effort_levels` and
// `add_dirs`, after the `show.*` lines: the keys they show are new, none moved. Pre-edited with them, no red run of the old
// golden.
// RE-PIN(2026-12-12): and one line, `effort_budgets`, after `effort_levels`: `-` for an engine that takes no budget (the key
// is new, no line moved). FAIL-first: this test read `effort_levels -\nadd_dirs -` where the report now has the line between.
// RE-PIN(2026-12-13): and two lines, `stop_checks -` and `stop_checks_source -`, after `checks`: the checks the file's `stop_checks`
// names and where they came from (the key is new, no line moved). Pre-edited with the lines, no red run of the old golden.
// RE-PIN(2026-12-12): and one line, `checks -`, between `shell_env` and `effort`: the key is new (the parsers the file adds to those run
// after a write), none moved. FAIL-first, observed: this test was red with the line written and this golden not yet edited;
// the unit tests of the report pin the same line.
// RE-PIN(2026-12-13): and two lines, `idle_timeout` and `idle_timeout_source`, after `timeout_source`: the key is new, none
// moved. FAIL-first, observed: this test was red with the lines written and this golden not yet edited.
// RE-PIN(2026-12-13): and two lines, `language -` and `language_source -`, after `system_source`: the reply language's key is
// new, none moved. FAIL-first, observed: this test was red (`tongs_config_prints_the_resolved_settings_as_key_value_lines`)
// with the lines written and this golden not yet edited.
// RE-PIN(2026-12-13): and two lines, `ask_budget` and `ask_budget_source`, after `effort_budgets`: the key is new (on until
// `$TONGS_ASK_BUDGET` or the file says otherwise), none moved. FAIL-first, observed: `tongs_config_prints_the_resolved_settings_as_key_value_lines`
// was red at tests/cli.rs:1335 with the lines written and this golden not yet edited (and again, when the spawner's own
// `TONGS_ASK_BUDGET=off` showed as `ask_budget off`: the test now gives the variable empty).
// RE-PIN(2026-12-13): and two lines, `keyboard_probe 1000` and `keyboard_probe_source -`, after `notify_source`: the key is new
// (1000 ms until `$TONGS_KEYBOARD_PROBE` or the file says otherwise), none moved. FAIL-first, observed:
// `tongs_config_prints_the_resolved_settings_as_key_value_lines` was red with the lines written and this golden not yet edited.
// RE-PIN(2026-12-13): and six lines: after `overview_source`, `todo on`, `todo_source -`, `todo_nudge off` and
// `todo_nudge_source -` (the keys are new, on and off until the file says otherwise), and after `show.endpoint_source`,
// `show.todo true` and `show.todo_source -`; none moved. FAIL-first, observed: the test was red with the lines written and
// this golden not yet edited.
fn example_report(config: &str, project: &str) -> String {
    let turns = tongs_core::run::Limits::default().turns;
    format!(
        "\
config_path {config}
config_file found
folder_config absent
folder_trust -
engine local
engine_source default
endpoint http://127.0.0.1:8080
endpoint_source engines.local.endpoint
model -
model_source -
reuse live-append:1
exclusive true
key_env -
key_env_status -
context -
context_source -
compact_at 75
compact_at_source -
reasoning send
reasoning_source -
vision -
vision_source -
cache_release off
cache_release_source -
system default
system_source -
language -
language_source -
theme dark
theme_source theme
reduced_motion false
reduced_motion_source -
notify bell
notify_source -
keyboard_probe 1000
keyboard_probe_source -
history on
history_source -
memory on
memory_source -
skills on
skills_source -
overview on
overview_source -
todo on
todo_source -
todo_nudge off
todo_nudge_source -
sandbox -
sandbox_source -
max_turns {turns}
max_turns_source -
timeout -
timeout_source -
idle_timeout 300
idle_timeout_source -
show.speed all
show.speed_source -
show.meter false
show.meter_source -
show.thinking full
show.thinking_source -
show.notes true
show.notes_source -
show.splash true
show.splash_source -
show.eyes true
show.eyes_source -
show.endpoint true
show.endpoint_source -
show.todo true
show.todo_source -
show.surfaces true
show.surfaces_source -
show.title true
show.title_source -
show.jobs true
show.jobs_source -
skills_off -
shell_env -
checks -
stop_checks -
stop_checks_source -
hooks -
hooks_source -
trusted_project_hooks -
trusted_folder_configs -
effort -
effort_source -
effort_field -
effort_levels -
effort_budgets -
budget_field -
extra_body -
ask_budget on
ask_budget_source -
add_dirs -
allow_rules 0
deny_rules 0
frozen_globs 0
mcp_servers 1
mcp.files.command some-mcp-server
mcp.files.args 2
mcp.files.env TOKEN_ENV
project_file {project} absent
"
    )
}

#[tokio::test]
async fn tongs_config_prints_the_resolved_settings_as_key_value_lines() -> Res<()> {
    let setup = Setup::new(
        r#"{
          "default": "local",
          "engines": {
            "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true },
            "zai": { "endpoint": "https://api.example.com/api/v4", "model": "glm-5.4", "key_env": "ZAI_API_KEY" }
          },
          "mcpServers": {
            "files": { "command": "some-mcp-server", "args": ["--root", "."], "env": { "TOKEN_ENV": "value" } }
          },
          "theme": "dark",
          "reduced_motion": false
        }"#,
    )?;
    let config = setup.path("c.json");
    let folder = std::fs::canonicalize(setup.tmp.path())?;
    let project = folder.join("AGENTS.md").display().to_string();
    let ran = tongs_with(
        DEADLINE,
        &[
            OsStr::new("config"),
            OsStr::new("--config"),
            OsStr::new(&config),
        ],
        &[("TONGS_ASK_BUDGET", "")],
        common::Setup {
            dir: Some(&folder),
            ..common::Setup::default()
        },
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(ran.stderr, "");
    // RE-PIN(2026-12-16): `skills_off` joins the golden before `shell_env` (new key, no line moved). FAIL-first,
    // observed: red with the line written and the golden not yet edited.
    // RE-PIN(2026-12-16): the `browser*` lines left the report with the page tool. FAIL-first, observed: red on the
    // missing `browser_found` line before this edit.
    // RE-PIN(2026-12-21): `sandbox_devices` joins the machine-dependent sandbox lines right after `sandbox_machine`.
    let machine = ["sandbox_state ", "sandbox_machine ", "sandbox_devices "];
    for key in machine {
        assert_eq!(
            ran.stdout
                .lines()
                .filter(|line| line.starts_with(key))
                .count(),
            1,
            "one {key}line: {}",
            ran.stdout
        );
    }
    let mut stdout = String::new();
    for kept in ran
        .stdout
        .lines()
        .filter(|line| !machine.iter().any(|key| line.starts_with(key)))
    {
        stdout.push_str(kept);
        stdout.push('\n');
    }
    assert_eq!(stdout, example_report(&config, &project));
    let zai = tongs(
        DEADLINE,
        &[
            OsStr::new("config"),
            OsStr::new("--config"),
            OsStr::new(&config),
            OsStr::new("--engine"),
            OsStr::new("zai"),
        ],
        &[("ZAI_API_KEY", "sk-never-printed")],
    )
    .await?;
    assert_eq!(zai.code, Some(0), "stderr: {}", zai.stderr);
    assert!(
        zai.stdout.contains("engine zai\nengine_source flag\n")
            && zai
                .stdout
                .contains("key_env ZAI_API_KEY\nkey_env_status set\n"),
        "{}",
        zai.stdout
    );
    assert!(
        !zai.stdout.contains("sk-never-printed") && !zai.stdout.contains("value"),
        "no secret is printed: {}",
        zai.stdout
    );
    Ok(())
}

#[tokio::test]
async fn init_does_not_write_a_starter_skill_the_config_turned_off_and_config_prints_the_list()
-> Res<()> {
    let tmp = Tmp::new()?;
    let home = tmp.path().display().to_string();
    let vars = [("HOME", home.as_str())];
    let folder = tmp.path().join(".config").join("tongs");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(
        folder.join("config.json"),
        r#"{ "skills_off": ["browser-check"] }"#,
    )?;
    let init = tongs(
        DEADLINE,
        &[OsStr::new("config"), OsStr::new("--init")],
        &vars,
    )
    .await?;
    assert_ne!(
        init.code,
        Some(0),
        "nothing was written, so the file that is there is the answer: {}",
        init.stdout
    );
    assert!(
        !folder.join("skills").join("browser-check").exists(),
        "a skill that is off is not written"
    );
    let shown = tongs(DEADLINE, &[OsStr::new("config")], &vars).await?;
    assert_eq!(shown.code, Some(0), "{}", shown.stderr);
    assert!(
        shown.stdout.contains("\nskills_off browser-check\n"),
        "{}",
        shown.stdout
    );
    std::fs::write(
        folder.join("config.json"),
        r#"{ "skills_off": ["Bad Name"] }"#,
    )?;
    let refused = tongs(DEADLINE, &[OsStr::new("config")], &vars).await?;
    assert_eq!(refused.code, Some(78), "{}", refused.stdout);
    assert!(
        refused.stderr.contains("skills_off[0]") && refused.stderr.contains("is not a skill name"),
        "{}",
        refused.stderr
    );
    Ok(())
}

#[tokio::test]
async fn init_writes_a_starter_the_binary_reads_back_and_never_writes_over_a_file() -> Res<()> {
    let tmp = Tmp::new()?;
    let home = tmp.path().display().to_string();
    let vars = [("HOME", home.as_str())];
    let place = tmp.path().join(".config").join("tongs").join("config.json");
    let skills = tmp.path().join(".config").join("tongs").join("skills");
    let before = tongs(DEADLINE, &[OsStr::new("config")], &vars).await?;
    assert_eq!(before.code, Some(0), "{}", before.stderr);
    assert!(
        before.stdout.starts_with(&format!(
            "config_path {}\nconfig_file absent\nfolder_config absent\nfolder_trust -\nengine -\n",
            place.display()
        )),
        "no file is no config, and not an error: {}",
        before.stdout
    );
    let init = tongs(
        DEADLINE,
        &[OsStr::new("config"), OsStr::new("--init")],
        &vars,
    )
    .await?;
    assert_eq!(init.code, Some(0), "{}", init.stderr);
    assert_eq!(
        init.stdout,
        format!(
            "config_path {}\nconfig_file created\nskills_path {}\nskill browser-check created\n",
            place.display(),
            skills.display()
        )
    );
    assert!(
        skills.join("browser-check").join("check.mjs").is_file(),
        "the starter skill is on disk beside the config"
    );
    let after = tongs(DEADLINE, &[OsStr::new("config")], &vars).await?;
    assert_eq!(
        after.code,
        Some(0),
        "the starter is valid input: {}",
        after.stderr
    );
    assert!(
        after.stdout.contains(
            "config_file found\nfolder_config absent\nfolder_trust -\nengine local\nengine_source default\n"
        ) && after
            .stdout
            .contains("endpoint http://127.0.0.1:8080\nendpoint_source engines.local.endpoint\n"),
        "{}",
        after.stdout
    );
    let kept = std::fs::read_to_string(&place)?;
    let again = tongs(
        DEADLINE,
        &[OsStr::new("config"), OsStr::new("--init")],
        &vars,
    )
    .await?;
    let line = refusal(&again, 78, "config_exists");
    assert!(line.contains("never overwrites"), "{line}");
    assert_eq!(
        std::fs::read_to_string(&place)?,
        kept,
        "the file is as it was"
    );
    let hosted = tongs(
        DEADLINE,
        &[
            OsStr::new("config"),
            OsStr::new("--engine"),
            OsStr::new("hosted"),
        ],
        &vars,
    )
    .await?;
    assert!(
        hosted
            .stdout
            .contains("key_env EXAMPLE_API_KEY\nkey_env_status unset\n"),
        "the hosted example reads its key from a variable: {}",
        hosted.stdout
    );
    Ok(())
}

#[tokio::test]
async fn tongs_config_refuses_a_bad_file_and_init_with_an_engine_is_a_usage_error() -> Res<()> {
    let setup = Setup::new(r#"{"engines": {"a": {"apikey": "x"}}}"#)?;
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("config"),
            OsStr::new("--config"),
            OsStr::new(&setup.path("c.json")),
        ],
        &[],
    )
    .await?;
    refusal(&ran, 78, "config_unknown_key");
    let ran = run(&["config", "--init", "--engine", "a"]).await?;
    refusal(&ran, 64, "conflicting_flags");
    let ran = run(&["config", "extra"]).await?;
    refusal(&ran, 64, "unexpected_argument");
    let ran = run(&["config", "--help"]).await?;
    assert_eq!(ran.code, Some(0));
    assert!(
        ran.stdout.contains("tongs config --init") && ran.stdout.contains("exit codes"),
        "{}",
        ran.stdout
    );
    Ok(())
}

#[tokio::test]
async fn tongs_config_set_get_and_unset_work_for_engine_keys_on_the_cli() -> Res<()> {
    let original = "{\n  \"engines\": {\n    \"local\": { \"endpoint\": \"http://127.0.0.1:8080\" },\n    \"glm\": { \"endpoint\": \"https://api.example.com/v1\" }\n  }\n}\n";
    let setup = Setup::new(original)?;
    let config = setup.path("c.json");

    let ran = run(&[
        "config",
        "set",
        "engines.glm.context",
        "1000000",
        "--config",
        &config,
    ])
    .await?;
    assert_eq!(ran.code, Some(0), "set context stderr: {}", ran.stderr);
    let ran = run(&["config", "get", "engines.glm.context", "--config", &config]).await?;
    assert_eq!(ran.code, Some(0), "get context stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "1000000\n");

    let ran = run(&[
        "config",
        "set",
        "engines.glm.effort_field",
        "reasoning_budget",
        "--config",
        &config,
    ])
    .await?;
    assert_eq!(ran.code, Some(0), "set effort_field stderr: {}", ran.stderr);
    let ran = run(&[
        "config",
        "set",
        "engines.glm.effort_budgets.max",
        "-1",
        "--config",
        &config,
    ])
    .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "set negative budget stderr: {}",
        ran.stderr
    );
    let ran = run(&[
        "config",
        "get",
        "engines.glm.effort_budgets.max",
        "--config",
        &config,
    ])
    .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "get negative budget stderr: {}",
        ran.stderr
    );
    assert_eq!(ran.stdout, "-1\n");

    let bad = run(&[
        "config",
        "set",
        "engines.glm.contxt",
        "1000",
        "--config",
        &config,
    ])
    .await?;
    let line = refusal(&bad, 64, "config_edit_key");
    assert!(
        line.contains("engines.glm.context"),
        "closest valid key named on CLI refusal: {line}"
    );

    let ran = run(&[
        "config",
        "unset",
        "engines.glm.context",
        "--config",
        &config,
    ])
    .await?;
    assert_eq!(ran.code, Some(0), "unset context stderr: {}", ran.stderr);
    let ran = run(&["config", "get", "engines.glm.context", "--config", &config]).await?;
    assert_eq!(ran.code, Some(0));
    assert_eq!(ran.stdout, "-\n");
    Ok(())
}

#[tokio::test]
async fn a_chat_takes_its_server_and_its_look_from_the_config_file_before_it_asks_for_a_terminal()
-> Res<()> {
    let setup =
        Setup::new(r#"{"default": "e", "engines": {"e": {"endpoint": "http://127.0.0.1:1"}}}"#)?;
    let state = setup.path("state");
    let config = setup.path("c.json");
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("chat"),
            OsStr::new("--state-dir"),
            OsStr::new(&state),
            OsStr::new("--config"),
            OsStr::new(&config),
        ],
        &[],
    )
    .await?;
    refusal(&ran, 78, "not_a_terminal");
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("chat"),
            OsStr::new("--state-dir"),
            OsStr::new(&state),
        ],
        &[("HOME", &setup.path("home"))],
    )
    .await?;
    let line = refusal(&ran, 64, "no_endpoint");
    assert!(line.contains("--engine NAME"), "{line}");
    let bad = Setup::new(r#"{"theme": "pink"}"#)?;
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("chat"),
            OsStr::new("--endpoint"),
            OsStr::new("http://127.0.0.1:1"),
            OsStr::new("--config"),
            OsStr::new(&bad.path("c.json")),
        ],
        &[],
    )
    .await?;
    let line = refusal(&ran, 64, "bad_theme");
    assert!(
        line.contains("`theme` of") && !line.contains("--theme"),
        "{line}"
    );
    Ok(())
}

#[tokio::test]
async fn a_named_engine_is_asked_at_its_own_address_and_an_exported_variable_gets_no_request()
-> Res<()> {
    let engine = serving(2).await?;
    let exported = serving(2).await?;
    let setup = Setup::new(&two_engines(&engine.url(), ""))?;
    let config = setup.path("c.json");
    let other = exported.url();
    let vars = [("TONGS_ENDPOINT", other.as_str())];
    let ran = setup
        .run(&["--config", &config, "--engine", "second"], &vars)
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        (!engine.requests().is_empty(), exported.requests().len()),
        (true, 0),
        "the engine's address was asked, the exported one never"
    );
    let typed = setup
        .run(
            &[
                "--config",
                &config,
                "--engine",
                "second",
                "--endpoint",
                &other,
            ],
            &vars,
        )
        .await?;
    assert_eq!(typed.code, Some(0), "stderr: {}", typed.stderr);
    assert!(
        !exported.requests().is_empty(),
        "the typed address was asked"
    );
    let before = exported.requests().len();
    let bare = setup
        .run(&["--config", &config, "--model", "cfg-model"], &vars)
        .await?;
    assert_eq!(bare.code, Some(0), "stderr: {}", bare.stderr);
    assert!(
        exported.requests().len() > before,
        "the variable is the server"
    );
    let shown = tongs(
        DEADLINE,
        &[
            OsStr::new("config"),
            OsStr::new("--config"),
            OsStr::new(&config),
            OsStr::new("--engine"),
            OsStr::new("second"),
        ],
        &vars,
    )
    .await?;
    assert_eq!(shown.code, Some(0), "{}", shown.stderr);
    assert!(
        shown.stdout.contains(
            "endpoint_source engines.second.endpoint\ntongs_endpoint ignored (an engine is named)\n"
        ),
        "{}",
        shown.stdout
    );
    engine.shutdown().await?;
    exported.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn the_commands_that_draw_nothing_work_on_a_dumb_terminal_and_with_no_term_at_all() -> Res<()>
{
    let terms = [
        (Some("dumb"), "TERM=dumb"),
        (Some(""), "TERM is empty"),
        (None, "TERM is not set"),
    ];
    let server = FakeServer::start(terms.iter().map(|_| Reply::text("the answer"))).await?;
    let tmp = Tmp::new()?;
    let state = tmp.path().join("state");
    for (term, what) in terms {
        let vars: Vec<(&str, &str)> = term.map(|term| ("TERM", term)).into_iter().collect();
        let url = server.url();
        let ran = tongs(
            DEADLINE,
            &[
                OsStr::new("run"),
                OsStr::new("--endpoint"),
                OsStr::new(&url),
                OsStr::new("--state-dir"),
                state.as_os_str(),
                OsStr::new("-p"),
                OsStr::new("hello"),
            ],
            &vars,
        )
        .await?;
        assert_eq!(ran.code, Some(0), "{what}: run -p; stderr: {}", ran.stderr);
        assert!(
            ran.stdout.contains("the answer"),
            "{what}: the answer is on standard output: {:?}",
            ran.stdout
        );
        let ran = tongs(DEADLINE, &[OsStr::new("config")], &vars).await?;
        assert_eq!(ran.code, Some(0), "{what}: config; stderr: {}", ran.stderr);
        assert!(
            ran.stdout.starts_with("config_path "),
            "{what}: the settings are shown: {:?}",
            ran.stdout
        );
    }
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_run_starts_no_mcp_server_and_lists_no_tool_whatever_the_config_file_lists() -> Res<()> {
    let server = serving(1).await?;
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/mcp/fake-server.sh")
        .display()
        .to_string();
    let setup = Setup::new("{}")?;
    let log = setup.path("fake.log");
    let extra = format!(
        r#","mcpServers": {}"#,
        serde_json::json!({"fake": {"command": "/bin/sh", "args": [script, log]}})
    );
    write(&setup.tmp, "c.json", &two_engines(&server.url(), &extra))?;
    let ran = setup.run(&["--config", &setup.path("c.json")], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        !setup.tmp.path().join("fake.log.pid").exists(),
        "the server was never started"
    );
    let request = server
        .requests()
        .into_iter()
        .find(|request| request.path.ends_with("/chat/completions"))
        .ok_or("no chat request was made")?;
    assert!(
        !request.body.contains("\"tools\"") && !request.body.contains("mcp__"),
        "the request lists no tool: {}",
        request.body
    );
    server.shutdown().await?;
    Ok(())
}

mod memory {
    use super::*;
    use std::path::{Path, PathBuf};

    use super::common::Setup;
    use tongs_core::store::HistoryKey;

    struct Place {
        tmp: Tmp,
    }

    impl Place {
        fn new() -> Res<Self> {
            let tmp = Tmp::new()?;
            std::fs::create_dir(tmp.path().join("work"))?;
            Ok(Self { tmp })
        }

        fn work(&self) -> PathBuf {
            self.tmp.path().join("work")
        }

        fn state(&self) -> PathBuf {
            self.tmp.path().join("state")
        }

        fn folder_file(&self) -> Res<PathBuf> {
            let work = std::fs::canonicalize(self.work())?;
            let key = HistoryKey::of_folder(&work.display().to_string());
            Ok(self
                .state()
                .join("memory")
                .join("projects")
                .join(format!("{}.md", key.as_str())))
        }

        fn user_file(&self) -> PathBuf {
            self.state().join("memory").join("user.md")
        }

        async fn run(&self, args: &[&str], vars: &[(&str, &str)]) -> Res<Ran> {
            let state = self.state().display().to_string();
            let mut words: Vec<&str> = vec!["memory", "--state-dir", &state];
            words.extend_from_slice(args);
            let words: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
            let mut all = vec![("VISUAL", ""), ("EDITOR", "")];
            all.extend_from_slice(vars);
            let work = self.work();
            tongs_with(
                DEADLINE,
                &words,
                &all,
                Setup {
                    dir: Some(&work),
                    ..Setup::default()
                },
            )
            .await
        }
    }

    fn seed(file: &Path, text: &str) -> Res<()> {
        std::fs::create_dir_all(file.parent().ok_or("no parent")?)?;
        std::fs::write(file, text)?;
        Ok(())
    }

    fn editor_writing(place: &Place, name: &str, line: &str) -> Res<String> {
        use std::os::unix::fs::PermissionsExt;
        let path = place.tmp.path().join(name);
        std::fs::write(
            &path,
            format!("#!/bin/sh\nprintf '%s\\n' '{line}' >> \"$1\"\n"),
        )?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Ok(path.display().to_string())
    }

    #[tokio::test]
    async fn the_command_prints_each_file_s_path_and_lines_and_says_when_it_has_none() -> Res<()> {
        let place = Place::new()?;
        let (user, folder) = (place.user_file(), place.folder_file()?);
        let (user_path, folder_path) = (user.display().to_string(), folder.display().to_string());
        let none = place.run(&[], &[]).await?;
        assert_eq!(none.code, Some(0), "stderr: {}", none.stderr);
        assert_eq!(
            none.stdout,
            format!(
                "notes for every folder: {user_path}\nno notes\n\nnotes for this folder: {folder_path}\nno notes\n"
            ),
            "no file, no notes: said so, and the paths are where a note would go"
        );
        assert_eq!(none.stderr, "");
        assert!(
            !place.state().join("memory").exists(),
            "listing makes nothing on the disk"
        );
        seed(
            &user,
            "- 2026-12-01 answer in Korean\n- 2026-12-02 short replies\n",
        )?;
        let one = place.run(&[], &[]).await?;
        assert_eq!(
            one.stdout,
            format!(
                "notes for every folder: {user_path}\n- 2026-12-01 answer in Korean\n- 2026-12-02 short replies\n\nnotes for this folder: {folder_path}\nno notes\n"
            ),
            "one file: its lines as the file holds them"
        );
        seed(&folder, "- 2026-12-03 tests: just test\n")?;
        let both = place.run(&[], &[]).await?;
        assert_eq!(
            both.stdout,
            format!(
                "notes for every folder: {user_path}\n- 2026-12-01 answer in Korean\n- 2026-12-02 short replies\n\nnotes for this folder: {folder_path}\n- 2026-12-03 tests: just test\n"
            ),
            "both files"
        );
        let other = place.tmp.path().join("other");
        std::fs::create_dir(&other)?;
        let elsewhere = place
            .run(&["--work", &other.display().to_string()], &[])
            .await?;
        assert!(
            elsewhere.stdout.contains("- 2026-12-01 answer in Korean")
                && !elsewhere.stdout.contains("just test"),
            "another work folder has the person's file and a file of its own: {}",
            elsewhere.stdout
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_file_that_is_not_text_ends_the_command_by_name_with_the_config_exit() -> Res<()> {
        let place = Place::new()?;
        std::fs::create_dir_all(place.state().join("memory"))?;
        std::fs::write(place.user_file(), [0xff_u8, 0xfe])?;
        let ran = place.run(&[], &[]).await?;
        let said = refusal(&ran, 78, "memory_not_text");
        assert!(said.contains("user.md"), "{said}");
        Ok(())
    }

    #[tokio::test]
    async fn edit_with_neither_variable_set_is_refused_by_name_and_makes_nothing() -> Res<()> {
        let place = Place::new()?;
        let ran = place.run(&["--edit"], &[]).await?;
        let said = refusal(&ran, 78, "no_editor");
        assert!(said.contains("neither VISUAL nor EDITOR is set"), "{said}");
        assert!(
            !place.state().join("memory").exists(),
            "no editor, no folder made for it"
        );
        Ok(())
    }

    #[tokio::test]
    async fn edit_runs_the_editor_on_this_folder_s_file_or_with_user_on_the_person_s() -> Res<()> {
        use std::os::unix::fs::PermissionsExt;
        let place = Place::new()?;
        let visual = editor_writing(&place, "visual.sh", "- from visual")?;
        let editor = editor_writing(&place, "editor.sh", "- from editor")?;
        let ran = place
            .run(&["--edit"], &[("VISUAL", &visual), ("EDITOR", &editor)])
            .await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
        assert_eq!(ran.stdout, "", "an editor session prints nothing");
        assert_eq!(
            std::fs::read_to_string(place.folder_file()?)?,
            "- from visual\n",
            "VISUAL names the editor before EDITOR, and the file is this folder's"
        );
        assert_eq!(
            std::fs::metadata(place.state().join("memory").join("projects"))?
                .permissions()
                .mode()
                & 0o777,
            0o700,
            "the folder the editor saves into is the person's alone"
        );
        let ran = place
            .run(&["--edit", "--user"], &[("EDITOR", &editor)])
            .await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
        assert_eq!(
            std::fs::read_to_string(place.user_file())?,
            "- from editor\n",
            "EDITOR when VISUAL is empty, and --user is the file for every folder"
        );
        let script = editor_writing(&place, "args.sh", "- through sh")?;
        let with_words = format!("/bin/sh {script}");
        let ran = place.run(&["--edit"], &[("EDITOR", &with_words)]).await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
        assert_eq!(
            std::fs::read_to_string(place.folder_file()?)?,
            "- from visual\n- through sh\n"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_editor_that_cannot_start_or_ends_in_failure_is_named_and_the_file_is_as_it_was_left()
    -> Res<()> {
        let place = Place::new()?;
        let ran = place
            .run(&["--edit"], &[("EDITOR", "/no/such/tongs-editor")])
            .await?;
        let said = refusal(&ran, 78, "editor_failed");
        assert!(said.contains("could not be started"), "{said}");
        let ran = place.run(&["--edit"], &[("EDITOR", "false")]).await?;
        let said = refusal(&ran, 78, "editor_failed");
        assert!(
            said.contains("ended with") && said.contains("run `tongs memory` to read it"),
            "{said}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn user_without_edit_is_a_usage_error_and_help_names_the_command() -> Res<()> {
        let place = Place::new()?;
        let ran = place.run(&["--user"], &[]).await?;
        let said = refusal(&ran, 64, "needs_flag");
        assert!(said.contains("--user") && said.contains("--edit"), "{said}");
        let help = place.run(&["--help"], &[]).await?;
        assert_eq!(help.code, Some(0));
        assert!(
            help.stdout.contains("usage: tongs memory") && help.stdout.contains("remember"),
            "{}",
            help.stdout
        );
        Ok(())
    }
}

#[tokio::test]
async fn a_script_run_says_once_that_the_server_is_loading_and_with_events_says_nothing() -> Res<()>
{
    let server = FakeServer::builder(tongs_fake::Profile::Slot)
        .loading(1)
        .replies([Reply::text("one")])
        .start()
        .await?;
    let ran = run_script(&server.url(), "user hi\n", &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stderr.matches("is loading the model").count(),
        1,
        "said once on stderr: {}",
        ran.stderr
    );
    let server = FakeServer::builder(tongs_fake::Profile::Slot)
        .loading(1)
        .replies([Reply::text("one")])
        .start()
        .await?;
    let ran = run_script(&server.url(), "user hi\n", &["--events"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        !ran.stderr.contains("loading"),
        "with --events stderr holds JSON lines and nothing else: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn tongs_config_prints_the_folder_s_file_and_the_values_it_set_with_their_source() -> Res<()>
{
    let tmp = Tmp::new()?;
    let home = tmp.path().join("home");
    let work = tmp.path().join("work");
    std::fs::create_dir_all(home.join(".config").join("tongs"))?;
    std::fs::create_dir_all(work.join(".tongs"))?;
    std::fs::write(
        home.join(".config").join("tongs").join("config.json"),
        r#"{"max_turns": 50, "timeout": 600}"#,
    )?;
    let folder = work.join(".tongs").join("config.json");
    std::fs::write(&folder, r#"{"max_turns": 7, "theme": "light"}"#)?;
    let home_text = home.display().to_string();
    let ran = common::tongs_with(
        DEADLINE,
        &[OsStr::new("config")],
        &[("HOME", home_text.as_str())],
        common::Setup {
            dir: Some(&work),
            stdin: None,
        },
    )
    .await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let folder = std::fs::canonicalize(&folder)?;
    for line in [
        format!("folder_config {} (not applied: theme)", folder.display()),
        "max_turns 7".to_owned(),
        "max_turns_source .tongs/config.json:max_turns".to_owned(),
        "timeout 600".to_owned(),
        "timeout_source timeout".to_owned(),
        "theme -".to_owned(),
    ] {
        assert!(
            ran.stdout.lines().any(|have| have == line),
            "no line `{line}` in:\n{}",
            ran.stdout
        );
    }
    Ok(())
}

#[tokio::test]
async fn config_trust_prints_the_folder_s_file_records_its_digest_and_untrust_declines_it()
-> Res<()> {
    let tmp = Tmp::new()?;
    let home = tmp.path().join("home");
    let work = tmp.path().join("work");
    std::fs::create_dir_all(work.join(".tongs"))?;
    let text = "{\n  \"stop_checks\": [ { \"name\": \"test\", \"command\": \"cargo test\", \"when\": \"**\" } ]\n}\n";
    std::fs::write(work.join(".tongs").join("config.json"), text)?;
    let home_text = home.display().to_string();
    let run = |words: &'static [&'static str]| {
        let (work, home_text) = (work.clone(), home_text.clone());
        async move {
            let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
            tongs_with(
                DEADLINE,
                &args,
                &[("HOME", home_text.as_str())],
                common::Setup {
                    dir: Some(&work),
                    stdin: None,
                },
            )
            .await
        }
    };
    let before = run(&["config"]).await?;
    assert_eq!(before.code, Some(0), "{}", before.stderr);
    assert!(
        before
            .stdout
            .contains("\nfolder_trust not trusted (sha256 "),
        "{}",
        before.stdout
    );
    let trust = run(&["config", "trust"]).await?;
    assert_eq!(trust.code, Some(0), "{}", trust.stderr);
    assert!(
        trust
            .stdout
            .contains("  \"stop_checks\": [ { \"name\": \"test\", \"command\": \"cargo test\""),
        "the file is shown before it is trusted: {}",
        trust.stdout
    );
    assert!(
        trust
            .stdout
            .contains("stop_checks now apply in this folder"),
        "{}",
        trust.stdout
    );
    let after = run(&["config"]).await?;
    assert!(
        after.stdout.contains("\nfolder_trust trusted\n"),
        "{}",
        after.stdout
    );
    assert!(
        after.stdout.contains("\ntrusted_folder_configs ") && after.stdout.contains("=trusted\n"),
        "{}",
        after.stdout
    );
    let untrust = run(&["config", "untrust"]).await?;
    assert_eq!(untrust.code, Some(0), "{}", untrust.stderr);
    let declined = run(&["config"]).await?;
    assert!(
        declined.stdout.contains("\nfolder_trust declined (sha256 "),
        "{}",
        declined.stdout
    );
    std::fs::write(
        work.join(".tongs").join("config.json"),
        text.replace("cargo test", "make"),
    )?;
    let changed = run(&["config"]).await?;
    assert!(
        changed
            .stdout
            .contains("\nfolder_trust changed since it was trusted (sha256 "),
        "{}",
        changed.stdout
    );
    std::fs::remove_file(work.join(".tongs").join("config.json"))?;
    let none = run(&["config", "trust"]).await?;
    assert_eq!(none.code, Some(78), "{}", none.stderr);
    assert!(
        none.stderr.contains("no_folder_config: there is no "),
        "{}",
        none.stderr
    );
    Ok(())
}
