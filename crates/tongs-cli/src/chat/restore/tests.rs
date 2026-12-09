//! The replay of a real journal: a session run through the harness against the fake server (a `write` the approver
//! allows, in a temporary work folder; no command is run), read back and drawn.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use tongs_core::engine::CancellationToken;
use tongs_core::entry::Ended;
use tongs_core::ids::SessionId;
use tongs_core::journal::Journal;
use tongs_core::run::{SessionSpec, UserInput};
use tongs_core::store::DirStore;
use tongs_core::workfolder::WorkFolder;
use tongs_fake::{FakeServer, Profile, Reply, ToolCallReply};
use tongs_tui::{Config, Depth, Mono, Motion, Msg, Stop, Theme, ToolOutcome, UiEvent};

use super::{call_view, partial_end, replay};
use crate::chat::controller::{Controller, FRAME_MS, Opening};
use crate::chat::tests::journals::{Dir, harness};
use crate::chat::tests::screen::Screen;

/// Runs "write a note" in a new session: the model writes `note.txt`, then answers.
async fn written(dir: &Path) -> (SessionId, Arc<DirStore>, FakeServer) {
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "write",
                r#"{"path":"note.txt","content":"hi\n"}"#,
            )),
            Reply::text("Wrote it."),
        ])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(dir, &fake, None).await;
    let session = harness
        .new_session(
            SessionSpec::new()
                .tools(["write"])
                .work(WorkFolder::new([dir.join("work")]).unwrap()),
        )
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("write a note"), CancellationToken::new())
        .await
        .unwrap();
    (session.id(), store, fake)
}

/// Draws `tree`'s replay on an 80×24 terminal and returns the text.
fn drawn(tree: &tongs_core::tree::Tree) -> String {
    drawn_in(tree, Motion::Reduced)
}

/// [`drawn`] with `motion`: the first frame after the replay.
fn drawn_in(tree: &tongs_core::tree::Tree, motion: Motion) -> String {
    let replay = replay(tree);
    let mut chat = Controller::new(Config {
        cols: 80,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::Ansi16,
        motion,
    });
    chat.open(Opening {
        session: SessionId::from_bytes([0; 16]),
        opened: UiEvent::Opened {
            model: "m".to_owned(),
            engine: "e".to_owned(),
            folder: "~/w".to_owned(),
        },
        home: None,
        replay,
        resumed: false,
    });
    let now = Mono(FRAME_MS + 1);
    chat.clock(now);
    let mut screen = Screen::new(80, 24);
    if let Some(bytes) = chat.frame(now) {
        screen.feed(&bytes);
    }
    screen.text()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_session_shows_its_prompts_its_calls_and_its_answers() {
    let dir = Dir::new("replay");
    let (id, store, _fake) = written(&dir.0).await;
    let tree = Journal::view(&*store, id).await.unwrap();
    let text = drawn(&tree);
    assert!(text.contains("write a note"), "the prompt:\n{text}");
    assert!(
        text.contains("note.txt"),
        "the call's row names its path:\n{text}"
    );
    assert!(text.contains("Wrote it."), "the answer:\n{text}");
    assert!(
        !text.contains("interrupted"),
        "nothing was cut short:\n{text}"
    );
    let replayed = replay(&tree);
    let events: Vec<&UiEvent> = replayed
        .messages
        .iter()
        .filter_map(|message| match message {
            Msg::Event(event) => Some(event),
            Msg::Key(_)
            | Msg::Paste { .. }
            | Msg::Resize { .. }
            | Msg::Tick { .. }
            | Msg::Focus { .. } => None,
        })
        .collect();
    let count = |what: fn(&UiEvent) -> bool| events.iter().filter(|event| what(event)).count();
    assert_eq!(
        (
            count(|event| matches!(event, UiEvent::UserMessage { .. })),
            count(|event| matches!(event, UiEvent::Usage { .. })),
            count(|event| matches!(event, UiEvent::TurnEnded { .. })),
        ),
        (1, 2, 1),
        "one message, its run's two requests counted, and the run closed once, as live: {events:?}"
    );
    assert!(
        matches!(events.last(), Some(UiEvent::TurnEnded { stop: Stop::Done })),
        "closed as done: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_meter_is_drawn_at_its_final_value_never_filling_from_zero() {
    let dir = Dir::new("replay-meter");
    let (id, store, _fake) = written(&dir.0).await;
    let tree = Journal::view(&*store, id).await.unwrap();
    let meter = |text: &str| {
        text.lines()
            .find(|line| line.contains(" reused"))
            .map(str::to_owned)
    };
    let still = drawn_in(&tree, Motion::Reduced);
    assert!(meter(&still).is_some(), "the replay has a meter:\n{still}");
    let moving = drawn_in(&tree, Motion::Full);
    assert_eq!(
        meter(&moving),
        meter(&still),
        "with motion, the first frame after the replay shows the meter as it ended:\n{moving}"
    );
}

/// The UI events of `tree`'s replay.
fn events_of(tree: &tongs_core::tree::Tree) -> Vec<UiEvent> {
    replay(tree)
        .messages
        .into_iter()
        .filter_map(|message| {
            if let Msg::Event(event) = message {
                Some(event)
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_journal_of_three_runs_replays_each_closed_once_as_it_ended() {
    let dir = Dir::new("runs");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "write",
                r#"{"path":"../outside.txt","content":"x"}"#,
            )),
            Reply::text("It is outside."),
            Reply::text("Second."),
            Reply::stall("Once upon"),
        ])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness
        .new_session(
            SessionSpec::new()
                .tools(["write"])
                .work(WorkFolder::new([dir.0.join("work")]).unwrap()),
        )
        .await
        .unwrap();
    for text in ["write outside", "again"] {
        session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await
            .unwrap();
    }
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let stopper = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        stop.cancel();
    });
    let ended = session.prompt(UserInput::typed("a story"), cancel).await;
    stopper.await.unwrap();
    assert!(ended.is_ok(), "a cancelled run ends: {ended:?}");
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let events = events_of(&tree);

    // Each run is closed once, before the next message: as live, never two runs open at once.
    let mut open = false;
    let mut ends = Vec::new();
    for event in &events {
        if let UiEvent::UserMessage { .. } = event {
            assert!(!open, "a message while a run is open: {events:?}");
            open = true;
        } else if let UiEvent::TurnEnded { stop } = event {
            assert!(open, "an end with no run open: {events:?}");
            open = false;
            ends.push(stop.clone());
        }
    }
    assert_eq!(
        ends,
        [Stop::Done, Stop::Done, Stop::Cancelled],
        "two answered runs, and the story stopped as it was: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            UiEvent::ToolFinished {
                outcome: ToolOutcome::Failed { .. },
                took_ms: None,
                ..
            }
        )),
        "a call that never ran has no time: {events:?}"
    );
}

#[test]
fn an_unfinished_answer_in_a_journal_names_how_it_ended() {
    assert!(
        matches!(partial_end(&Ended::Cut), Some(UiEvent::Refusal { reason, .. }) if reason == "cut: the answer stopped before its end"),
        "a cut stream is a refusal row"
    );
    assert_eq!(
        partial_end(&Ended::Cancelled),
        None,
        "a cancel closes its run with the stop mark, as it did live"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_a_dead_run_left_started_shows_as_interrupted() {
    let dir = Dir::new("dead");
    let (id, _, fake) = written(&dir.0).await;
    // The run dies after the `started` line: what follows it never reached the disk.
    let journal = dir
        .0
        .join("sessions")
        .join(id.to_string())
        .join("journal.jsonl");
    let text = fs::read_to_string(&journal).unwrap();
    let cut = text.find(r#""kind":"started""#).unwrap();
    let end = cut + text[cut..].find('\n').unwrap() + 1;
    fs::write(&journal, &text[..end]).unwrap();

    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness
        .open_session_with(&id, WorkFolder::new([dir.0.join("work")]).unwrap())
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let text = drawn(&tree);
    assert!(text.contains("write a note"), "the prompt:\n{text}");
    assert!(
        text.contains("interrupted: write note.txt was running when its run ended"),
        "the call is named interrupted:\n{text}"
    );
    assert!(
        text.replace('\n', " ").contains("its effect is unknown"),
        "with what to do:\n{text}"
    );
}

#[test]
fn a_calls_row_shows_a_shell_command_or_the_path_it_names() {
    assert_eq!(
        call_view("shell", r#"{"command":"ls -la"}"#),
        Some("ls -la".into()),
        "a command"
    );
    assert_eq!(
        call_view("write", r#"{"path":"a.txt","content":"x"}"#),
        Some("a.txt".into()),
        "a path"
    );
    assert_eq!(
        call_view("move", r#"{"from":"a","to":"b"}"#),
        Some("a".into()),
        "a move's source"
    );
    assert_eq!(call_view("odd", "not json"), None, "else nothing");
}
