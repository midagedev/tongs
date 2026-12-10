#![cfg(test)]
//! The first hour with the binary: the project file a new session reads, the one-shot prompt of `tongs run -p` with
//! what a pipe adds to it, and the refusals of `tongs chat --continue`, all through the real binary against the fake.
//! The proof that the project file's text reached the model is the body of the request the fake recorded, never a
//! line the binary printed. `tests/chat_pty.rs` holds the continue and the reopen in a terminal.

mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use tongs_fake::{FakeServer, Reply, StatusCode};

use common::{DEADLINE, Ran, Res, Setup, Tmp, script, tongs, tongs_with};

/// The cap on a piped input, in bytes (`app::input::STDIN_LIMIT`); a test that crosses it names the same number.
const STDIN_LIMIT: usize = 1 << 20;

/// The cap on the project file, in bytes (`app::project::LIMIT`).
const PROJECT_LIMIT: usize = 32 * 1024;

/// The path of `name` in `dir`, as the text of an argument.
fn at(dir: &Path, name: &str) -> Res<String> {
    Ok(dir
        .join(name)
        .to_str()
        .ok_or("a temporary path that is not UTF-8")?
        .to_owned())
}

/// `tongs` with `words` as the arguments, in `setup`.
async fn run_in(words: &[&str], setup: Setup<'_>) -> Res<Ran> {
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    tongs_with(DEADLINE, &args, &[], setup).await
}

/// A folder to work in: its state directory, and a script of the one line `user hi`.
struct Place {
    tmp: Tmp,
}

impl Place {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        fs::write(tmp.path().join("s.txt"), "user hi\n")?;
        Ok(Self { tmp })
    }

    /// The work folder: where `tongs run` is started, so where its project file is looked for.
    fn work(&self) -> std::path::PathBuf {
        self.tmp.path().join("work")
    }

    /// Writes the project file `bytes`.
    fn project(&self, bytes: impl AsRef<[u8]>) -> Res<()> {
        fs::write(self.work().join("AGENTS.md"), bytes)?;
        Ok(())
    }

    /// `tongs run` of `hi` against `url`, in the work folder, with `more` flags.
    async fn script(&self, url: &str, more: &[&str]) -> Res<Ran> {
        let (script, state) = (at(self.tmp.path(), "s.txt")?, at(self.tmp.path(), "state")?);
        let mut words = vec![
            "run",
            "--endpoint",
            url,
            "--script",
            &script,
            "--state-dir",
            &state,
        ];
        words.extend_from_slice(more);
        let work = self.work();
        run_in(
            &words,
            Setup {
                dir: Some(&work),
                ..Setup::default()
            },
        )
        .await
    }

    /// `tongs run -p PROMPT` against `url`, in the work folder, with `stdin` as its input and `more` flags.
    async fn prompt(
        &self,
        url: &str,
        prompt: &str,
        stdin: Option<&[u8]>,
        more: &[&str],
    ) -> Res<Ran> {
        let state = at(self.tmp.path(), "state")?;
        let mut words = vec!["run", "--endpoint", url, "--state-dir", &state];
        if !prompt.is_empty() {
            words.extend(["-p", prompt]);
        }
        words.extend_from_slice(more);
        let work = self.work();
        run_in(
            &words,
            Setup {
                dir: Some(&work),
                stdin,
            },
        )
        .await
    }
}

/// The messages of the first chat request the server received, as `(role, content)`.
fn messages(server: &FakeServer) -> Res<Vec<(String, String)>> {
    let request = server
        .requests()
        .into_iter()
        .find(|request| request.path.ends_with("/chat/completions"))
        .ok_or("no chat request was made")?;
    let body: serde_json::Value = serde_json::from_str(&request.body)?;
    let all = body["messages"].as_array().ok_or("no messages")?;
    all.iter()
        .map(|message| {
            Ok((
                message["role"].as_str().ok_or("no role")?.to_owned(),
                message["content"].as_str().ok_or("no content")?.to_owned(),
            ))
        })
        .collect()
}

/// Whether the server was asked for anything at all.
fn untouched(server: &FakeServer) -> bool {
    server.requests().is_empty()
}

/// The one refusal line `ran` printed: nothing on stdout, one line on stderr, `tongs: <name>: ... — <next step>`.
fn refusal(ran: &Ran, code: i32, name: &str) -> String {
    assert_eq!(ran.code, Some(code), "exit code; stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "", "a refusal prints nothing to stdout");
    assert_eq!(ran.stderr.lines().count(), 1, "one line: {}", ran.stderr);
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

fn pair(role: &str, content: &str) -> (String, String) {
    (role.to_owned(), content.to_owned())
}

// ---- the project file ----

#[tokio::test]
async fn the_project_file_is_the_system_message_of_the_request_the_server_got() -> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    let text = "Use tabs.\nNo trailing spaces.\n";
    place.project(text)?;
    let ran = place.script(&server.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [pair("system", text), pair("user", "hi")],
        "the file's text, as it is, is the first message; then the script's line"
    );
    // The evidence line of the round's report: the messages of the body the fake recorded
    // (`cargo test -p tongs-cli --test first_hour -- --nocapture`).
    println!("evidence: request messages = {:?}", messages(&server)?);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn no_file_no_system_message_and_only_the_name_agents_md_in_the_folder_itself_is_read()
-> Res<()> {
    let server =
        FakeServer::start([Reply::text("ok"), Reply::text("ok"), Reply::text("ok")]).await?;
    let place = Place::new()?;
    let ran = place.script(&server.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "no file is no refusal: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [pair("user", "hi")],
        "nothing was added"
    );

    // The names of the other harnesses, and a parent folder's AGENTS.md: none is read.
    fs::write(place.work().join("CLAUDE.md"), "not read")?;
    fs::write(place.tmp.path().join("AGENTS.md"), "the parent's, not read")?;
    let ran = place.script(&server.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let asked: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect();
    assert_eq!(asked.len(), 2);
    assert!(
        asked
            .iter()
            .all(|request| !request.body.contains("not read")),
        "no other name, no parent folder"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_scripts_own_system_line_comes_after_the_project_file_with_a_blank_line_between()
-> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    place.project("Project rules.\n")?;
    fs::write(
        place.tmp.path().join("s.txt"),
        "system Script rules.\nuser hi\n",
    )?;
    let ran = place.script(&server.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [
            pair("system", "Project rules.\n\nScript rules."),
            pair("user", "hi")
        ],
        "the file first, a blank line, the script's own"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn no_project_file_leaves_the_file_unread_even_when_it_would_be_refused() -> Res<()> {
    let server = FakeServer::start([Reply::text("ok"), Reply::text("ok")]).await?;
    let place = Place::new()?;
    place.project("Rules.\n")?;
    let ran = place.script(&server.url(), &["--no-project-file"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [pair("user", "hi")],
        "the file was not used"
    );
    place.project(vec![b'a'; PROJECT_LIMIT + 1])?;
    let ran = place.script(&server.url(), &["--no-project-file"]).await?;
    assert_eq!(
        ran.code,
        Some(0),
        "a file that would be refused is not looked at: {}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_file_over_the_limit_is_refused_by_name_with_nothing_sent_and_one_at_the_limit_is_read()
-> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    place.project(vec![b'a'; PROJECT_LIMIT + 1])?;
    let ran = place.script(&server.url(), &[]).await?;
    let text = refusal(&ran, 78, "project_file_too_large");
    assert!(
        text.contains("AGENTS.md") && text.contains("--no-project-file") && text.contains("32768"),
        "{text}"
    );
    assert!(
        untouched(&server),
        "the refusal comes before the server is asked anything"
    );
    place.project(vec![b'a'; PROJECT_LIMIT])?;
    let ran = place.script(&server.url(), &[]).await?;
    assert_eq!(
        ran.code,
        Some(0),
        "the limit itself is allowed: {}",
        ran.stderr
    );
    let first = messages(&server)?.into_iter().next().ok_or("no message")?;
    assert_eq!(
        (first.0.as_str(), first.1.len()),
        ("system", PROJECT_LIMIT),
        "and nothing of it was cut"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_file_that_is_not_utf8_or_not_a_file_is_refused_by_name_before_the_server_is_asked()
-> Res<()> {
    let server = FakeServer::start([Reply::text("never asked")]).await?;
    let place = Place::new()?;
    place.project([b'o', b'k', 0xff])?;
    let text = refusal(
        &place.script(&server.url(), &[]).await?,
        78,
        "project_file_not_utf8",
    );
    assert!(text.contains("offset 2"), "{text}");
    fs::remove_file(place.work().join("AGENTS.md"))?;
    fs::create_dir(place.work().join("AGENTS.md"))?;
    refusal(
        &place.script(&server.url(), &[]).await?,
        78,
        "project_file_not_a_file",
    );
    assert!(untouched(&server), "no request was made");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn tongs_config_says_whether_the_current_folder_has_the_file_and_never_refuses_for_it()
-> Res<()> {
    let place = Place::new()?;
    let work = place.work();
    let home = at(place.tmp.path(), "home")?;
    // The process's folder is the real one: a temporary folder behind a link (macOS) is named by its target.
    let path = at(&fs::canonicalize(&work)?, "AGENTS.md")?;
    let config = || async {
        let ran = tongs_with(
            DEADLINE,
            &[OsStr::new("config")],
            &[("HOME", &home)],
            Setup {
                dir: Some(&work),
                ..Setup::default()
            },
        )
        .await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
        Ok::<_, Box<dyn std::error::Error>>(ran.lines().last().map(|line| (*line).to_owned()))
    };
    assert_eq!(config().await?, Some(format!("project_file {path} absent")));
    place.project("rules")?;
    assert_eq!(config().await?, Some(format!("project_file {path} found")));
    place.project(vec![b'a'; PROJECT_LIMIT + 1])?;
    assert_eq!(
        config().await?,
        Some(format!(
            "project_file {path} refused (project_file_too_large)"
        )),
        "a refused file does not fail `tongs config`: it says what a session would meet"
    );
    Ok(())
}

#[tokio::test]
async fn a_chat_refuses_a_project_file_it_cannot_use_before_it_takes_the_terminal() -> Res<()> {
    let server = FakeServer::start([Reply::text("never asked")]).await?;
    let place = Place::new()?;
    place.project(vec![b'a'; PROJECT_LIMIT + 1])?;
    let (state, url) = (at(place.tmp.path(), "state")?, server.url());
    let work = at(place.tmp.path(), "work")?;
    let words = [
        "chat",
        "--endpoint",
        &url,
        "--state-dir",
        &state,
        "--work",
        &work,
    ];
    let ran = run_in(&words, Setup::default()).await?;
    refusal(&ran, 78, "project_file_too_large");
    // Without the file's use, the next refusal is the terminal's: the project file was the first.
    let mut skipped = words.to_vec();
    skipped.push("--no-project-file");
    let ran = run_in(&skipped, Setup::default()).await?;
    refusal(&ran, 78, "not_a_terminal");
    assert!(untouched(&server));
    server.shutdown().await?;
    Ok(())
}

// ---- the one-shot prompt ----

#[tokio::test]
async fn a_prompt_runs_without_a_script_the_answer_on_stdout_and_the_outcome_line_on_stderr()
-> Res<()> {
    let server = FakeServer::start([Reply::text("Hello there.")]).await?;
    let place = Place::new()?;
    let ran = place.prompt(&server.url(), "say hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stdout, "Hello there.\n",
        "the answer's text, alone, with the line end the show adds"
    );
    assert_eq!(
        ran.stderr.lines().count(),
        1,
        "one outcome line: {}",
        ran.stderr
    );
    let fields: Vec<&str> = ran.stderr.split_whitespace().collect();
    assert_eq!(fields.len(), 7, "the seven columns: {}", ran.stderr);
    assert_eq!(
        (fields.first().copied(), fields.last().copied()),
        (Some("1"), Some("stop")),
        "turn 1, ended by the model: {}",
        ran.stderr
    );
    assert_eq!(messages(&server)?, [pair("user", "say hi")]);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_piped_input_follows_the_prompt_after_a_blank_line() -> Res<()> {
    let server = FakeServer::start([Reply::text("Looks fine.")]).await?;
    let place = Place::new()?;
    let diff = "diff --git a/x b/x\n+added\n";
    let ran = place
        .prompt(&server.url(), "review this", Some(diff.as_bytes()), &[])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [pair("user", &format!("review this\n\n{diff}"))],
        "the typed text, a blank line, the pipe as it came"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_empty_pipe_adds_nothing_and_a_prompt_flag_with_the_script_flag_is_a_conflict() -> Res<()>
{
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    let ran = place.prompt(&server.url(), "alone", Some(b""), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(messages(&server)?, [pair("user", "alone")]);
    // Both given: a usage error, however it is spelled, and nothing runs.
    let (url, state) = (server.url(), at(place.tmp.path(), "state")?);
    let m0 = script("m0.txt");
    let m0 = m0.to_str().ok_or("a path that is not UTF-8")?;
    for flag in ["-p", "--prompt"] {
        let ran = run_in(
            &[
                "run",
                "--endpoint",
                &url,
                "--state-dir",
                &state,
                "--script",
                m0,
                flag,
                "x",
            ],
            Setup::default(),
        )
        .await?;
        let text = refusal(&ran, 64, "conflicting_flags");
        assert!(
            text.contains("--script") && text.contains("--prompt"),
            "{text}"
        );
    }
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.path.ends_with("/chat/completions"))
            .count(),
        1,
        "only the first run asked anything"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn standard_input_alone_with_neither_flag_is_an_error_naming_both_flags_and_is_not_read()
-> Res<()> {
    let server = FakeServer::start([Reply::text("never asked")]).await?;
    let place = Place::new()?;
    // A large input too: nothing reads it, so nothing refuses it.
    let big = vec![b'a'; STDIN_LIMIT * 2];
    let ran = place.prompt(&server.url(), "", Some(&big), &[]).await?;
    let text = refusal(&ran, 64, "nothing_to_run");
    assert!(
        text.contains("--script FILE") && text.contains("-p TEXT") && text.contains("--prompt"),
        "{text}"
    );
    assert!(untouched(&server));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_script_run_never_reads_standard_input() -> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    let url = server.url();
    let (script, state) = (
        at(place.tmp.path(), "s.txt")?,
        at(place.tmp.path(), "state")?,
    );
    let big = vec![b'a'; STDIN_LIMIT * 2];
    let work = place.work();
    let ran = run_in(
        &[
            "run",
            "--endpoint",
            &url,
            "--script",
            &script,
            "--state-dir",
            &state,
        ],
        Setup {
            dir: Some(&work),
            stdin: Some(&big),
        },
    )
    .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "an input over the cap is no concern of a script: {}",
        ran.stderr
    );
    assert_eq!(
        messages(&server)?,
        [pair("user", "hi")],
        "and none of it reached the model"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_piped_input_over_the_cap_or_not_utf8_is_refused_by_name_before_the_server_is_asked()
-> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    let over = vec![b'a'; STDIN_LIMIT + 1];
    let text = refusal(
        &place
            .prompt(&server.url(), "review", Some(&over), &[])
            .await?,
        65,
        "stdin_too_large",
    );
    assert!(text.contains("1048576"), "{text}");
    let text = refusal(
        &place
            .prompt(&server.url(), "review", Some(&[b'a', b'b', 0xff]), &[])
            .await?,
        65,
        "stdin_not_utf8",
    );
    assert!(text.contains("offset 2"), "{text}");
    assert!(untouched(&server), "no request was made");
    let exact = vec![b'a'; STDIN_LIMIT];
    let ran = place
        .prompt(&server.url(), "review", Some(&exact), &[])
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "the cap itself is allowed: {}",
        ran.stderr
    );
    let last = messages(&server)?.pop().ok_or("no message")?;
    assert_eq!(
        last.1.len(),
        "review\n\n".len() + STDIN_LIMIT,
        "nothing was cut"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_prompt_that_is_empty_in_both_places_is_a_usage_error() -> Res<()> {
    let server = FakeServer::start([Reply::text("never asked")]).await?;
    let place = Place::new()?;
    let (url, state) = (server.url(), at(place.tmp.path(), "state")?);
    let work = place.work();
    let ran = run_in(
        &["run", "--endpoint", &url, "--state-dir", &state, "-p", ""],
        Setup {
            dir: Some(&work),
            stdin: Some(b"\n"),
        },
    )
    .await?;
    refusal(&ran, 64, "empty_prompt");
    assert!(untouched(&server));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_failure_of_a_prompt_names_the_prompt_where_a_script_names_its_line_and_exits_as_a_script_does()
-> Res<()> {
    let server =
        FakeServer::start([Reply::error(StatusCode::UNAUTHORIZED, "invalid api key")]).await?;
    let place = Place::new()?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(
        ran.code,
        Some(77),
        "the server refused the key: {}",
        ran.stderr
    );
    assert_eq!(ran.stdout, "", "nothing was answered");
    assert_eq!(ran.stderr.lines().count(), 1, "{}", ran.stderr);
    assert!(
        ran.stderr.starts_with("tongs: http_401: ") && ran.stderr.contains("(the prompt)"),
        "{}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn the_project_file_goes_with_a_prompt_too_and_no_project_file_turns_it_off() -> Res<()> {
    let server = FakeServer::start([Reply::text("a"), Reply::text("b")]).await?;
    let place = Place::new()?;
    place.project("House rules.\n")?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [pair("system", "House rules.\n"), pair("user", "hi")]
    );
    let ran = place
        .prompt(&server.url(), "hi", None, &["--no-project-file"])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let second = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .nth(1)
        .ok_or("a second request")?;
    assert!(!second.body.contains("House rules"), "{}", second.body);
    server.shutdown().await?;
    Ok(())
}

// ---- continue ----

#[tokio::test]
async fn continue_with_a_session_or_new_is_a_usage_error_and_with_nothing_to_continue_says_so()
-> Res<()> {
    let server = FakeServer::start([Reply::text("never asked")]).await?;
    let place = Place::new()?;
    let (url, state) = (server.url(), at(place.tmp.path(), "state")?);
    let id = "0123456789abcdef0123456789abcdef";
    for (more, first, second) in [
        (
            vec!["--continue", "--session", id],
            "--continue",
            "--session",
        ),
        (vec!["-c", "--new"], "--continue", "--new"),
    ] {
        let mut words = vec!["chat", "--endpoint", &url, "--state-dir", &state];
        words.extend(more);
        let text = refusal(
            &run_in(&words, Setup::default()).await?,
            64,
            "conflicting_flags",
        );
        assert!(text.contains(first) && text.contains(second), "{text}");
    }
    // Neither the state directory nor a session is there: a named refusal, before the terminal is asked for.
    for flag in ["--continue", "-c"] {
        let words = ["chat", "--endpoint", &url, "--state-dir", &state, flag];
        let text = refusal(
            &run_in(&words, Setup::default()).await?,
            64,
            "no_session_to_continue",
        );
        assert!(
            text.contains("tongs chat") && text.contains("start one"),
            "it says to start one: {text}"
        );
    }
    assert!(untouched(&server));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_state_directory_whose_sessions_asked_nothing_has_nothing_to_continue() -> Res<()> {
    // A journal that holds no whole line is a session that cannot be read: it is passed over and counted.
    let place = Place::new()?;
    let sessions = place.tmp.path().join("state").join("sessions");
    let id = "0123456789abcdef0123456789abcdef";
    fs::create_dir_all(sessions.join(id))?;
    fs::write(sessions.join(id).join("journal.jsonl"), "")?;
    let (state, work) = (
        at(place.tmp.path(), "state")?,
        at(place.tmp.path(), "work")?,
    );
    let words = [
        "chat",
        "--endpoint",
        "http://127.0.0.1:9",
        "--state-dir",
        &state,
        "--work",
        &work,
        "-c",
    ];
    let text = refusal(
        &run_in(&words, Setup::default()).await?,
        64,
        "no_session_to_continue",
    );
    assert!(
        text.contains("(one journal could not be read; `tongs sessions` says why)"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_one_shot_prompt_leaves_a_session_that_continue_would_find() -> Res<()> {
    // `tongs sessions` lists what `tongs run -p` left; `--continue` reads the same listing.
    let server = FakeServer::start([Reply::text("first"), Reply::text("second")]).await?;
    let place = Place::new()?;
    place.prompt(&server.url(), "one", None, &[]).await?;
    let state = at(place.tmp.path(), "state")?;
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("sessions"),
            OsStr::new("--state-dir"),
            OsStr::new(&state),
        ],
        &[],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(ran.lines().len(), 1, "{}", ran.stdout);
    assert!(ran.stdout.contains("  1 turn  "), "{}", ran.stdout);
    server.shutdown().await?;
    Ok(())
}
