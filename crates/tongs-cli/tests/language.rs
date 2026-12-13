#![cfg(test)]
#![cfg(unix)]
//! The reply language (`--language NAME`, the config file's `language`) through the real binary against the fake server:
//! what the first request's system message says with it and without it, which of the flag and the key wins, what a bad
//! value does before any request, that a session opened again and a compacted one keep the sentence they were made with,
//! and what a system file of the person's own and `system` none do with it.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tongs_fake::{FakeServer, RecordedRequest, Reply};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

const OK: i32 = 0;
const USAGE: i32 = 64;
const CONFIG: i32 = 78;

/// The built-in text of a session with tools and of one with none, as the binary embeds them.
const CORE: &str = include_str!("../src/system/core.md");
const NO_TOOLS: &str = include_str!("../src/system/no_tools.md");

/// The sentence of both built-in texts that a language replaces.
const DEFAULT_SENTENCE: &str = "Answer in the user's language.";

/// The sentence for the language `written`, as the model reads it.
fn sentence(written: &str) -> String {
    format!(
        "Answer the user in {written}, whatever language the files, tool results and notes are in. Keep code, commands, file contents, identifiers and quoted output as they are."
    )
}

/// The built-in text of a session with tools, as sent: its trailing newline cut.
fn core() -> &'static str {
    CORE.trim_end_matches('\n')
}

/// A work folder with a file in it, and a state directory beside it.
struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        fs::write(tmp.path().join("work").join("a.txt"), "alpha\n")?;
        Ok(Self { tmp })
    }

    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }

    fn state(&self) -> String {
        self.tmp.path().join("state").display().to_string()
    }

    /// A config file whose default engine is the fake at `url`, with `extra` members after it (`, "language": "..."`).
    fn config(&self, url: &str, extra: &str) -> Res<PathBuf> {
        let config = self.tmp.path().join("config.json");
        fs::write(
            &config,
            format!(
                r#"{{"default": "fake", "engines": {{"fake": {{"endpoint": "{url}"}}}}{extra}}}"#
            ),
        )?;
        Ok(config)
    }

    /// `tongs ARGS` in the work folder.
    async fn tongs(&self, words: &[&str]) -> Res<Ran> {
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

    /// `tongs run FLAGS PROMPT` against the engine the config file `config` names.
    async fn run(&self, config: &Path, flags: &[&str], prompt: &str) -> Res<Ran> {
        let (state, config) = (self.state(), config.display().to_string());
        let mut words = vec!["run", "--state-dir", &state, "--config", &config];
        words.extend_from_slice(flags);
        words.push(prompt);
        self.tongs(&words).await
    }
}

/// The chat requests the fake received, in order.
fn chats(server: &FakeServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect()
}

/// The body of chat request `n`, read.
fn body(server: &FakeServer, n: usize) -> Res<Value> {
    Ok(serde_json::from_str(
        &chats(server).get(n).ok_or("no such request")?.body,
    )?)
}

/// The system message of chat request `n`, or `None` when it has none.
fn system(server: &FakeServer, n: usize) -> Res<Option<String>> {
    let body = body(server, n)?;
    let first = body["messages"].get(0).ok_or("no messages")?;
    Ok((first["role"] == "system")
        .then(|| first["content"].as_str().unwrap_or_default().to_owned()))
}

/// A fake server that answers `how_many` times with a short text.
async fn fake(how_many: usize) -> Res<FakeServer> {
    let replies: Vec<Reply> = (0..how_many)
        .map(|n| Reply::text(format!("Answer {n}.")))
        .collect();
    Ok(FakeServer::start(replies).await?)
}

/// The system message `extra` (members of the config file, and `flags`) makes the first request of a run carry.
async fn system_under(extra: &str, flags: &[&str]) -> Res<Option<String>> {
    let rig = Rig::new()?;
    let server = fake(1).await?;
    let config = rig.config(&server.url(), extra)?;
    let ran = rig.run(&config, flags, "say hi").await?;
    assert_eq!(ran.code, Some(OK), "{extra} {flags:?}: {}", ran.stderr);
    system(&server, 0)
}

#[tokio::test]
async fn with_no_language_the_system_message_is_the_built_in_text_and_a_language_changes_that_one_sentence_alone()
-> Res<()> {
    // The same prompt from the same folder: one run with no language, one with. The raw bodies differ by that one
    // sentence and by nothing else, so with none set no byte of any request moves.
    let rig = Rig::new()?;
    let plain_server = fake(1).await?;
    let plain_config = rig.config(&plain_server.url(), "")?;
    let plain = rig.run(&plain_config, &["--json"], "say hi").await?;
    assert_eq!(plain.code, Some(OK), "{}", plain.stderr);
    assert_eq!(
        system(&plain_server, 0)?.as_deref(),
        Some(core()),
        "no language: the system message is core.md, as it always was"
    );
    let plain_body = chats(&plain_server)
        .first()
        .ok_or("no request")?
        .body
        .clone();

    let rig = Rig::new()?;
    let set_server = fake(1).await?;
    let set_config = rig.config(&set_server.url(), "")?;
    let set = rig
        .run(&set_config, &["--json", "--language", "Korean"], "say hi")
        .await?;
    assert_eq!(set.code, Some(OK), "{}", set.stderr);
    let set_body = chats(&set_server).first().ok_or("no request")?.body.clone();
    assert_ne!(set_body, plain_body, "the setting reaches the request");
    // The two rigs are two folders with two temporary names, so compare the system message's own bytes: the sentence is the
    // only difference between the two system messages.
    assert_eq!(
        system(&set_server, 0)?.as_deref(),
        Some(
            core()
                .replacen(DEFAULT_SENTENCE, &sentence("Korean"), 1)
                .as_str()
        ),
        "the system message is core.md with the one sentence changed"
    );
    // And everything after the system message is the plain request's, with the folder's name aside: the tools list, the
    // reasoning field and the rest of the body are the same bytes.
    let strip = |body: &str| -> Res<String> {
        let mut parsed: Value = serde_json::from_str(body)?;
        parsed["messages"] = json!(null);
        Ok(parsed.to_string())
    };
    assert_eq!(
        strip(&set_body)?,
        strip(&plain_body)?,
        "no other field of the request moved"
    );
    Ok(())
}

#[tokio::test]
async fn the_flag_names_the_language_and_the_system_message_holds_its_sentence_and_not_the_default_one()
-> Res<()> {
    for written in ["Korean", "한국어", "Brazilian Portuguese"] {
        let said = system_under("", &["--language", written])
            .await?
            .ok_or("no system message")?;
        assert!(said.contains(&sentence(written)), "{written}: {said}");
        assert!(!said.contains(DEFAULT_SENTENCE), "{written}: {said}");
    }
    Ok(())
}

#[tokio::test]
async fn the_config_key_names_it_too_and_the_flag_beats_the_key() -> Res<()> {
    let from_key = system_under(r#", "language": "한국어""#, &[])
        .await?
        .ok_or("no system message")?;
    assert!(from_key.contains(&sentence("한국어")), "{from_key}");
    assert!(!from_key.contains(DEFAULT_SENTENCE));
    let from_flag = system_under(r#", "language": "한국어""#, &["--language", "Korean"])
        .await?
        .ok_or("no system message")?;
    assert!(from_flag.contains(&sentence("Korean")), "{from_flag}");
    assert!(
        !from_flag.contains("한국어") && !from_flag.contains(DEFAULT_SENTENCE),
        "the flag beats the key: {from_flag}"
    );
    Ok(())
}

#[tokio::test]
async fn a_bad_flag_is_refused_by_name_before_any_request() -> Res<()> {
    let long = "x".repeat(41);
    for (given, says) in [
        ("", "an empty one names none"),
        ("   ", "an empty one names none"),
        (long.as_str(), "longer"),
        ("Korean\nand English", "line break"),
        ("Korean\u{1b}[31m", "line break"),
    ] {
        let rig = Rig::new()?;
        let server = fake(1).await?;
        let config = rig.config(&server.url(), "")?;
        let ran = rig.run(&config, &["--language", given], "say hi").await?;
        assert_eq!(ran.code, Some(USAGE), "{given:?}: {}", ran.stderr);
        assert!(
            ran.stderr.contains("--language takes") && ran.stderr.contains(says),
            "{given:?}: the refusal names the flag and the fault: {}",
            ran.stderr
        );
        assert!(chats(&server).is_empty(), "{given:?}: no request was sent");
    }
    Ok(())
}

#[tokio::test]
async fn a_bad_key_is_refused_by_name_before_any_request_without_quoting_the_value() -> Res<()> {
    let long = "x".repeat(41);
    for (member, says) in [
        (r#", "language": """#.to_owned(), "is empty"),
        (r#", "language": "  ""#.to_owned(), "is empty"),
        (
            format!(r#", "language": "{long}""#),
            "is longer than 40 characters",
        ),
        (
            r#", "language": "Korean\nEnglish""#.to_owned(),
            "holds a control character",
        ),
        (
            r#", "language": "Ko\u001brean""#.to_owned(),
            "holds a control character",
        ),
    ] {
        let rig = Rig::new()?;
        let server = fake(1).await?;
        let config = rig.config(&server.url(), &member)?;
        let ran = rig.run(&config, &[], "say hi").await?;
        assert_eq!(ran.code, Some(CONFIG), "{member}: {}", ran.stderr);
        assert!(
            ran.stderr.contains("`language`") && ran.stderr.contains(says),
            "{member}: the refusal names the key and the fault: {}",
            ran.stderr
        );
        assert!(
            !ran.stderr.contains(&long) && !ran.stderr.contains("Korean"),
            "{member}: the value is not quoted: {}",
            ran.stderr
        );
        assert!(chats(&server).is_empty(), "{member}: no request was sent");
    }
    Ok(())
}

#[tokio::test]
async fn a_session_opened_again_keeps_the_language_it_was_made_with()
-> Result<(), Box<dyn std::error::Error>> {
    let rig = Rig::new()?;
    let server = fake(2).await?;
    // The file says Spanish, the first run's flag says Korean, and the second run (the same session, `-c`) asks for
    // English by flag: the header the session was made with still says Korean.
    let config = rig.config(&server.url(), r#", "language": "Spanish""#)?;
    let first = rig.run(&config, &["--language", "Korean"], "one").await?;
    assert_eq!(first.code, Some(OK), "{}", first.stderr);
    let second = rig
        .run(&config, &["-c", "--language", "English"], "two")
        .await?;
    assert_eq!(second.code, Some(OK), "{}", second.stderr);
    assert_eq!(chats(&server).len(), 2);
    let (one, two) = (
        system(&server, 0)?.ok_or("no system message")?,
        system(&server, 1)?.ok_or("no system message")?,
    );
    assert!(one.contains(&sentence("Korean")), "{one}");
    assert_eq!(
        two, one,
        "a session that is opened again sends the header it was made with"
    );
    assert!(
        !two.contains("English") && !two.contains("Spanish"),
        "{two}"
    );
    Ok(())
}

#[tokio::test]
async fn a_file_of_the_persons_own_is_not_edited_and_gets_the_sentence_as_its_last_line() -> Res<()>
{
    let rig = Rig::new()?;
    let server = fake(1).await?;
    let mine = rig.tmp.path().join("mine.md");
    fs::write(&mine, "Be a pirate.\n\n")?;
    let config = rig.config(&server.url(), "")?;
    let ran = rig
        .run(
            &config,
            &[
                "--system",
                &mine.display().to_string(),
                "--language",
                "Korean",
            ],
            "say hi",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        system(&server, 0)?,
        Some(format!("Be a pirate.\n{}", sentence("Korean"))),
        "the file's text, then the sentence on a line of its own"
    );
    Ok(())
}

#[tokio::test]
async fn with_system_none_the_language_adds_nothing_and_the_report_says_so() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(1).await?;
    let config = rig.config(&server.url(), r#", "system": "none", "language": "Korean""#)?;
    let ran = rig.run(&config, &[], "say hi").await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        system(&server, 0)?,
        None,
        "none is no text of its own: no system message, and no sentence anywhere in the request"
    );
    assert!(
        !chats(&server)[0].body.contains("Answer the user in"),
        "the sentence is nowhere in the request"
    );
    let shown = rig
        .tongs(&["config", "--config", &config.display().to_string()])
        .await?;
    assert_eq!(shown.code, Some(OK), "{}", shown.stderr);
    for line in [
        "language Korean",
        "language_source language",
        "language_ignored the system setting is none",
    ] {
        assert!(
            shown.stdout.lines().any(|found| found == line),
            "`tongs config` says `{line}`: {}",
            shown.stdout
        );
    }
    // The pair on one command line is refused by name, before any request.
    let flags = rig
        .run(
            &config,
            &["--system", "none", "--language", "Korean"],
            "say hi",
        )
        .await?;
    assert_eq!(flags.code, Some(USAGE), "{}", flags.stderr);
    assert!(
        flags
            .stderr
            .contains("--language and --system none exclude each other"),
        "{}",
        flags.stderr
    );
    assert_eq!(chats(&server).len(), 1, "and no second request was sent");
    Ok(())
}

/// The row a run says on stderr when the language it was given is not sent, for the reason `why`.
fn ignored_row(language: &str, why: &str) -> String {
    format!("language_ignored: {language} is not sent, because {why}")
}

/// How many lines of `stderr` are exactly `row`.
fn said(stderr: &str, row: &str) -> usize {
    stderr.lines().filter(|line| *line == row).count()
}

#[tokio::test]
async fn a_run_says_once_on_stderr_that_the_language_is_not_sent_and_quiet_keeps_it_to_itself()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(2).await?;
    // `system` none is the file's: on one command line the pair is refused, so this is the case that was silent.
    let config = rig.config(&server.url(), r#", "system": "none", "language": "Korean""#)?;
    let row = ignored_row(
        "Korean",
        "the system setting is none and the language is a sentence of the system text",
    );
    let ran = rig.run(&config, &[], "say hi").await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        said(&ran.stderr, &row),
        1,
        "the run says it once, as the row `tongs config` names it: {}",
        ran.stderr
    );
    let quiet = rig.run(&config, &["--quiet"], "say hi").await?;
    assert_eq!(quiet.code, Some(OK), "{}", quiet.stderr);
    assert!(
        !quiet.stderr.contains("language_ignored"),
        "--quiet says nothing of it: {}",
        quiet.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_language_given_to_a_session_opened_again_is_said_not_used_and_quiet_keeps_it_to_itself()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(5).await?;
    let config = rig.config(&server.url(), "")?;
    let first = rig.run(&config, &["--language", "Korean"], "one").await?;
    assert_eq!(first.code, Some(OK), "{}", first.stderr);
    assert!(
        !first.stderr.contains("language_ignored"),
        "a new session sends the language: {}",
        first.stderr
    );
    let row = "language_ignored: --language English is not used, because a session that is opened again keeps the language it was made with";
    for flags in [
        ["-c", "--language", "English"],
        ["--continue", "--language", "English"],
    ] {
        let again = rig.run(&config, &flags, "two").await?;
        assert_eq!(again.code, Some(OK), "{}", again.stderr);
        assert_eq!(
            said(&again.stderr, row),
            1,
            "{flags:?}: the flag was dropped and the run says so once: {}",
            again.stderr
        );
    }
    let quiet = rig
        .run(
            &config,
            &["-c", "--language", "English", "--quiet"],
            "three",
        )
        .await?;
    assert_eq!(quiet.code, Some(OK), "{}", quiet.stderr);
    assert!(
        !quiet.stderr.contains("language_ignored"),
        "--quiet says nothing of it: {}",
        quiet.stderr
    );
    // A reopened session without the flag has nothing dropped to say.
    let plain = rig.run(&config, &["-c"], "four").await?;
    assert_eq!(plain.code, Some(OK), "{}", plain.stderr);
    assert!(
        !plain.stderr.contains("language_ignored"),
        "{}",
        plain.stderr
    );
    Ok(())
}

#[tokio::test]
async fn tongs_config_prints_the_text_with_the_sentence_and_says_which_part_it_is() -> Res<()> {
    let rig = Rig::new()?;
    let config = rig.config("http://127.0.0.1:1", r#", "language": "Korean""#)?;
    let shown = rig
        .tongs(&[
            "config",
            "--config",
            &config.display().to_string(),
            "--system",
        ])
        .await?;
    assert_eq!(shown.code, Some(OK), "{}", shown.stderr);
    assert_eq!(
        shown.stdout,
        core().replacen(DEFAULT_SENTENCE, &sentence("Korean"), 1),
        "the text a new session would send, byte for byte"
    );
    assert!(
        shown.stderr.contains("reply language Korean"),
        "a part names the language: {}",
        shown.stderr
    );
    // With the language unset the text is core.md and no part names a language.
    let plain = rig.config("http://127.0.0.1:1", "")?;
    let unset = rig
        .tongs(&[
            "config",
            "--config",
            &plain.display().to_string(),
            "--system",
        ])
        .await?;
    assert_eq!(unset.stdout, core());
    assert!(!unset.stderr.contains("language"), "{}", unset.stderr);
    Ok(())
}

#[tokio::test]
async fn a_p_run_is_never_told_a_language_by_the_key_and_refuses_the_flag() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(1).await?;
    let config = rig.config(&server.url(), r#", "language": "Korean""#)?;
    let (state, file) = (rig.state(), config.display().to_string());
    let ran = rig
        .tongs(&[
            "run",
            "--state-dir",
            &state,
            "--config",
            &file,
            "-p",
            "say hi",
        ])
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        system(&server, 0)?.as_deref(),
        Some(NO_TOOLS.trim_end_matches('\n')),
        "a measurement's request is the built-in text, whatever the file's `language` says"
    );
    let flag = rig
        .tongs(&[
            "run",
            "--state-dir",
            &state,
            "--config",
            &file,
            "-p",
            "say hi",
            "--language",
            "Korean",
        ])
        .await?;
    assert_eq!(flag.code, Some(USAGE), "{}", flag.stderr);
    assert!(flag.stderr.contains("--language"), "{}", flag.stderr);
    Ok(())
}

#[tokio::test]
async fn a_compacted_session_s_next_request_still_carries_the_sentence() -> Res<()> {
    let rig = Rig::new()?;
    // Run 1 answers; run 2 answers and its turn is compacted (the third request is the summary's); run 3 is the next
    // request of the compacted session.
    let server = FakeServer::start(vec![
        Reply::text("First."),
        Reply::text("Second."),
        // 2026-12-13: a summary needs 40+ characters other than white space (design §8); this was "A summary of the talk." and "A second summary."
        // and went red with SummaryShort. Red lines: `SUMMARY` in tongs-core `tests/run_api/compaction.rs`.
        Reply::text("A summary of the talk: two turns were answered and nothing is open."),
        Reply::text("Third."),
        Reply::text("A second summary of the talk: three turns were answered and nothing is open."),
    ])
    .await?;
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({"default": "fake", "engines": {"fake": {"endpoint": server.url(), "context": 1000, "compact_at": 1}},
               "language": "Korean"})
        .to_string(),
    )?;
    for (flags, prompt) in [(vec![], "one"), (vec!["-c"], "two"), (vec!["-c"], "three")] {
        let ran = rig.run(&config, &flags, prompt).await?;
        assert_eq!(ran.code, Some(OK), "{prompt}: {}", ran.stderr);
    }
    let all = chats(&server);
    assert!(all.len() >= 4, "{} requests", all.len());
    let after = &all[3];
    assert!(
        after
            .body
            .contains("A summary of the talk: two turns were answered and nothing is open."),
        "the request after the compaction holds the summary: {}",
        after.body
    );
    assert_eq!(
        system(&server, 3)?,
        Some(core().replacen(DEFAULT_SENTENCE, &sentence("Korean"), 1)),
        "and the system text, which is outside the compacted span, still carries the language"
    );
    Ok(())
}
