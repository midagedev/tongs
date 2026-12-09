#![cfg(test)]
//! The command line as the real binary runs it: what a person sees when they type nothing, a wrong flag, a wrong URL,
//! a dead port, a model the server does not serve or a typo in the script. Each refusal is one line that says what is
//! wrong and what to type next, and ends the process with the exit code `--help` names for it.

mod common;

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::net::TcpListener;

use tongs_fake::{FakeServer, Reply, StatusCode};

use common::{DEADLINE, Ran, Res, Tmp, tongs};

/// `tongs` with `words` as the arguments.
async fn run(words: &[&str]) -> Res<Ran> {
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    tongs(DEADLINE, &args, &[]).await
}

/// Writes `text` to a file of `tmp` and returns its path.
fn write(tmp: &Tmp, name: &str, text: &str) -> Res<std::path::PathBuf> {
    let path = tmp.path().join(name);
    std::fs::write(&path, text)?;
    Ok(path)
}

/// `tongs run` against `endpoint` with a script of `text`, a state directory of its own and `more` flags after them.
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

/// The one refusal line `ran` printed: nothing on stdout, one line on stderr, `tongs: <name>: ... — <next step>`.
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

/// A loopback port nothing listens on: bound, then released.
fn dead_port() -> Res<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

#[tokio::test]
async fn version_prints_the_crate_version_and_exits_zero() -> Res<()> {
    let ran = run(&["--version"]).await?;
    assert_eq!(ran.code, Some(0));
    assert_eq!(
        ran.stdout,
        concat!("tongs ", env!("CARGO_PKG_VERSION"), "\n")
    );
    assert_eq!(ran.stderr, "");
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
    // Every exit code the binary can give is named in the text, and the names and the numbers are all different.
    let named: Vec<(u8, &str)> = text
        .lines()
        .skip_while(|line| !line.starts_with("exit codes"))
        .skip(1)
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some((words.next()?.parse().ok()?, words.next()?))
        })
        .collect();
    assert_eq!(named.len(), 15, "{named:?}");
    assert_eq!(
        named
            .iter()
            .map(|(code, _)| code)
            .collect::<BTreeSet<_>>()
            .len(),
        15,
        "distinct numbers"
    );
    assert_eq!(
        named
            .iter()
            .map(|(_, name)| name)
            .collect::<BTreeSet<_>>()
            .len(),
        15,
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
    let endpoint = format!("http://127.0.0.1:{}", dead_port()?);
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
    // The test's standard input and output are pipes: the terminal check comes before the server is asked.
    refusal(&run(&with(&[])).await?, 78, "not_a_terminal");
    Ok(())
}

#[tokio::test]
async fn typing_nothing_says_what_to_type() -> Res<()> {
    let text = refusal(&run(&[]).await?, 64, "no_command");
    assert!(
        text.contains("tongs run --endpoint URL --script FILE") && text.contains("tongs --help"),
        "{text}"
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
    let port = dead_port()?;
    let url = format!("http://127.0.0.1:{port}");
    let text = refusal(&run_script(&url, "user hi\n", &[]).await?, 69, "connect");
    assert!(
        text.contains(&url) && text.contains("check that the server is running"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn the_repositorys_m0_script_is_a_script_the_binary_accepts() -> Res<()> {
    // The script is read whole before the server is asked, so a refusal that is `connect` means the script parsed.
    let port = dead_port()?;
    let url = format!("http://127.0.0.1:{port}");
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

/// The lines a script's runs printed before the one that failed, and the refusal that ended the command.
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
