#![cfg(test)]

mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use tongs_fake::{Answer, FakeServer, Finish, Reply, StatusCode};

use common::{DEADLINE, Ran, Res, Setup, Tmp, script, tongs, tongs_with};

const STDIN_LIMIT: usize = 1 << 20;

const PROJECT_LIMIT: usize = 32 * 1024;

const NO_TOOLS: &str = include_str!("../src/system/no_tools.md");

const PROJECT_HEADING: &str = "\n\n# Project instructions (from AGENTS.md)\n\n";

fn built_in() -> String {
    NO_TOOLS.trim_end_matches('\n').to_owned()
}

fn system_with(project: &str) -> String {
    format!("{}{PROJECT_HEADING}{project}", built_in())
}

fn at(dir: &Path, name: &str) -> Res<String> {
    Ok(dir
        .join(name)
        .to_str()
        .ok_or("a temporary path that is not UTF-8")?
        .to_owned())
}

async fn run_in(words: &[&str], setup: Setup<'_>) -> Res<Ran> {
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    tongs_with(DEADLINE, &args, &[], setup).await
}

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

    fn work(&self) -> std::path::PathBuf {
        self.tmp.path().join("work")
    }

    fn project(&self, bytes: impl AsRef<[u8]>) -> Res<()> {
        fs::write(self.work().join("AGENTS.md"), bytes)?;
        Ok(())
    }

    fn claude(&self, bytes: impl AsRef<[u8]>) -> Res<()> {
        fs::write(self.work().join("CLAUDE.md"), bytes)?;
        Ok(())
    }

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

fn untouched(server: &FakeServer) -> bool {
    server.requests().is_empty()
}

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

#[tokio::test]
async fn the_project_file_is_the_system_message_of_the_request_the_server_got() -> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    let text = "Use tabs.\nNo trailing spaces.\n";
    place.project(text)?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [pair("system", &system_with(text)), pair("user", "hi")],
        "the built-in text, the heading and the file's text as it is are the first message; then the prompt"
    );
    println!("evidence: request messages = {:?}", messages(&server)?);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn no_file_is_the_built_in_text_alone_and_only_the_name_agents_md_in_the_folder_itself_is_read()
-> Res<()> {
    let server =
        FakeServer::start([Reply::text("ok"), Reply::text("ok"), Reply::text("ok")]).await?;
    let place = Place::new()?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "no file is no refusal: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [pair("system", &built_in()), pair("user", "hi")],
        "nothing was added to the built-in text"
    );

    // RE-PIN(2026-12-12): the other harness's name here was `CLAUDE.md`. A folder with no AGENTS.md now has its CLAUDE.md
    // read (the tests below), so the folder's file of that name leaves this list for the parent's, and `GEMINI.md`, a
    // name still not read, stands in the folder. FAIL-first: the mutant that reads every `.md` name of the folder.
    fs::write(place.work().join("GEMINI.md"), "OTHER-HARNESS-FILE")?;
    fs::write(place.tmp.path().join("AGENTS.md"), "PARENT-FOLDER-FILE")?;
    fs::write(place.tmp.path().join("CLAUDE.md"), "PARENT-FOLDER-CLAUDE")?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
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
            .all(|request| !request.body.contains("OTHER-HARNESS-FILE")
                && !request.body.contains("PARENT-FOLDER-FILE")
                && !request.body.contains("PARENT-FOLDER-CLAUDE")),
        "no other name, no parent folder"
    );
    server.shutdown().await?;
    Ok(())
}

const CLAUDE_HEADING: &str = "\n\n# Project instructions (from CLAUDE.md)\n\n";

#[tokio::test]
async fn a_folder_with_only_a_claude_md_has_it_read_under_its_own_heading_and_the_run_says_which_file_it_read()
-> Res<()> {
    let server = FakeServer::start([Reply::text("ok"), Reply::text("ok")]).await?;
    let place = Place::new()?;
    let text = "Use spaces.\n@docs/more.md\n";
    place.claude(text)?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [
            pair("system", &format!("{}{CLAUDE_HEADING}{text}", built_in())),
            pair("user", "hi")
        ],
        "the built-in text, a heading that names the CLAUDE.md, and its text as it is, the import line too"
    );
    assert_eq!(
        ran.stderr
            .lines()
            .filter(|line| line.starts_with(
                "the project file is CLAUDE.md, because this folder has no AGENTS.md: "
            ))
            .count(),
        1,
        "the standard error says once which file it read, by name: {}",
        ran.stderr
    );
    assert!(
        !ran.stdout.contains("the project file is"),
        "the answer on standard output is the answer alone: {}",
        ran.stdout
    );
    let ran = place
        .prompt(&server.url(), "hi", None, &["--no-project-file"])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let asked: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect();
    let body: serde_json::Value = serde_json::from_str(&asked[1].body)?;
    assert_eq!(
        body["messages"][0]["content"].as_str(),
        Some(built_in().as_str()),
        "the built-in text alone"
    );
    assert!(
        !ran.stderr.contains("the project file is"),
        "a file not looked for is not named: {}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn with_both_files_the_agents_md_is_the_text_and_the_run_names_the_claude_md_as_not_read()
-> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    place.project("AGENTS-RULES\n")?;
    place.claude("CLAUDE-RULES\n")?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [
            pair("system", &system_with("AGENTS-RULES\n")),
            pair("user", "hi")
        ],
        "the AGENTS.md under its own heading, as before; nothing of the CLAUDE.md"
    );
    assert!(
        ran.stderr
            .lines()
            .any(|line| line
                == "the project file is AGENTS.md; the CLAUDE.md beside it was not read"),
        "the standard error names the file left unread: {}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_agents_md_alone_is_the_request_it_always_was_and_says_nothing() -> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    place.project("Use tabs.\n")?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [
            pair(
                "system",
                &format!(
                    "{}\n\n# Project instructions (from AGENTS.md)\n\nUse tabs.\n",
                    NO_TOOLS.trim_end_matches('\n')
                )
            ),
            pair("user", "hi")
        ],
        "the bytes a session in such a folder has always sent: the heading is the literal, not built from a name"
    );
    assert!(
        !ran.stderr.contains("the project file is"),
        "the plain case is not announced: {}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_agents_md_that_is_refused_is_not_answered_with_the_claude_md_beside_it() -> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    place.project(vec![b'a'; PROJECT_LIMIT + 1])?;
    place.claude("CLAUDE-RULES\n")?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    let text = refusal(&ran, 78, "project_file_too_large");
    assert!(
        text.contains("AGENTS.md") && !text.contains("CLAUDE.md"),
        "the refusal names the AGENTS.md: {text}"
    );
    assert!(untouched(&server), "no request went out");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_script_run_sends_its_own_system_line_alone_and_never_reads_the_project_file() -> Res<()>
{
    let server =
        FakeServer::start([Reply::text("ok"), Reply::text("ok"), Reply::text("ok")]).await?;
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
        [pair("system", "Script rules."), pair("user", "hi")],
        "the script's own line alone: nothing of the file's text, no blank line"
    );
    place.project(vec![b'a'; PROJECT_LIMIT + 1])?;
    for more in [&[][..], &["--no-project-file"]] {
        let ran = place.script(&server.url(), more).await?;
        assert_eq!(
            ran.code,
            Some(0),
            "the file is not looked at, so it is not refused: {}",
            ran.stderr
        );
    }
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn no_project_file_leaves_the_file_unread_even_when_it_would_be_refused() -> Res<()> {
    let server = FakeServer::start([Reply::text("ok"), Reply::text("ok")]).await?;
    let place = Place::new()?;
    place.project("Rules.\n")?;
    let ran = place
        .prompt(&server.url(), "hi", None, &["--no-project-file"])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [pair("system", &built_in()), pair("user", "hi")],
        "the file was not used"
    );
    place.project(vec![b'a'; PROJECT_LIMIT + 1])?;
    let ran = place
        .prompt(&server.url(), "hi", None, &["--no-project-file"])
        .await?;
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
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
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
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(
        ran.code,
        Some(0),
        "the limit itself is allowed: {}",
        ran.stderr
    );
    let first = messages(&server)?.into_iter().next().ok_or("no message")?;
    assert_eq!(
        (first.0.as_str(), first.1.len()),
        ("system", system_with(&"a".repeat(PROJECT_LIMIT)).len()),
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
        &place.prompt(&server.url(), "hi", None, &[]).await?,
        78,
        "project_file_not_utf8",
    );
    assert!(text.contains("offset 2"), "{text}");
    fs::remove_file(place.work().join("AGENTS.md"))?;
    fs::create_dir(place.work().join("AGENTS.md"))?;
    refusal(
        &place.prompt(&server.url(), "hi", None, &[]).await?,
        78,
        "project_file_not_a_file",
    );
    assert!(untouched(&server), "no request was made");
    server.shutdown().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_to_nothing_is_refused_by_name_a_link_to_a_file_is_read_and_config_says_what_a_session_meets()
-> Res<()> {
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let place = Place::new()?;
    let link = place.work().join("AGENTS.md");
    let home = at(place.tmp.path(), "home")?;
    std::os::unix::fs::symlink("CLAUDE.md", &link)?;
    let text = refusal(
        &place.prompt(&server.url(), "hi", None, &[]).await?,
        78,
        "project_file_dangling_link",
    );
    assert!(
        text.contains("AGENTS.md")
            && text.contains("CLAUDE.md")
            && text.contains("--no-project-file"),
        "{text}"
    );
    assert!(
        untouched(&server),
        "the refusal comes before the server is asked"
    );
    let work = place.work();
    let config_line = || async {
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
    let path = at(&fs::canonicalize(&work)?, "AGENTS.md")?;
    assert_eq!(
        config_line().await?,
        Some(format!(
            "project_file {path} refused (project_file_dangling_link)"
        )),
        "`tongs config` says what a session would meet, and not `absent`"
    );
    fs::write(place.work().join("CLAUDE.md"), "Rules by link.\n")?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        messages(&server)?,
        [
            pair("system", &system_with("Rules by link.\n")),
            pair("user", "hi")
        ],
        "the link's target is the system message"
    );
    assert_eq!(
        config_line().await?,
        Some(format!("project_file {path} found"))
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn tongs_config_says_whether_the_current_folder_has_the_file_and_never_refuses_for_it()
-> Res<()> {
    let place = Place::new()?;
    let work = place.work();
    let home = at(place.tmp.path(), "home")?;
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
    let mut skipped = words.to_vec();
    skipped.push("--no-project-file");
    let ran = run_in(&skipped, Setup::default()).await?;
    refusal(&ran, 78, "not_a_terminal");
    assert!(untouched(&server));
    server.shutdown().await?;
    Ok(())
}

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
    assert_eq!(
        messages(&server)?,
        [pair("system", &built_in()), pair("user", "say hi")],
        "no project file: the built-in text of a session with no tools, then the prompt"
    );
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
        [
            pair("system", &built_in()),
            pair("user", &format!("review this\n\n{diff}"))
        ],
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
    assert_eq!(
        messages(&server)?,
        [pair("system", &built_in()), pair("user", "alone")]
    );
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
async fn a_failure_of_a_prompt_names_no_place_where_a_script_names_its_line_and_exits_as_a_script_does()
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
    // RE-PIN(2026-12-12): this said `(the prompt)`, a placeholder the first-run audit read as a leak.
    assert!(
        ran.stderr.starts_with("tongs: http_401: ") && !ran.stderr.contains("(the prompt)"),
        "{}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn in_one_folder_a_prompt_reads_the_project_file_and_a_script_does_not_and_the_switch_turns_the_prompts_off()
-> Res<()> {
    let server = FakeServer::start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let place = Place::new()?;
    place.project("House rules.\n")?;
    let ran = place.prompt(&server.url(), "hi", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let ran = place
        .prompt(&server.url(), "hi", None, &["--no-project-file"])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let ran = place.script(&server.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let bodies: Vec<String> = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .map(|request| request.body)
        .collect();
    assert_eq!(bodies.len(), 3, "three requests");
    let read: Vec<bool> = bodies
        .iter()
        .map(|body| body.contains("House rules"))
        .collect();
    assert_eq!(
        read,
        [true, false, false],
        "the prompt read the file; the prompt with the switch and the script did not"
    );
    server.shutdown().await?;
    Ok(())
}

fn incomplete(ran: &Ran) -> Res<(String, String)> {
    assert_eq!(
        ran.code,
        Some(79),
        "an answer that is not whole is exit 79; stderr: {}",
        ran.stderr
    );
    let lines: Vec<&str> = ran.stderr.lines().collect();
    let [outcome, refusal] = lines.as_slice() else {
        return Err(format!(
            "the outcome line and one refusal line wanted: {}",
            ran.stderr
        )
        .into());
    };
    assert!(
        refusal.starts_with("tongs: incomplete_answer: ") && refusal.contains(" — "),
        "the refusal line names the reason and a next step: {refusal}"
    );
    Ok(((*outcome).to_owned(), (*refusal).to_owned()))
}

#[tokio::test]
async fn an_answer_cut_by_the_length_limit_is_exit_79_with_what_arrived_on_stdout_and_the_reason_on_stderr()
-> Res<()> {
    let server = FakeServer::start([Reply::Answer(
        Answer::text("The first half of the ans").with_finish(Finish::Length),
    )])
    .await?;
    let place = Place::new()?;
    let ran = place.prompt(&server.url(), "say it all", None, &[]).await?;
    let (outcome, refusal) = incomplete(&ran)?;
    assert_eq!(
        ran.stdout, "The first half of the ans\n",
        "what arrived is on stdout, so `> answer.txt` holds the part, and the exit code says it is a part"
    );
    assert_eq!(
        outcome.split_whitespace().last(),
        Some("length"),
        "the outcome line ends in the finish reason as sent: {outcome}"
    );
    assert!(refusal.contains("cut by the length limit"), "{refusal}");
    server.shutdown().await?;
    Ok(())
}

fn nothing() -> Reply {
    Reply::Answer(Answer::text("").with_reasoning("a long plan, and no answer"))
}

#[tokio::test]
async fn an_empty_answer_is_asked_again_once_and_a_whole_answer_after_it_is_exit_0() -> Res<()> {
    let server = FakeServer::start([nothing(), Reply::text("Here it is.")]).await?;
    let place = Place::new()?;
    let ran = place
        .prompt(&server.url(), "say something", None, &[])
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stdout, "Here it is.\n",
        "only the second answer is the answer"
    );
    let ends: Vec<&str> = ran
        .stderr
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .collect();
    assert_eq!(
        ends,
        ["empty:asked", "stop"],
        "one outcome line a request: the first says it was empty and asked again, the second is the answer: {}",
        ran.stderr
    );
    let bodies: Vec<String> = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .map(|request| request.body)
        .collect();
    assert_eq!(bodies.len(), 2, "each attempt is a request");
    assert!(
        bodies[1].contains("your last answer held neither text nor a tool call")
            && !bodies[1].contains("a long plan"),
        "the second request carries the note and nothing of the empty answer: {}",
        bodies[1]
    );
    server.shutdown().await?;
    Ok(())
}

// RE-PIN(2026-12-12): this was `an_empty_answer_is_exit_79_and_says_so`, one scripted empty answer and exit 79. The run
// now asks once more after an empty answer, so one empty answer is followed by a second request and the script, out of
// replies, answers 500 (exit 75); exit 79 is two empty answers in a row, and its line says it was asked again. FAIL-first:
// the old test against the new run read `left: Some(75) right: Some(79)` on `1 201 0 201 - no_floor empty:asked`.
#[tokio::test]
async fn two_empty_answers_in_a_row_are_exit_79_and_say_it_was_asked_again() -> Res<()> {
    let server = FakeServer::start([nothing(), nothing(), Reply::text("never asked")]).await?;
    let place = Place::new()?;
    let ran = place
        .prompt(&server.url(), "say nothing", None, &[])
        .await?;
    assert_eq!(ran.code, Some(79), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "", "nothing arrived");
    let last = ran.stderr.lines().last().unwrap_or_default().to_owned();
    assert!(
        last.starts_with("tongs: incomplete_answer: ")
            && last.contains("again with no text when tongs asked it once more")
            && last.contains(" — "),
        "the refusal line names the reason, that it was asked again, and a next step: {}",
        ran.stderr
    );
    let ends: Vec<&str> = ran
        .stderr
        .lines()
        .filter(|line| !line.starts_with("tongs: "))
        .filter_map(|line| line.split_whitespace().last())
        .collect();
    assert_eq!(
        ends,
        ["empty:asked", "empty:twice"],
        "an outcome line a request, ending in the word for what the run did with its answer: {}",
        ran.stderr
    );
    let sent = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .count();
    assert_eq!(
        sent, 2,
        "asked once more and no more: the third reply was not taken"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_whole_answer_is_exit_0_with_one_stderr_line_and_a_script_keeps_exit_0_for_a_cut_answer()
-> Res<()> {
    let server = FakeServer::start([
        Reply::text("All of it."),
        Reply::Answer(Answer::text("Half of").with_finish(Finish::Length)),
    ])
    .await?;
    let place = Place::new()?;
    let ran = place.prompt(&server.url(), "say it", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "All of it.\n");
    assert_eq!(
        ran.stderr.lines().count(),
        1,
        "the outcome line only: {}",
        ran.stderr
    );
    let ran = place.script(&server.url(), &[]).await?;
    assert_eq!(
        ran.code,
        Some(0),
        "a script run is not checked for a whole answer: {}",
        ran.stderr
    );
    assert_eq!(
        ran.lines()
            .last()
            .and_then(|line| line.split_whitespace().last()),
        Some("length"),
        "the script's line says the answer was cut: {}",
        ran.stdout
    );
    server.shutdown().await?;
    Ok(())
}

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
async fn a_state_directory_whose_only_journal_cannot_be_read_has_nothing_to_continue_and_counts_it()
-> Res<()> {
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

async fn chat_from(place: &Place, dir: &Path, more: &[&str]) -> Res<Ran> {
    let state = at(place.tmp.path(), "state")?;
    let mut words = vec![
        "chat",
        "--endpoint",
        "http://127.0.0.1:9",
        "--state-dir",
        &state,
    ];
    words.extend_from_slice(more);
    run_in(
        &words,
        Setup {
            dir: Some(dir),
            ..Setup::default()
        },
    )
    .await
}

async fn sessions_from(place: &Place, dir: &Path) -> Res<Ran> {
    let state = at(place.tmp.path(), "state")?;
    let args = [
        OsStr::new("sessions"),
        OsStr::new("--state-dir"),
        OsStr::new(&state),
    ];
    tongs_with(
        DEADLINE,
        &args,
        &[],
        Setup {
            dir: Some(dir),
            ..Setup::default()
        },
    )
    .await
}

fn elsewhere(place: &Place) -> Res<std::path::PathBuf> {
    let dir = place.tmp.path().join("elsewhere");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn arg_of(dir: &Path) -> Res<String> {
    Ok(dir
        .to_str()
        .ok_or("a temporary path that is not UTF-8")?
        .to_owned())
}

fn canonical(dir: &Path) -> Res<String> {
    Ok(fs::canonicalize(dir)?
        .to_str()
        .ok_or("a temporary path that is not UTF-8")?
        .to_owned())
}

#[tokio::test]
async fn a_one_shot_prompt_leaves_a_session_that_continue_finds_only_from_the_folder_it_was_started_in()
-> Res<()> {
    let server = FakeServer::start([Reply::text("first")]).await?;
    let place = Place::new()?;
    let (work, other) = (place.work(), elsewhere(&place)?);
    let (here, there) = (arg_of(&work)?, arg_of(&other)?);
    let before = chat_from(&place, &work, &["-c", "--work", &here]).await?;
    let text = refusal(&before, 64, "no_session_to_continue");
    assert!(
        text.contains("holds no session to continue") && !text.contains("another folder"),
        "an empty state directory says no more than it did: {text}"
    );
    let ran = place.prompt(&server.url(), "one", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let folder = canonical(&work)?;
    let listed = sessions_from(&place, &work).await?;
    assert_eq!(listed.code, Some(0), "stderr: {}", listed.stderr);
    assert_eq!(listed.lines().len(), 1, "{}", listed.stdout);
    assert!(listed.stdout.contains("  1 turn  "), "{}", listed.stdout);
    assert!(
        listed.stdout.contains(&format!("  {folder} (here)  ")),
        "the run's folder is the FOLDER of its line, marked as this one: {}",
        listed.stdout
    );
    let state = arg_of(&place.tmp.path().join("state"))?;
    let from_elsewhere = tongs(
        DEADLINE,
        &[
            OsStr::new("sessions"),
            OsStr::new("--state-dir"),
            OsStr::new(&state),
        ],
        &[],
    )
    .await?;
    assert!(
        from_elsewhere.stdout.contains(&format!("  {folder}  "))
            && !from_elsewhere.stdout.contains("(here)"),
        "from another folder the same line names the folder and marks nothing: {}",
        from_elsewhere.stdout
    );
    let text = refusal(
        &chat_from(&place, &other, &["-c", "--work", &there]).await?,
        64,
        "no_session_to_continue",
    );
    assert!(
        text.contains("holds no session of this folder to continue")
            && text.contains(
                "(one session belongs to another folder; `tongs sessions` says where each is, and `tongs chat --session ID --here` opens one here)"
            ),
        "{text}"
    );
    refusal(
        &chat_from(&place, &other, &["-c", "--work", &here]).await?,
        78,
        "not_a_terminal",
    );
    refusal(
        &chat_from(&place, &work, &["-c"]).await?,
        78,
        "not_a_terminal",
    );
    let text = refusal(
        &chat_from(&place, &other, &["--continue"]).await?,
        64,
        "no_session_to_continue",
    );
    assert!(
        text.contains("one session belongs to another folder"),
        "{text}"
    );
    server.shutdown().await?;
    Ok(())
}

fn listed_id(listed: &Ran) -> Res<String> {
    Ok(listed
        .stdout
        .split_whitespace()
        .next()
        .ok_or("tongs sessions listed nothing")?
        .to_owned())
}

#[tokio::test]
async fn a_session_is_opened_by_its_id_from_its_own_folder_and_from_another_only_on_purpose()
-> Res<()> {
    let server = FakeServer::start([Reply::text("first")]).await?;
    let place = Place::new()?;
    let (work, other) = (place.work(), elsewhere(&place)?);
    let (here, there) = (arg_of(&work)?, arg_of(&other)?);
    let ran = place.prompt(&server.url(), "one", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let id = listed_id(&sessions_from(&place, &work).await?)?;
    let (started, current) = (canonical(&work)?, canonical(&other)?);
    refusal(
        &chat_from(&place, &other, &["--session", &id, "--work", &here]).await?,
        78,
        "not_a_terminal",
    );
    let text = refusal(
        &chat_from(&place, &other, &["--session", &id, "--work", &there]).await?,
        64,
        "session_in_another_folder",
    );
    assert_eq!(
        text.trim_end(),
        format!(
            "tongs: session_in_another_folder: session {id} was started in {started}, not in {current} — run it from {started} (or pass --work {started}), or pass --here to open it in {current} on purpose"
        ),
        "the refusal names the session, where it was started, where it was asked for, and both ways on"
    );
    refusal(
        &chat_from(&place, &other, &["--session", &id]).await?,
        64,
        "session_in_another_folder",
    );
    refusal(
        &chat_from(
            &place,
            &other,
            &["--session", &id, "--here", "--work", &there],
        )
        .await?,
        78,
        "not_a_terminal",
    );
    refusal(
        &chat_from(&place, &other, &["--here", "--session", &id]).await?,
        78,
        "not_a_terminal",
    );
    let after = sessions_from(&place, &other).await?;
    assert!(
        after.stdout.contains(&format!("  {started}  ")) && !after.stdout.contains("(here)"),
        "the session is still the folder it was started in's: {}",
        after.stdout
    );
    for words in [
        vec!["--here"],
        vec!["--here", "--new"],
        vec!["-c", "--here"],
        vec!["--here", "--continue"],
    ] {
        let ran = chat_from(&place, &work, &words).await?;
        assert_eq!(ran.code, Some(64), "{words:?}: {}", ran.stderr);
        assert!(
            ran.stderr.starts_with("tongs: needs_flag: ")
                || ran.stderr.starts_with("tongs: conflicting_flags: "),
            "{words:?}: {}",
            ran.stderr
        );
        assert!(ran.stderr.contains("--here"), "{words:?}: {}", ran.stderr);
    }
    server.shutdown().await?;
    Ok(())
}

const OLD_JOURNAL: &str = concat!(
    r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1765000000000,"kind":"header","system":"You are terse.","wire":{"version":1,"reasoning":"send"},"why":"start"}"#,
    "\n",
    r#"{"v":1,"id":"00000000000000000000000000000002","parent":"00000000000000000000000000000001","at":1765000000001,"kind":"user","text":"Name a colour.","origin":"typed"}"#,
    "\n",
);

#[tokio::test]
async fn a_session_written_before_folders_were_recorded_is_never_taken_for_this_one_s_and_opens_with_here()
-> Res<()> {
    let place = Place::new()?;
    let (work, other) = (place.work(), elsewhere(&place)?);
    let id = "000000000000000000000000000000aa";
    let dir = place.tmp.path().join("state").join("sessions").join(id);
    fs::create_dir_all(&dir)?;
    let journal = dir.join("journal.jsonl");
    fs::write(&journal, OLD_JOURNAL)?;
    let here = arg_of(&work)?;
    let listed = sessions_from(&place, &work).await?;
    assert_eq!(listed.code, Some(0), "stderr: {}", listed.stderr);
    assert!(
        listed.stdout.contains("  -  -  Name a colour.") && !listed.stdout.contains("(here)"),
        "its folder is a dash: it is not known, so it is not guessed: {}",
        listed.stdout
    );
    let text = refusal(
        &chat_from(&place, &work, &["-c", "--work", &here]).await?,
        64,
        "no_session_to_continue",
    );
    assert!(
        text.contains("(one session has no recorded folder; `tongs sessions` says where each is, and `tongs chat --session ID --here` opens one here)"),
        "{text}"
    );
    let text = refusal(
        &chat_from(&place, &other, &["--session", id, "--work", &here]).await?,
        64,
        "session_folder_not_recorded",
    );
    assert!(
        text.contains(&format!(
            "session {id} is older than the record of a session's folder"
        )) && text.contains("--here to open it in "),
        "{text}"
    );
    refusal(
        &chat_from(
            &place,
            &other,
            &["--session", id, "--work", &here, "--here"],
        )
        .await?,
        78,
        "not_a_terminal",
    );
    assert_eq!(
        fs::read_to_string(&journal)?,
        OLD_JOURNAL,
        "none of this wrote a folder into the old journal"
    );
    Ok(())
}

fn bodies(server: &FakeServer) -> Vec<String> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .map(|request| request.body)
        .collect()
}

async fn script_from(place: &Place, url: &str, dir: &Path, more: &[&str]) -> Res<Ran> {
    let (script, state) = (
        at(place.tmp.path(), "s.txt")?,
        at(place.tmp.path(), "state")?,
    );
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
    run_in(
        &words,
        Setup {
            dir: Some(dir),
            ..Setup::default()
        },
    )
    .await
}

#[tokio::test]
async fn the_same_script_run_from_two_folders_sends_the_same_bytes_whether_or_not_one_holds_a_project_file()
-> Res<()> {
    let server = FakeServer::start([Reply::text("ok"), Reply::text("ok")]).await?;
    let place = Place::new()?;
    place.project("House rules.\nBe terse.\n")?;
    let bare = elsewhere(&place)?;
    let with_file = place.work();
    for dir in [&with_file, &bare] {
        let ran = script_from(&place, &server.url(), dir, &[]).await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    }
    let sent = bodies(&server);
    assert_eq!(sent.len(), 2, "one request from each folder: {sent:?}");
    assert!(
        !sent[0].contains("House rules") && sent[0] == sent[1],
        "the two folders' requests are the same bytes:\n{}\n{}",
        sent[0],
        sent[1]
    );
    server.shutdown().await?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn not_utf8_folder(place: &Place) -> Res<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let name = std::ffi::OsString::from_vec(b"not-utf8-\xff".to_vec());
    let dir = place.tmp.path().join(name);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(target_os = "linux")]
fn first_lines(place: &Place) -> Res<Vec<String>> {
    let mut lines = Vec::new();
    for entry in fs::read_dir(place.tmp.path().join("state").join("sessions"))? {
        let path = entry?.path();
        let named = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if named.len() != 32 || !named.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let journal = fs::read_to_string(path.join("journal.jsonl"))?;
        lines.push(journal.lines().next().ok_or("an empty journal")?.to_owned());
    }
    Ok(lines)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_current_folder_that_cannot_be_granted_stops_nothing_that_only_records_it_and_a_prompt_still_names_it()
-> Res<()> {
    let server = FakeServer::start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let place = Place::new()?;
    let bad = not_utf8_folder(&place)?;
    let ran = place.prompt(&server.url(), "one", None, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let folder = canonical(&place.work())?;
    let listed = sessions_from(&place, &bad).await?;
    assert_eq!(listed.code, Some(0), "stderr: {}", listed.stderr);
    assert!(
        listed.stdout.contains(&format!("  {folder}  ")) && !listed.stdout.contains("(here)"),
        "the list names the session's folder and marks nothing, where it cannot be known: {}",
        listed.stdout
    );
    let ran = script_from(&place, &server.url(), &bad, &[]).await?;
    assert_eq!(ran.code, Some(0), "a script run: stderr: {}", ran.stderr);
    let ran = run_in(
        &[
            "run",
            "--endpoint",
            &server.url(),
            "--state-dir",
            &at(place.tmp.path(), "state")?,
            "--no-project-file",
            "-p",
            "two",
        ],
        Setup {
            dir: Some(&bad),
            ..Setup::default()
        },
    )
    .await?;
    assert_eq!(ran.code, Some(0), "no project file: stderr: {}", ran.stderr);
    let lines = first_lines(&place)?;
    assert_eq!(lines.len(), 3, "three sessions: {lines:?}");
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.contains(r#""folder""#))
            .count(),
        1,
        "only the run from a folder that could be granted recorded one; the two from the other record none: {lines:?}"
    );
    let before = bodies(&server).len();
    let refused = place_prompt_from(&place, &server.url(), &bad).await?;
    refusal(&refused, 64, "bad_root");
    assert_eq!(
        bodies(&server).len(),
        before,
        "a prompt that needs the folder is refused before the server is asked"
    );
    server.shutdown().await?;
    Ok(())
}

#[cfg(target_os = "linux")]
async fn place_prompt_from(place: &Place, url: &str, dir: &Path) -> Res<Ran> {
    let state = at(place.tmp.path(), "state")?;
    run_in(
        &[
            "run",
            "--endpoint",
            url,
            "--state-dir",
            &state,
            "-p",
            "three",
        ],
        Setup {
            dir: Some(dir),
            ..Setup::default()
        },
    )
    .await
}
