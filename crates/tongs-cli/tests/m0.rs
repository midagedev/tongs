#![cfg(test)]
//! The M0 script (`tests/scripts/m0.txt`, design §15.3) through the real binary against the fake: the five outcome
//! lines under every reuse model with its matching fact, byte for byte, and the variants of the resume line.
//!
//! The expected lines are not read off a run. Each was derived on paper from the script and the fake's documented
//! prefix model (a unit is one message's canonical JSON at one token a four bytes, rounded up; the server holds the
//! last prompt and its answer as sent) with the floor of design §4.3, by `tests/scripts/m0_oracle.py`, which builds the
//! five request lists from the script's meaning and never from a body tongs sent. The prompts are 30, 57, 87, 87 and
//! 118 tokens. The fake is named in full (profile, echo, served model), not taken from a profile's defaults: the lines
//! are for a server that caches an answer sent back whole, which is the echo `--reuse` declares.

mod common;
mod m0_fixture;

use tongs_fake::{CountsMode, Grid, Reply, ReuseModel, Tokens};

use common::Res;
use m0_fixture::{Played, SCRIPT, play, play_with, replies};

/// One row: the `--reuse` fact, the fake's model, and the five lines the binary prints.
type Row = (&'static str, ReuseModel, [&'static str; 5]);

fn tokens(count: usize) -> Tokens {
    Tokens::new(count)
}

const CANCELLED: &str = "3 - - - - not_reported cancelled";

fn rows() -> Vec<Row> {
    vec![
        (
            "live-append:4",
            ReuseModel::LiveAppend { slack: tokens(4) },
            [
                "1 30 0 30 - no_floor stop",
                "2 57 45 12 30 met stop",
                CANCELLED,
                "4 87 83 4 83 met stop",
                "5 118 108 10 87 met stop",
            ],
        ),
        (
            "live-append:1",
            ReuseModel::LiveAppend { slack: tokens(1) },
            [
                "1 30 0 30 - no_floor stop",
                "2 57 45 12 30 met stop",
                CANCELLED,
                "4 87 86 1 86 met stop",
                "5 118 108 10 87 met stop",
            ],
        ),
        (
            "message-starts",
            ReuseModel::Checkpoints {
                grid: Grid::MessageStarts,
            },
            [
                "1 30 0 30 - no_floor stop",
                "2 57 45 12 30 met stop",
                CANCELLED,
                "4 87 86 1 86 met stop",
                "5 118 108 10 87 met stop",
            ],
        ),
        (
            "doubling:8",
            ReuseModel::Checkpoints {
                grid: Grid::Doubling { first: tokens(8) },
            },
            [
                "1 30 0 30 - no_floor stop",
                "2 57 32 25 16 met stop",
                CANCELLED,
                "4 87 64 23 64 met stop",
                "5 118 64 54 64 met stop",
            ],
        ),
        (
            "whole",
            ReuseModel::Whole,
            [
                "1 30 0 30 - no_floor stop",
                "2 57 45 12 30 met stop",
                CANCELLED,
                "4 87 0 87 0 met stop",
                "5 118 108 10 87 met stop",
            ],
        ),
        (
            "granular:16:8",
            ReuseModel::Granular {
                min: tokens(16),
                step: tokens(8),
            },
            [
                "1 30 0 30 - no_floor stop",
                "2 57 40 17 24 met stop",
                CANCELLED,
                "4 87 80 7 80 met stop",
                "5 118 104 14 80 met stop",
            ],
        ),
    ]
}

/// The verdict column of an outcome line.
fn verdict(line: &str) -> &str {
    line.split(' ').nth(5).unwrap_or_default()
}

fn assert_clean(played: &Played, what: &str) {
    assert_eq!(
        played.ran.code,
        Some(0),
        "{what}: exit code; stderr: {}",
        played.ran.stderr
    );
    assert_eq!(played.ran.stderr, "", "{what}: nothing on stderr");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_five_lines_are_no_floor_met_not_reported_met_met_under_every_reuse_model() -> Res<()> {
    for (fact, model, expected) in rows() {
        let played = play(model, &["--reuse", fact, "--exclusive"]).await?;
        assert_clean(&played, fact);
        assert_eq!(
            played.ran.lines(),
            expected,
            "{fact}: the outcome lines, byte for byte"
        );
        let verdicts: Vec<&str> = played.ran.lines().into_iter().map(verdict).collect();
        assert_eq!(
            verdicts,
            ["no_floor", "met", "not_reported", "met", "met"],
            "{fact}"
        );
        assert_eq!(played.chats.len(), 5, "{fact}: one request a run");
        assert_eq!(
            played.chats[3].body, played.chats[2].body,
            "{fact}: the resume sent the cancelled request again, byte for byte"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_lines_do_not_depend_on_which_counts_the_server_reports() -> Res<()> {
    let (fact, model, expected) = rows().remove(1);
    for counts in [
        CountsMode::Usage,
        CountsMode::UsageAndTimings,
        CountsMode::TimingsOnly,
    ] {
        let played = play_with(
            model,
            counts,
            replies(),
            SCRIPT,
            &["--reuse", fact, "--exclusive"],
        )
        .await?;
        assert_clean(&played, &format!("{counts:?}"));
        assert_eq!(played.ran.lines(), expected, "{counts:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_reports_nothing_is_not_reported_on_every_line() -> Res<()> {
    let (fact, model, _) = rows().remove(1);
    let played = play_with(
        model,
        CountsMode::Unreported,
        replies(),
        SCRIPT,
        &["--reuse", fact],
    )
    .await?;
    assert_clean(&played, "unreported");
    let lines = played.ran.lines();
    assert_eq!(lines.len(), 5, "{lines:?}");
    for (at, line) in lines.iter().enumerate() {
        let end = if at == 2 { "cancelled" } else { "stop" };
        assert_eq!(
            *line,
            format!("{} - - - - not_reported {end}", at + 1),
            "line {}",
            at + 1
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_resume_below_its_floor_is_missed_when_tongs_is_alone_and_unknown_when_not() -> Res<()>
{
    // The fact says a slot keeps its sequence; the server reuses all or nothing, so the resume re-reads everything.
    for (args, name) in [
        (&["--reuse", "live-append:1", "--exclusive"][..], "missed"),
        (&["--reuse", "live-append:1"][..], "unknown"),
    ] {
        let played = play(ReuseModel::Whole, args).await?;
        assert_clean(&played, name);
        assert_eq!(
            played.ran.lines(),
            [
                "1 30 0 30 - no_floor stop",
                "2 57 45 12 30 met stop",
                CANCELLED,
                &format!("4 87 0 87 86 {name} stop"),
                "5 118 108 10 87 met stop"
            ],
            "{args:?}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_fact_every_line_with_counts_is_no_floor() -> Res<()> {
    let played = play(ReuseModel::LiveAppend { slack: tokens(1) }, &[]).await?;
    assert_clean(&played, "no fact");
    assert_eq!(
        played.ran.lines(),
        [
            "1 30 0 30 - no_floor stop",
            "2 57 45 12 - no_floor stop",
            CANCELLED,
            "4 87 86 1 - no_floor stop",
            "5 118 108 10 - no_floor stop"
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_that_the_answer_never_reaches_is_a_named_script_failure() -> Res<()> {
    // `cancel 99` on a two-delta answer: the run ends first, and the command says so instead of printing a plain line.
    let tmp = common::Tmp::new()?;
    let script = tmp.path().join("s.txt");
    std::fs::write(&script, "cancel 99\nuser Say hi.\n")?;
    let server = tongs_fake::FakeServer::start([Reply::text("Hi.")]).await?;
    let url = server.url();
    let state = tmp.path().join("state");
    let ran = common::tongs(
        common::DEADLINE,
        &[
            "run".as_ref(),
            "--endpoint".as_ref(),
            url.as_ref(),
            "--script".as_ref(),
            script.as_os_str(),
            "--state-dir".as_ref(),
            state.as_os_str(),
        ],
        &[],
    )
    .await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(65), "{}", ran.stderr);
    assert!(
        ran.stderr.starts_with("tongs: cancel_not_reached: "),
        "{}",
        ran.stderr
    );
    assert_eq!(
        ran.stdout.lines().count(),
        1,
        "the turn that did run printed its line first: {}",
        ran.stdout
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn show_puts_each_answer_before_its_line_and_events_are_json_lines_on_stderr() -> Res<()> {
    let played = play(
        ReuseModel::LiveAppend { slack: tokens(1) },
        &["--show", "--events"],
    )
    .await?;
    assert_eq!(played.ran.code, Some(0), "{}", played.ran.stderr);
    let lines = played.ran.lines();
    assert_eq!(lines.len(), 10, "five answers, five lines: {lines:?}");
    assert_eq!(lines[0], "Red is a primary colour.");
    assert_eq!(lines[1], "1 30 0 30 - no_floor stop");
    assert_eq!(lines[2], "Blue is a second one.");
    assert_eq!(lines[3], "2 57 45 12 - no_floor stop");
    assert!(
        lines[4].starts_with("The sea is") && lines[4].len() < 70,
        "the cancelled answer, as far as it came: {}",
        lines[4]
    );
    assert_eq!(lines[5], CANCELLED);
    assert_eq!(
        lines[6],
        "The sea is wide, blue and deep, and it never rests."
    );
    assert_eq!(lines[7], "4 87 86 1 - no_floor stop");
    assert_eq!(lines[8], "You are welcome.");
    assert_eq!(lines[9], "5 118 108 10 - no_floor stop");

    // The log: one JSON object a line, the session first, kinds from the documented list.
    let known = [
        "session",
        "run_started",
        "turn_started",
        "waiting",
        "first_token",
        "text_delta",
        "thought_delta",
        "call_start",
        "call_args",
        "turn_ended",
        "slip",
        "call_planned",
        "approval_requested",
        "approval_decided",
        "call_started",
        "call_finished",
        "repeat_blocked",
        "run_ended",
        "run_failed",
        "journal_repaired",
        "branched",
        "head_switched",
        "lagged",
    ];
    let events: Vec<serde_json::Value> = played
        .ran
        .stderr
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let kinds: Vec<&str> = events
        .iter()
        .map(|event| event["event"].as_str().unwrap_or("?"))
        .collect();
    assert_eq!(kinds.first(), Some(&"session"), "the session line first");
    assert_eq!(kinds.iter().filter(|kind| **kind == "session").count(), 1);
    for kind in &kinds {
        assert!(known.contains(kind), "{kind} is not a documented event");
    }
    let count = |name: &str| kinds.iter().filter(|kind| **kind == name).count();
    assert_eq!(
        (
            count("run_started"),
            count("turn_ended"),
            count("run_ended")
        ),
        (5, 5, 5)
    );
    assert_eq!(
        count("lagged") + count("run_failed"),
        0,
        "a clean script loses and fails nothing"
    );
    let ends: Vec<&str> = events
        .iter()
        .filter(|event| event["event"] == "turn_ended")
        .map(|event| event["end"].as_str().unwrap_or("?"))
        .collect();
    assert_eq!(
        ends,
        ["stop", "stop", "cancelled", "stop", "stop"],
        "the log's end is the line's end"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_lists_each_session_with_its_turns_its_head_and_its_title() -> Res<()> {
    let tmp = common::Tmp::new()?;
    let state = tmp.path().join("state");
    let list: [&std::ffi::OsStr; 4] = [
        "sessions".as_ref(),
        "list".as_ref(),
        "--state-dir".as_ref(),
        state.as_os_str(),
    ];
    let empty = common::tongs(common::DEADLINE, &list, &[]).await?;
    assert_eq!(empty.code, Some(0), "{}", empty.stderr);
    assert!(empty.stdout.is_empty(), "no session yet: {}", empty.stdout);
    let script = tmp.path().join("s.txt");
    std::fs::write(&script, "user Say hi.\nuser And again.\n")?;
    let server =
        tongs_fake::FakeServer::start([Reply::text("Hi."), Reply::text("Hi again.")]).await?;
    let url = server.url();
    let ran = common::tongs(
        common::DEADLINE,
        &[
            "run".as_ref(),
            "--endpoint".as_ref(),
            url.as_ref(),
            "--script".as_ref(),
            script.as_os_str(),
            "--state-dir".as_ref(),
            state.as_os_str(),
        ],
        &[],
    )
    .await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let listed = common::tongs(common::DEADLINE, &list, &[]).await?;
    assert_eq!(listed.code, Some(0), "{}", listed.stderr);
    let lines: Vec<&str> = listed.stdout.lines().collect();
    assert_eq!(lines.len(), 1, "one session: {}", listed.stdout);
    let line = lines.first().copied().unwrap_or_default();
    // Its turns, its head, its last verdict, the folder the run was made in, and its title. The run and this list were
    // each started in a folder of their own, so the folder is named and is not marked as this one.
    let (_, tail) = line
        .split_once("  2 turns  1 head (main)  no_floor  ")
        .ok_or("the line's turns, head and verdict")?;
    let folder = tail
        .strip_suffix("  Say hi.")
        .ok_or("the line ends with its title")?;
    assert!(
        folder.starts_with('/') && !folder.contains("(here)"),
        "the folder the run was made in, as an absolute path and not marked: {line}"
    );
    // `list` may be left out.
    let bare = common::tongs(common::DEADLINE, &[list[0], list[2], list[3]], &[]).await?;
    assert_eq!(bare.stdout, listed.stdout, "{}", bare.stderr);
    // A journal that does not read is listed by its id with why; the others still are.
    let broken = "0123456789abcdef0123456789abcdef";
    let dir = state.join("sessions").join(broken);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("journal.jsonl"), "not a journal\n")?;
    let listed = common::tongs(common::DEADLINE, &list, &[]).await?;
    assert_eq!(listed.code, Some(0), "{}", listed.stderr);
    assert!(
        listed
            .stdout
            .lines()
            .any(|line| line.starts_with(&format!("{broken}  unreadable: "))),
        "the broken journal is named: {}",
        listed.stdout
    );
    assert_eq!(listed.stdout.lines().count(), 2, "{}", listed.stdout);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reuse_fact_recorded_in_the_state_directory_backs_the_floor_without_the_flag() -> Res<()>
{
    use tongs_core::engine::Engine as _;
    use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
    use tongs_core::facts::EngineFacts;
    use tongs_core::store::{DirStore, FactStore as _, Holder};

    let server = tongs_fake::FakeServer::builder(tongs_fake::Profile::Bloomery)
        .reuse(ReuseModel::LiveAppend { slack: tokens(1) })
        .counts(CountsMode::UsageAndTimings)
        .echo(tongs_fake::Echo::default())
        .models([m0_fixture::MODEL])
        .replies([Reply::text("Hi."), Reply::text("Hi again.")])
        .start()
        .await?;
    let url = server.url();
    let tmp = common::Tmp::new()?;
    let state = tmp.path().join("state");
    // The facts a probe would record, under the id the binary's engine will have.
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&url)?)).await?;
    let facts = EngineFacts::from_flags(Some("live-append:1"), None)?;
    DirStore::new(state.join("sessions"), Holder::fixed(1))
        .write_facts(engine.id(), &facts)
        .await?;
    let script = tmp.path().join("s.txt");
    std::fs::write(&script, "user Say hi.\nuser And again.\n")?;
    let ran = common::tongs(
        common::DEADLINE,
        &[
            "run".as_ref(),
            "--endpoint".as_ref(),
            url.as_ref(),
            "--script".as_ref(),
            script.as_os_str(),
            "--state-dir".as_ref(),
            state.as_os_str(),
        ],
        &[],
    )
    .await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let lines = ran.lines();
    let second: Vec<&str> = lines
        .get(1)
        .copied()
        .unwrap_or_default()
        .split(' ')
        .collect();
    assert!(
        matches!(second.as_slice(), [_, _, _, _, floor, "met", _] if *floor != "-"),
        "the second turn has the recorded fact's floor and meets it, with no --reuse: {lines:?}"
    );
    Ok(())
}
