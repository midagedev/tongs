use std::path::Path;
use std::sync::Arc;

use tongs_core::compaction::Kept;
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CallId, CancellationToken, Engine as _};
use tongs_core::entry::{Ended, Entry, EntryBody, HeadName, NoteEntry, NoteKind, Why};
use tongs_core::events::{Event, EventStream};
use tongs_core::facts::EngineFacts;
#[cfg(unix)]
use tongs_core::hooks::{CommandHooks, DEFAULT_TIMEOUT, HookEvent, HookSpec};
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::journal::Journal;
use tongs_core::run::{Harness, HarnessConfig, SessionSpec, UserInput};
use tongs_core::store::{DirStore, Holder, Store as _};
#[cfg(unix)]
use tongs_core::tools::ShellEnv;
use tongs_core::tools::{
    CheckTable, FROZEN_ERROR_NAME, LocalExecutor, Said, SchemaSubset, ToolCx, Toolbox, said_of,
};
use tongs_core::workfolder::WorkFolder;
use tongs_fake::{FakeServer, Profile, Reply, ToolCallReply};
use tongs_tui::{
    Config, Depth, Keys, Mono, Motion, MoveKind, Msg, Reason, Stop, Theme, Tokens, ToolOutcome,
    UiEvent, UiImage,
};

use super::{call_view, firsts, partial_end, reason_of, replay, replay_entries, shell_ran_event};
use crate::chat::Began;
use crate::chat::controller::{Controller, FRAME_MS, Header, Opening, Wake};
use crate::chat::map::{Now, Running};
use crate::chat::tests::journals::{Dir, harness, harness_seeing, stored};
use crate::chat::tests::screen::Screen;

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

fn drawn(tree: &tongs_core::tree::Tree) -> String {
    drawn_in(tree, Motion::Reduced)
}

fn drawn_in(tree: &tongs_core::tree::Tree, motion: Motion) -> String {
    let replay = replay(tree);
    let mut chat = Controller::new(Config {
        cols: 80,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::Ansi16,
        motion,
        keys: Keys::Disambiguated,
    });
    chat.open(Opening {
        session: SessionId::from_bytes([0; 16]),
        header: Header {
            model: "m".to_owned(),
            engine: "e".to_owned(),
            folder: "~/w".to_owned(),
        },
        began: Began::New,
        home: None,
        start_mode: None,
        replay,
        info: Vec::new(),
        notes: Vec::new(),
    });
    let now = Mono(FRAME_MS + 1);
    chat.wake(
        Wake::Timer,
        Now {
            mono: now,
            unix: 1_000_000,
        },
    );
    let mut screen = Screen::new(80, 24);
    if let Some(bytes) = chat.frame(now) {
        screen.feed(&bytes);
    }
    screen.text()
}

async fn todo_harness(dir: &Path, fake: &FakeServer) -> (Harness, Arc<DirStore>) {
    use tongs_core::engine::Engine as _;
    use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
    use tongs_core::facts::EngineFacts;
    use tongs_core::ids::RandomIds;
    use tongs_core::run::{HarnessConfig, Toolset};
    use tongs_core::tools::{AllowAll, LocalExecutor, SchemaSubset, TodoTool, Toolbox};
    let store = Arc::new(DirStore::new(dir.join("sessions"), Holder::fixed(1)));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&fake.url()).unwrap()))
        .await
        .unwrap();
    let id = engine.id().clone();
    let mut registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).unwrap();
    registry
        .register(Arc::new(TodoTool::new().unwrap()))
        .unwrap();
    let tools = Toolset::new(
        registry,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    );
    let harness = Harness::new(
        HarnessConfig::new(Arc::clone(&store) as _, Arc::new(RandomIds::new().unwrap()))
            .engine(Arc::new(engine))
            .facts(id, EngineFacts::from_flags(None, None).unwrap())
            .tools(tools),
    )
    .unwrap();
    (harness, store)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_session_shows_the_todo_rows_it_committed_and_draws_no_live_checklist() {
    use tongs_core::todo::{Number, TodoEdit};
    let dir = Dir::new("reopen-todo");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "todo",
                r#"{"items":[{"text":"read the parser","state":"done"},{"text":"fix the bound","state":"doing"},{"text":"run the tests","state":"pending"}]}"#,
            )),
            Reply::text("On it."),
        ])
        .start()
        .await
        .unwrap();
    let (harness, store) = todo_harness(&dir.0, &fake).await;
    let session = harness
        .new_session(
            SessionSpec::new()
                .tools(["todo"])
                .work(WorkFolder::new([dir.0.join("work")]).unwrap()),
        )
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("fix it"), CancellationToken::new())
        .await
        .unwrap();
    session
        .edit_todo(TodoEdit::Done(Number::new(2).unwrap()))
        .await
        .unwrap();
    let id = session.id();
    drop(session);
    let tree = Journal::view(store.as_ref(), id).await.unwrap();
    let events = events_of(&tree);
    let written = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                UiEvent::Todo {
                    change: tongs_tui::TodoChange::Written { .. }
                }
            )
        })
        .count();
    let edited = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                UiEvent::Todo {
                    change: tongs_tui::TodoChange::Edited { .. }
                }
            )
        })
        .count();
    assert_eq!(
        (written, edited),
        (1, 1),
        "the call that set the list is one row, the person's edit is one: {events:?}"
    );
    let mut chat = Controller::new(Config {
        cols: 80,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::Ansi16,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    });
    chat.todo(&["todo".to_owned()]);
    chat.open(Opening {
        session: SessionId::from_bytes([0; 16]),
        header: Header {
            model: "m".to_owned(),
            engine: "e".to_owned(),
            folder: "~/w".to_owned(),
        },
        began: Began::New,
        home: None,
        start_mode: None,
        replay: replay(&tree),
        info: Vec::new(),
        notes: Vec::new(),
    });
    let now = Mono(FRAME_MS + 1);
    chat.wake(
        Wake::Timer,
        Now {
            mono: now,
            unix: 1_000_000,
        },
    );
    let mut screen = Screen::new(80, 24);
    if let Some(bytes) = chat.frame(now) {
        screen.feed(&bytes);
    }
    let text = screen.text();
    assert!(
        text.contains("✓ todo  1/3 done · doing: fix the bound"),
        "the call's row as it was committed: {text}"
    );
    assert!(
        text.contains("todo: done \"fix the bound\""),
        "the edit's row as it was committed: {text}"
    );
    for live in ["  ✓ 1 done", "  ● fix the bound", "  · run the tests"] {
        assert!(
            !text.contains(live),
            "no live checklist in a reopened session ({live:?}): {text}"
        );
    }
    assert!(
        !text.contains("todo from before"),
        "and no carried row until a run starts: {text}"
    );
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
            count(|event| matches!(event, UiEvent::TurnRestored)),
            count(|event| matches!(event, UiEvent::TurnStarted)),
            count(|event| matches!(event, UiEvent::Usage { .. })),
            count(|event| matches!(event, UiEvent::TurnEnded { .. })),
        ),
        (1, 1, 0, 2, 1),
        "one message, its run opened once as a restored turn (none started), its two requests counted, and the run \
         closed once, as live: {events:?}"
    );
    assert!(
        matches!(events.last(), Some(UiEvent::TurnEnded { stop: Stop::Done })),
        "closed as done: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_share_of_reuse_is_drawn_the_same_with_motion_and_without() {
    let dir = Dir::new("replay-meter");
    let (id, store, _fake) = written(&dir.0).await;
    let tree = Journal::view(&*store, id).await.unwrap();
    let meter = |text: &str| {
        text.lines()
            .find(|line| line.contains("% cached"))
            .map(str::to_owned)
    };
    let still = drawn_in(&tree, Motion::Reduced);
    assert!(
        meter(&still).is_some(),
        "the status row has the share:\n{still}"
    );
    let moving = drawn_in(&tree, Motion::Full);
    assert_eq!(
        meter(&moving),
        meter(&still),
        "with motion, the first frame after the replay shows it as it ended:\n{moving}"
    );
}

fn cancel_once_streamed(
    mut events: EventStream,
    text: &'static str,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut streamed = String::new();
        while let Some(event) = events.next().await {
            if let Event::RunStarted { .. } = event {
                streamed.clear();
            } else if let Event::TextDelta { text: piece } = event {
                streamed.push_str(&piece);
                if streamed == text {
                    cancel.cancel();
                    return;
                }
            }
        }
    })
}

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
    let stopper = cancel_once_streamed(session.events(), "Once upon", cancel.clone());
    let ended = session.prompt(UserInput::typed("a story"), cancel).await;
    stopper.await.unwrap();
    assert!(ended.is_ok(), "a cancelled run ends: {ended:?}");
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let events = events_of(&tree);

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

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_answer_the_next_message_carried_replays_once_where_it_was_drawn_live() {
    let dir = Dir::new("carried");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::stall("Once upon"), Reply::text("Fine.")])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    let cancel = CancellationToken::new();
    let stopper = cancel_once_streamed(session.events(), "Once upon", cancel.clone());
    session
        .prompt(UserInput::typed("a story"), cancel)
        .await
        .unwrap();
    stopper.await.unwrap();
    session
        .prompt(UserInput::typed("go on"), CancellationToken::new())
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let kinds: Vec<&str> = tree
        .resident_entries()
        .map(|entry| entry.kind().as_str())
        .collect();
    assert_eq!(
        kinds,
        ["header", "user", "partial", "cut", "user", "assistant"],
        "the second message carried the stopped answer"
    );

    let drawn: Vec<String> = events_of(&tree)
        .iter()
        .filter_map(|event| {
            if let UiEvent::UserMessage { text } = event {
                Some(format!("user: {text}"))
            } else if let UiEvent::TextDelta { text } = event {
                Some(format!("text: {text}"))
            } else if let UiEvent::TurnEnded { stop } = event {
                Some(format!("end: {stop:?}"))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        drawn,
        [
            "user: a story",
            "text: Once upon",
            "end: Cancelled",
            "user: go on",
            "text: Fine.",
            "end: Done"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_in_a_journal_replays_as_the_shell_rows_it_was_drawn_as_live() {
    let dir = Dir::new("bang");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text("Seen.")])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness
        .new_session(
            SessionSpec::new()
                .tools(["shell"])
                .work(WorkFolder::new([dir.0.join("work")]).unwrap()),
        )
        .await
        .unwrap();
    let entry = session
        .run_command("printf 'a\\nb\\n'; exit 2", CancellationToken::new())
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("what was that?"), CancellationToken::new())
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let events = events_of(&tree);
    let live = shell_ran_event(&entry);
    assert!(
        events.contains(&live),
        "the replay carries the event the live command was drawn from: {live:?} in {events:?}"
    );
    let ran = events
        .iter()
        .position(|event| matches!(event, UiEvent::ShellRan { .. }))
        .unwrap();
    let asked = events
        .iter()
        .position(|event| matches!(event, UiEvent::UserMessage { .. }))
        .unwrap();
    assert!(ran < asked, "in journal order: {events:?}");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, UiEvent::ToolStarted { .. })),
        "a command is no model tool row: {events:?}"
    );
    let text = drawn(&tree);
    for wanted in ["! printf", "a", "b", "✗ exit 2", "› what was that?"] {
        assert!(text.contains(wanted), "{wanted:?} is drawn:\n{text}");
    }
}

// RE-PIN(2027-01-02): the place note replayed as the row `told the model the folder, system and date` under every first
// message, which asks the person for nothing. Its words are in the inspector now; the unattended note keeps its row.
#[tokio::test(flavor = "multi_thread")]
async fn a_note_in_a_journal_replays_as_the_dim_row_where_the_journal_holds_it() {
    let dir = Dir::new("note");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text("Seen.")])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    let place = NoteEntry::of(
        NoteKind::Place,
        "Context from tongs, not from the user: the work folder is /w.",
    );
    let unattended = NoteEntry::of(
        NoteKind::Unattended,
        "Context from tongs, not from the user: this run is unattended.",
    );
    session
        .prompt(
            UserInput::typed("hello").noted([place, unattended]),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let events = events_of(&tree);
    let noted = |text: &str| {
        events
            .iter()
            .position(|event| {
                *event
                    == UiEvent::Noted {
                        text: text.to_owned(),
                    }
            })
            .unwrap_or_else(|| panic!("`{text}` is replayed without its lead: {events:?}"))
    };
    let place = events
        .iter()
        .position(|event| {
            *event
                == UiEvent::Told {
                    title: "told the model the folder, system and date".to_owned(),
                    text: "the work folder is /w.".to_owned(),
                }
        })
        .unwrap();
    let unattended = noted("this run is unattended.");
    let asked = events
        .iter()
        .position(|event| matches!(event, UiEvent::UserMessage { .. }))
        .unwrap();
    assert!(
        place < unattended && unattended < asked,
        "in journal order, before the message: {events:?}"
    );
    let text = drawn(&tree);
    assert!(
        !text.contains("told the model")
            && text.contains("· note: this run is unattended.")
            && text.contains("› hello"),
        "drawn as rows and the message:\n{text}"
    );
}

fn failed_rows(events: &[UiEvent]) -> Vec<(Option<&str>, bool)> {
    events
        .iter()
        .filter_map(|event| {
            let UiEvent::ToolFinished {
                outcome, reason, ..
            } = event
            else {
                return None;
            };
            if let ToolOutcome::Failed { name } = outcome {
                Some((
                    Some(name.as_str()),
                    matches!(reason, Reason::Said { line } if line.ends_with(&format!(" ({name})"))),
                ))
            } else {
                Some((None, !matches!(reason, Reason::Unsaid)))
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_failed_call_says_under_its_row_what_it_failed_by() {
    let dir = Dir::new("reopen-reason");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "write",
                r#"{"path":"../outside.txt","content":"x"}"#,
            )),
            Reply::text("It is outside."),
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
    session
        .prompt(UserInput::typed("write outside"), CancellationToken::new())
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let events = events_of(&tree);
    let rows = failed_rows(&events);
    assert_eq!(rows.len(), 1, "one call, one row: {events:?}");
    let (Some(name), true) = rows[0] else {
        panic!(
            "2026-12-13: a reopened failed call's row says `<what> (<name>)` under it, as the live row does; before it said nothing: {rows:?}"
        )
    };
    assert!(
        !name.is_empty(),
        "the name is the one the journal keeps: {rows:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_outside_and_read_only_folder_refusal_emits_add_dir_notes() {
    let dir = Dir::new("reopen-folder-refusal");
    let ro = dir.0.join("ro");
    std::fs::create_dir_all(&ro).unwrap();
    let ro_target = ro.join("doc.txt");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "write",
                r#"{"path":"../outside.txt","content":"x"}"#,
            )),
            Reply::tool_call(ToolCallReply::new(
                "c2",
                "write",
                format!(
                    r#"{{"path":{:?},"content":"y"}}"#,
                    ro_target.to_string_lossy()
                ),
            )),
            Reply::text("Both refused."),
        ])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let folder = WorkFolder::granting([
        (
            dir.0.join("work"),
            tongs_core::workfolder::Access::ReadWrite,
        ),
        (ro, tongs_core::workfolder::Access::ReadOnly),
    ])
    .unwrap();
    let session = harness
        .new_session(SessionSpec::new().tools(["write"]).work(folder))
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("write both"), CancellationToken::new())
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let events = events_of(&tree);
    let notes: Vec<(&str, &str, &str)> = events
        .iter()
        .filter_map(|event| {
            if let UiEvent::Note {
                id: Some(id),
                reason,
                next_step,
            } = event
            {
                Some((id.as_str(), reason.as_str(), next_step.as_str()))
            } else {
                None
            }
        })
        .collect();
    assert!(
        notes.iter().any(|(id, _, next)| {
            *id == "outside_work_folder" && next.contains("--add-dir") && next.contains("add_dirs")
        }),
        "replayed outside_work_folder refusal must emit a Note naming --add-dir and add_dirs: {notes:?}"
    );
    assert!(
        notes.iter().any(|(id, _, next)| {
            *id == "read_only_folder"
                && next.contains(":ro")
                && next.contains("--add-dir")
                && next.contains("add_dirs")
        }),
        "replayed read_only_folder refusal must emit a Note naming :ro, --add-dir and add_dirs: {notes:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_failed_shell_call_says_its_last_line_of_output_under_its_row() {
    let dir = Dir::new("reopen-shell-reason");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "shell",
                r#"{"command":"printf 'a\\nb\\n'; exit 2"}"#,
            )),
            Reply::text("It failed."),
        ])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness
        .new_session(
            SessionSpec::new()
                .tools(["shell"])
                .work(WorkFolder::new([dir.0.join("work")]).unwrap()),
        )
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("run it"), CancellationToken::new())
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let events = events_of(&tree);
    assert!(
        events.iter().any(|event| matches!(
            event,
            UiEvent::ToolFinished {
                outcome: ToolOutcome::Done { exit: Some(2) },
                reason: Reason::Said { line },
                ..
            } if line == "a\nb"
        )),
        "2026-12-13: a reopened failed `shell` call's row says the last lines it wrote under it, as the live row did; \
         before it said nothing: {events:?}"
    );
    assert_eq!(
        failed_rows(&events),
        [(None, true)],
        "and no other row: {events:?}"
    );
}

#[test]
fn the_last_lines_of_a_commands_output_skips_the_status_and_the_lines_the_tool_added() {
    let last_lines = |text: &str| match said_of(text, Some(1)) {
        Said::Line(lines) => Some(lines.to_string()),
        Said::Nothing | Said::Sandbox(_) | Said::Job(_) => None,
    };
    assert_eq!(
        last_lines("exit_code: 2\na\nb\n").as_deref(),
        Some("a\nb"),
        "the command's own last lines"
    );
    assert_eq!(
        last_lines("exit_code: 1\nnpm err! code ELIFECYCLE\nnote: a background process was still running when the command ended and was stopped. Run the job in the foreground\n").as_deref(),
        Some("npm err! code ELIFECYCLE"),
        "the line the tool added after the output is not the command's"
    );
    assert_eq!(
        last_lines("exit_code: 137\nKilled\nnote: the kernel killed a process for memory while this command ran: one of this command's, or another in the same cgroup. That cgroup's memory limit is 8 GB, whatever `free` says.\nnote: a background process was still running when the command ended and was stopped. Run the job in the foreground\n").as_deref(),
        Some("Killed"),
        "nor is the line that says the kernel killed for memory, so the row reads as it did live"
    );
    assert_eq!(
        last_lines("exit_code: 1\nhead\n[... 7 of 12 output bytes not shown ...]\ntail\n[output may be incomplete: a process the command left behind still holds its output]").as_deref(),
        Some("tail"),
        "nor the cap's cut, nor the held-open line; a line of the head was never next to the tail's"
    );
    assert_eq!(
        last_lines("exit_code: 1\nhead\n[... 7 of 12 output bytes not shown; all of it is in /s/out.txt]\n  \n").as_deref(),
        Some("head"),
        "a tail with no line in it leaves the head's"
    );
    assert_eq!(
        last_lines("stopped [1] [2]\nexit_code: 1\nboom\n").as_deref(),
        Some("boom"),
        "nor what the call said of the jobs it stopped first, nor the status under it"
    );
    assert_eq!(
        last_lines("exit_code: 1\nstopped [1]\nexit_code: 1\n").as_deref(),
        Some("stopped [1]\nexit_code: 1"),
        "a command that prints the same words keeps them"
    );
    assert_eq!(
        last_lines("exit_code: 1\n(no output)\n").as_deref(),
        None,
        "a command that wrote nothing has no line to say"
    );
    assert_eq!(
        last_lines("exit_code: 1\nnote: timeout_s 600s is above the limit; 120s was used\nerror[E0382]: borrow of moved value\nnote: run with `RUST_BACKTRACE=1` for a backtrace\n").as_deref(),
        Some("error[E0382]: borrow of moved value\nnote: run with `RUST_BACKTRACE=1` for a backtrace"),
        "a command's own `note:` line (such as rustc) is kept while the tool's timeout note is skipped"
    );
    assert_eq!(
        last_lines("exit_code: 1").as_deref(),
        None,
        "a status-only line with no trailing newline has no output line"
    );
    assert_eq!(
        last_lines("exit_code: 137 (killed by signal 9)\n").as_deref(),
        None,
        "nor one that was only killed"
    );
}

#[test]
fn a_reopened_sandbox_denied_shell_call_restores_the_sandbox_reason() {
    use tongs_core::entry::ToolResult;
    use tongs_core::tools::Sandbox;

    let hint = Sandbox::WorkFolder.hint().expect("work-folder hint");
    let [short, shorter] = Sandbox::WorkFolder
        .hint_forms()
        .expect("work-folder hint forms");
    let denied = ToolResult::Output {
        text: format!("exit_code: 1\ntouch: /tmp/outside: Operation not permitted\n{hint}\n"),
        exit: Some(1),
        images: Vec::new(),
        check: None,
    };
    assert_eq!(
        reason_of(&denied, "shell"),
        Reason::Sandbox {
            short: short.to_owned(),
            shorter: shorter.to_owned(),
        },
        "a reopened failed shell call whose result carries the sandbox hint restores Reason::Sandbox, matching live"
    );
}

#[test]
fn a_reopened_plan_mode_row_and_every_other_result_say_nothing_under_the_row() {
    use tongs_core::entry::{ErrorName, ToolResult};
    use tongs_core::tools::Bar;

    let held = ToolResult::Error {
        name: ErrorName::new(Bar::PLAN_MODE).unwrap(),
        message: "the chat is in plan mode and nothing that changes anything runs; describe in words what you would do"
            .to_owned(),
    };
    assert_eq!(
        reason_of(&held, "write"),
        Reason::Unsaid,
        "the row of plan mode says all there is, as the live row does"
    );
    let failed = ToolResult::Error {
        name: ErrorName::new("no_match").unwrap(),
        message: "the text to replace is not in src/a.rs; read the file again".to_owned(),
    };
    assert_eq!(
        reason_of(&failed, "edit"),
        Reason::Said {
            line: "the text to replace is not in src/a.rs; read the file again (no_match)"
                .to_owned()
        },
        "the name is put back after the model's text: the row is `<what> (<name>)`"
    );
    let frozen = ToolResult::Error {
        name: ErrorName::new(FROZEN_ERROR_NAME).unwrap(),
        message: "the command changed tests/spec.txt; it was put back".to_owned(),
    };
    assert_eq!(
        reason_of(&frozen, "shell"),
        Reason::Said {
            line: "the command changed tests/spec.txt; it was put back".to_owned(),
        },
        "a reopened frozen post-call refusal keeps plain-English one-line words, matching live"
    );
    let failed_shell = ToolResult::Output {
        text: "exit_code: 2\na\nb\n".to_owned(),
        exit: Some(2),
        images: Vec::new(),
        check: None,
    };
    let succeeded = ToolResult::Output {
        text: "exit_code: 0\na\nb\n".to_owned(),
        exit: Some(0),
        images: Vec::new(),
        check: None,
    };
    let timed_out = ToolResult::Output {
        text: "exit_code: none (timed_out after 2 s; the command and the processes it started were ended)\na\nb\n".to_owned(),
        exit: None,
        images: Vec::new(),
        check: None,
    };
    for (result, tool) in [
        (succeeded, "shell"),
        (timed_out, "shell"),
        (failed_shell, "read"),
        (ToolResult::output("exit_code: 0\na\nb\n"), "shell"),
        (ToolResult::Rejected { why: None }, "shell"),
        (ToolResult::Cancelled, "shell"),
        (ToolResult::NotRun, "shell"),
        (ToolResult::Interrupted, "shell"),
    ] {
        assert_eq!(
            reason_of(&result, tool),
            Reason::Unsaid,
            "{tool} {result:?}: only a failed shell call says its output, as live"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_check_note_is_drawn_as_wrapped_check_rows_not_one_cut_note_row() {
    let dir = Dir::new("reopen-check");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text("Seen.")])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    let line = "before your turn ended, tongs opened the pages you changed in a headless browser: index.html opened in Chrome 160 headless: no errors, 240 frames in 4 s; about.html opened in Chrome 160 headless: no errors, 12 frames in 2 s.";
    let check = NoteEntry::of(
        NoteKind::Check,
        format!("Context from tongs, not from the user: {line}\n\nThe pages showed nothing wrong."),
    );
    session
        .prompt(
            UserInput::typed("hello").noted([check]),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let events = events_of(&tree);
    let rows: Vec<&str> = events
        .iter()
        .filter_map(|event| {
            if let UiEvent::Checked { line } = event {
                Some(line.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        rows,
        [line, "The pages showed nothing wrong."],
        "2026-12-13: a reopened check note is one check row a line, without the lead; before it was one note row cut to the width: {events:?}"
    );
    assert!(
        !events.iter().any(
            |event| matches!(event, UiEvent::Noted { text } if text.contains("headless browser"))
        ),
        "and no note row repeats it: {events:?}"
    );
    let text = drawn(&tree);
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("240 frames in 4 s"),
        "wrapped, the end of the line is on screen where a note row cut it:\n{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_command_shows_the_same_lines_live_and_reopened() {
    let said = |line: &str| Reason::Said {
        line: line.to_owned(),
    };
    let cases = [
        (
            "stop-first",
            r#"{"command":"echo boom; exit 1","stop":"1"}"#,
            Some(said("boom")),
        ),
        (
            "nothing-to-stop",
            r#"{"command":"echo boom; exit 1","stop":"7"}"#,
            Some(said("boom")),
        ),
        (
            "cut",
            r#"{"command":"echo first; seq 1 60000; echo last; exit 3"}"#,
            Some(said("59997\n59998\n59999\n60000\nlast")),
        ),
        (
            "signal",
            r#"{"command":"echo boom; kill -9 $$"}"#,
            Some(said("boom")),
        ),
        ("silent", r#"{"command":"exit 4"}"#, Some(Reason::Unsaid)),
        ("only-stop", r#"{"stop":"1"}"#, Some(Reason::Unsaid)),
        (
            "timeout",
            r#"{"command":"echo boom; sleep 9","timeout_s":1}"#,
            Some(Reason::Unsaid),
        ),
        (
            "left-running",
            r#"{"command":"sleep 9 & echo boom; exit 1"}"#,
            None,
        ),
    ];
    for (name, arguments, says) in cases {
        let dir = Dir::new(name);
        let job = r#"{"command":"sleep 30","run_in_background":true}"#;
        let fake = FakeServer::builder(Profile::Slot)
            .replies([
                Reply::tool_call(ToolCallReply::new("c1", "shell", job)),
                Reply::tool_call(ToolCallReply::new("c2", "shell", arguments)),
                Reply::text("It failed."),
            ])
            .start()
            .await
            .unwrap();
        let (harness, store, _) = harness(&dir.0, &fake, None).await;
        let work = WorkFolder::new([dir.0.join("work")]).unwrap();
        let spec = SessionSpec::new().tools(["shell"]).work(work);
        let session = harness.new_session(spec).await.unwrap();
        let mut live = session.events();
        session
            .prompt(UserInput::typed("run it"), CancellationToken::new())
            .await
            .unwrap();
        let tree = Journal::view(&*store, session.id()).await.unwrap();
        let (live, reopened) = (
            reasons_of(&drawn_live(&mut live)),
            reasons_of(&events_of(&tree)),
        );
        // WHY: under a status the job's line may be the command's own words, so a reopened row quotes it and claims no job.
        if says.is_none() {
            assert!(
                matches!(&reopened[1], Reason::Said { line } if line.starts_with("boom\n[2] still running in the background")),
                "{name}: {reopened:?}"
            );
            assert_eq!(live[0], reopened[0], "{name}");
        } else {
            assert_eq!(live, reopened, "{name}");
        }
        assert_eq!(live.len(), 2, "{name}: {live:?}");
        assert!(matches!(live[0], Reason::Job { .. }), "{name}: {live:?}");
        match says {
            Some(says) => assert_eq!(live[1], says, "{name}"),
            None => assert!(matches!(live[1], Reason::Job { .. }), "{name}: {live:?}"),
        }
    }
}

fn drawn_live(live: &mut EventStream) -> Vec<UiEvent> {
    let mut mapper = crate::chat::map::Mapper::new(None);
    let mut drawn = Vec::new();
    while let Some(event) = live.try_next() {
        let now = Now {
            mono: Mono(0),
            unix: 0,
        };
        mapper.map(&event, Running::Turns, now, &mut drawn);
    }
    drawn
}

fn empty_rows(events: &[UiEvent]) -> Vec<&UiEvent> {
    events
        .iter()
        .filter(|event| {
            if let UiEvent::Note { id, .. } = event {
                id.as_deref() == Some("empty_answer")
            } else if let UiEvent::Noted { text } = event {
                text.contains("neither text nor a tool call")
            } else {
                false
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_answer_a_run_asked_again_replays_as_the_rows_it_drew_live_once_and_in_order() {
    replays_as_drawn("empty", "a long plan").await;
    replays_as_drawn("empty-long", &"a long plan; ".repeat(1_400)).await;
}

async fn replays_as_drawn(name: &str, thought: &str) {
    let dir = Dir::new(name);
    let nothing = Reply::Answer(tongs_fake::Answer::text("").with_reasoning(thought));
    let fake = FakeServer::builder(Profile::Slot)
        .replies([nothing, Reply::text("Seen.")])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    let mut live = session.events();
    session
        .prompt(UserInput::typed("hello"), CancellationToken::new())
        .await
        .unwrap();
    let drawn_live = drawn_live(&mut live);
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let replayed = events_of(&tree);
    let (live_rows, replay_rows) = (empty_rows(&drawn_live), empty_rows(&replayed));
    assert_eq!(
        replay_rows.len(),
        1,
        "one row for the empty answer, not two: the note's words are the model's and draw nothing: {replayed:?}"
    );
    assert_eq!(
        replay_rows, live_rows,
        "a reopened session shows the rows the live one drew, in the same order"
    );
    assert!(
        matches!(replay_rows[0], UiEvent::Note { next_step, .. } if next_step == "tongs asks it once more"),
        "the row of the empty answer: {replay_rows:?}"
    );
    assert_eq!(
        live_rows.len(),
        1,
        "and live drew that one row too: {drawn_live:?}"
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
    let (id, written_store, fake) = written(&dir.0).await;
    let journal = written_store.read(&id).await.unwrap();
    let text = std::str::from_utf8(&journal).unwrap();
    let cut = text.find(r#""kind":"started""#).unwrap();
    let end = cut + text[cut..].find('\n').unwrap() + 1;
    let (_stored_dir, harness, store) =
        stored("dead-stored", &fake, None, id, &journal[..end]).await;
    let session = harness
        .open_session_with(&id, WorkFolder::new([dir.0.join("work")]).unwrap())
        .await
        .unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();
    let text = drawn(&tree);
    assert!(text.contains("write a note"), "the prompt:\n{text}");
    let flat = text.replace('\n', " ");
    assert!(
        flat.contains("write note.txt was running when its run ended")
            && flat.contains("(interrupted)"),
        "the call is named interrupted, the name last (RE-PIN 2026-12-16):\n{text}"
    );
    assert!(
        flat.contains("its effect is unknown"),
        "with what to do:\n{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_run_is_alive_is_not_listed_as_left_behind() {
    use tongs_core::store::Holding;
    use tongs_core::tree::Listed;

    use crate::sessions::{Viewpoint, line, read_held};

    let dir = Dir::new("alive");
    let (id, written_store, fake) = written(&dir.0).await;
    let journal = written_store.read(&id).await.unwrap();
    let text = std::str::from_utf8(&journal).unwrap();
    let cut = text.find(r#""kind":"started""#).unwrap();
    let end = cut + text[cut..].find('\n').unwrap() + 1;
    let (own, _harness, store) = stored("alive-stored", &fake, None, id, &journal[..end]).await;
    let root = own.0.join("sessions");
    let work = WorkFolder::new([dir.0.join("work")]).unwrap();
    let viewpoint = Viewpoint {
        work: Some(&work),
        home: None,
    };
    let text_of = |listed: &[(Listed, Holding)]| {
        let [(only, lock)] = listed else {
            panic!("one session: {listed:?}")
        };
        line(only, *lock, &viewpoint)
    };
    let alive = store.lock(&id).await.unwrap();
    let running = text_of(&read_held(&root, Holder::fixed(2)).await.unwrap());
    assert!(
        !running.contains("when its run ended") && running.ends_with("(a call is running)"),
        "a live session's running call is not one a run left behind: {running}"
    );
    drop(alive);
    let dead = text_of(&read_held(&root, Holder::fixed(2)).await.unwrap());
    assert!(
        dead.ends_with("(a call was running when its run ended)"),
        "a call left by a run that is over is said: {dead}"
    );
}

#[test]
fn a_calls_row_shows_a_shell_command_or_the_path_it_names() {
    assert_eq!(
        call_view("shell", r#"{"command":"ls -la"}"#, None),
        Some("ls -la".into()),
        "a command"
    );
    assert_eq!(
        call_view("write", r#"{"path":"a.txt","content":"x"}"#, None),
        Some("a.txt".into()),
        "a path"
    );
    assert_eq!(
        call_view("move", r#"{"from":"a","to":"b"}"#, None),
        Some("a".into()),
        "a move's source"
    );
    assert_eq!(call_view("odd", "not json", None), None, "else nothing");
}

#[test]
fn an_mcp_calls_row_in_a_reopened_session_shows_the_text_the_live_row_showed() {
    use tongs_core::events::Event;
    use tongs_core::mcp::{McpToolName, ServerName};
    use tongs_core::tools::{Allowance, Effect};

    use crate::chat::tests::fixtures::tool;

    let arguments = format!(
        "{{\n  \"query\": \"a  b\",\n  \"note\": \"\u{202e}x\",\n  \"text\": \"{}\"\n}}",
        "y".repeat(5_000)
    );
    let registered = "mcp__docs__search";
    let mut mapper = crate::chat::map::Mapper::new(None);
    let server = ServerName::new("docs").unwrap();
    let own = McpToolName::new(&server, "search").unwrap();
    let events = [
        Event::CallStart {
            index: 0,
            id: CallId::new("c1"),
            name: tool(registered),
        },
        Event::CallArgs {
            index: 0,
            piece: Arc::from(arguments.as_str()),
        },
        Event::CallPlanned {
            call: CallId::new("c1"),
            tool: tool(registered),
            effects: vec![Effect::Mcp { server, tool: own }],
        },
        Event::CallStarted {
            call: CallId::new("c1"),
            tool: tool(registered),
            allowance: Allowance::Once,
        },
    ];
    let now = Now {
        mono: Mono(10_000),
        unix: 1_000_000,
    };
    let mut live = Vec::new();
    for event in &events {
        mapper.map(event, Running::Turns, now, &mut live);
    }
    let [
        UiEvent::ToolStarted {
            command: Some(live),
            ..
        },
    ] = live.as_slice()
    else {
        panic!("the live row has a detail: {live:?}");
    };
    assert_eq!(
        call_view(registered, &arguments, None).as_deref(),
        Some(live.as_str()),
        "a reopened session's row is the live row's text, the same bound and the same count"
    );
    assert_eq!(
        call_view(registered, "", None),
        None,
        "a call with no arguments shows none, as live"
    );
}

fn live_row(
    tool_name: &str,
    arguments: &str,
    effects: Vec<tongs_core::tools::Effect>,
) -> Option<String> {
    use tongs_core::tools::Allowance;

    use crate::chat::tests::fixtures::tool;

    let mut mapper = crate::chat::map::Mapper::new(None);
    let now = Now {
        mono: Mono(10_000),
        unix: 1_000_000,
    };
    let mut live = Vec::new();
    for event in [
        Event::CallStart {
            index: 0,
            id: CallId::new("c1"),
            name: tool(tool_name),
        },
        Event::CallArgs {
            index: 0,
            piece: arguments.into(),
        },
        Event::CallPlanned {
            call: CallId::new("c1"),
            tool: tool(tool_name),
            effects,
        },
        Event::CallStarted {
            call: CallId::new("c1"),
            tool: tool(tool_name),
            allowance: Allowance::Once,
        },
    ] {
        mapper.map(&event, Running::Turns, now, &mut live);
    }
    let [UiEvent::ToolStarted { command, .. }] = live.as_slice() else {
        panic!("{tool_name}: one started row: {live:?}");
    };
    command.clone()
}

#[test]
fn a_reopened_calls_row_is_the_live_rows_text_for_every_tool_the_chat_registers() {
    use tongs_core::outbox::Outbox;
    use tongs_core::skills::{Skill, SkillCatalog, SkillName, SkillOrigin};
    use tongs_core::tools::{
        CheckTable, LocalExecutor, SchemaSubset, SkillTool, TellTool, ToolCx, Toolbox,
    };

    let dir = Dir::new("rows");
    let work = dir.0.join("work");
    std::fs::write(work.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::create_dir_all(work.join("sub")).unwrap();
    let mut registry =
        Toolbox::builtin_registry_with(SchemaSubset::BLOOMERY, &CheckTable::builtin()).unwrap();
    let outbox = Outbox::new(&dir.0.join("out.jsonl"), crate::civil::utc_stamp).unwrap();
    registry
        .register(Arc::new(TellTool::new(Arc::new(outbox)).unwrap()))
        .unwrap();
    let skills = Arc::new(SkillCatalog {
        listed: vec![Skill {
            name: SkillName::new("demo").unwrap(),
            description: "Demo skill.".to_owned(),
            dir: dir.0.join("skills/demo"),
            origin: SkillOrigin::Project,
            source: ".tongs/skills".to_owned(),
        }],
        ..SkillCatalog::default()
    });
    registry
        .register(Arc::new(SkillTool::new(skills).unwrap()))
        .unwrap();
    let cx = ToolCx::new(
        WorkFolder::new([work]).unwrap(),
        Arc::new(LocalExecutor::default()),
    );
    let calls = [
        ("read", r#"{"path":"a.txt"}"#),
        ("read", r#"{"path":"a.txt","start_line":1,"end_line":2}"#),
        ("read", r#"{"path":"a.txt","end_line":2}"#),
        ("read", r#"{"path":"a.txt","start_line":2}"#),
        ("list", r#"{"path":"sub"}"#),
        ("list", "{}"),
        ("list", r#"{"depth":2}"#),
        ("list", r#"{"path":"  "}"#),
        ("grep", r#"{"pattern":"one","path":"a.txt"}"#),
        ("grep", r#"{"pattern":"one"}"#),
        ("grep", r#"{"pattern":"one","glob":"*.txt"}"#),
        ("write", r#"{"path":"b.txt","content":"x"}"#),
        (
            "edit",
            r#"{"path":"a.txt","old_text":"one","new_text":"1"}"#,
        ),
        ("shell", r#"{"command":"cargo test"}"#),
        ("shell", r#"{"command":"ls","cwd":"sub"}"#),
        ("tell", r#"{"text":"the build is green"}"#),
        ("skill", r#"{"name":"demo"}"#),
    ];
    let mut covered = Vec::new();
    for (name, arguments) in calls {
        let (_, plan) = registry
            .plan(name, arguments, &cx)
            .unwrap_or_else(|refused| panic!("{name} {arguments}: planned: {refused}"));
        let live = live_row(name, arguments, plan.effects().to_vec());
        let reopened = call_view(name, arguments, None);
        assert_eq!(
            reopened, live,
            "{name} {arguments}: a reopened session's row is the live row's text"
        );
        if name == "read" && arguments.contains("start_line\":1,\"end_line\":2") {
            assert_eq!(
                live.as_deref(),
                Some("a.txt:1\u{2013}2"),
                "ranged read row carries path:start–end"
            );
        }
        covered.push(name);
    }
    for spec in registry.specs() {
        assert!(
            covered.contains(&spec.name().as_str()),
            "{}: the registry holds a tool no call here compares with its live row",
            spec.name()
        );
    }
}

#[test]
fn absolute_paths_inside_work_folder_shorten_identically_live_and_reopened() {
    let dir = Dir::new("rows-abs");
    let work = dir.0.join("work");
    std::fs::write(work.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::create_dir_all(work.join("sub")).unwrap();
    let registry =
        Toolbox::builtin_registry_with(SchemaSubset::BLOOMERY, &CheckTable::builtin()).unwrap();
    let cx = ToolCx::new(
        WorkFolder::new([work]).unwrap(),
        Arc::new(LocalExecutor::default()),
    );
    let work_canonical = cx.work().roots()[0].clone();
    let abs_a = format!("{work_canonical}/a.txt");
    let abs_sub = format!("{work_canonical}/sub");
    for (name, arguments, expected) in [
        (
            "read",
            serde_json::json!({"path": &abs_a}).to_string(),
            "a.txt",
        ),
        (
            "read",
            serde_json::json!({"path": &abs_a, "start_line": 1, "end_line": 2}).to_string(),
            "a.txt:1\u{2013}2",
        ),
        (
            "edit",
            serde_json::json!({"path": &abs_a, "old_text": "one", "new_text": "1"}).to_string(),
            "a.txt",
        ),
        (
            "write",
            serde_json::json!({"path": &abs_a, "content": "x"}).to_string(),
            "a.txt",
        ),
        (
            "grep",
            serde_json::json!({"pattern": "one", "path": &abs_sub}).to_string(),
            "sub",
        ),
        (
            "grep",
            serde_json::json!({"pattern": "one", "path": &work_canonical}).to_string(),
            ".",
        ),
        (
            "list",
            serde_json::json!({"path": &abs_sub}).to_string(),
            "sub",
        ),
        (
            "list",
            serde_json::json!({"path": format!("{abs_sub}/")}).to_string(),
            "sub",
        ),
        (
            "read",
            serde_json::json!({"path": "./a.txt"}).to_string(),
            "a.txt",
        ),
    ] {
        let (_, plan) = registry
            .plan(name, &arguments, &cx)
            .unwrap_or_else(|refused| panic!("{name} {arguments}: {refused}"));
        let live = live_row(name, &arguments, plan.effects().to_vec());
        let reopened = call_view(name, &arguments, Some(&work_canonical));
        assert_eq!(
            live.as_deref(),
            Some(expected),
            "live {name} row shortens absolute path"
        );
        assert_eq!(
            reopened.as_deref(),
            Some(expected),
            "reopened {name} row shortens absolute path identically"
        );
    }
}

fn named_firsts(tree: &tongs_core::tree::Tree) -> Vec<(String, MoveKind)> {
    let firsts = firsts(tree);
    tree.resident_entries()
        .filter_map(|entry| {
            let text = if let EntryBody::Assistant(assistant) = &entry.body {
                assistant.answer.text.clone()
            } else if let EntryBody::Partial(partial) = &entry.body {
                format!("partial: {}", partial.answer.text)
            } else {
                return None;
            };
            firsts.get(&entry.id).map(|what| (text, *what))
        })
        .collect()
}

fn move_reads(tree: &tongs_core::tree::Tree, path: &[Arc<Entry>]) -> Vec<UiEvent> {
    replay_entries(tree, path)
        .messages
        .into_iter()
        .filter_map(|message| {
            if let Msg::Event(event @ UiEvent::MoveRead { .. }) = message {
                Some(event)
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_request_after_each_move_replays_its_own_count_by_the_move_s_word() {
    let dir = Dir::new("moves");
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::text("First."),
            Reply::text("Second."),
            Reply::text("Edited."),
            Reply::text("Third."),
            Reply::text("Third again."),
            Reply::stall("Once upon"),
            Reply::text("Fourth."),
        ])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    let ask = |text: &'static str| session.prompt(UserInput::typed(text), CancellationToken::new());
    let name = |name: &str| HeadName::new(name).unwrap();
    ask("one").await.unwrap();
    let first = session.tree().await.unwrap().tree().active_entry();
    ask("two").await.unwrap();
    session.branch(first, name("b1")).await.unwrap();
    ask("two again").await.unwrap();
    session.switch(&HeadName::main()).await.unwrap();
    ask("three").await.unwrap();
    let third = session.tree().await.unwrap().tree().active_entry();
    let at = session
        .tree()
        .await
        .unwrap()
        .tree()
        .retry_point(third)
        .unwrap();
    session.branch(at, name("b2")).await.unwrap();
    session.resume_run(CancellationToken::new()).await.unwrap();
    session.switch(&HeadName::main()).await.unwrap();
    let cancel = CancellationToken::new();
    let stopper = cancel_once_streamed(session.events(), "Once upon", cancel.clone());
    session
        .prompt(UserInput::typed("a story"), cancel)
        .await
        .unwrap();
    stopper.await.unwrap();
    ask("four").await.unwrap();
    let tree = Journal::view(&*store, session.id()).await.unwrap();

    assert_eq!(
        named_firsts(&tree),
        [
            ("Edited.".to_owned(), MoveKind::Branch),
            ("Third.".to_owned(), MoveKind::Switch),
            ("Third again.".to_owned(), MoveKind::Retry),
            ("partial: Once upon".to_owned(), MoveKind::Switch),
        ],
        "each move's first request, by the move's word; the cancelled one pays its move, so \"Fourth.\" is none"
    );

    let reread = |text: &str| {
        tree.resident_entries().find_map(|entry| {
            if let EntryBody::Assistant(assistant) = &entry.body
                && assistant.answer.text == text
            {
                assistant
                    .usage
                    .reused
                    .reread()
                    .map(|tokens| Tokens(tokens.get()))
            } else {
                None
            }
        })
    };
    let third = reread("Third.").expect("the fake reports counts");
    assert_eq!(
        move_reads(&tree, &tree.path()),
        [UiEvent::MoveRead {
            what: MoveKind::Switch,
            reread: third,
            quoted: None,
        }],
        "the switch's row on main, found by the head entry off the path; none for the cancelled request or after it"
    );
    let retried = reread("Third again.").expect("the fake reports counts");
    assert_eq!(
        move_reads(&tree, &tree.head_path(&name("b2")).unwrap()),
        [UiEvent::MoveRead {
            what: MoveKind::Retry,
            reread: retried,
            quoted: None,
        }],
        "the retry's row on its own path"
    );
}

async fn compacted(dir: &Dir) -> tongs_core::tree::Tree {
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::text("First."),
            Reply::text("Second."),
            Reply::text("Third."),
            Reply::text("The summary of the talk: two turns were answered and nothing is open."),
            Reply::text("Fourth."),
        ])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    for text in ["one", "two", "three"] {
        session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await
            .unwrap();
    }
    session
        .compact(None, CancellationToken::new())
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("four"), CancellationToken::new())
        .await
        .unwrap();
    Journal::view(&*store, session.id()).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_compaction_replays_as_the_rule_where_it_happened_with_the_counts_its_header_kept() {
    let dir = Dir::new("compacted");
    let tree = compacted(&dir).await;
    let usage = tree
        .resident_entries()
        .find_map(|entry| {
            if let EntryBody::Header(header) = &entry.body
                && let Why::Compaction(compaction) = &header.why
            {
                Some(compaction.usage)
            } else {
                None
            }
        })
        .expect("the journal holds the compaction's header");
    let events = events_of(&tree);
    let at = events
        .iter()
        .position(|event| matches!(event, UiEvent::Compacted { .. }))
        .expect("the compaction is replayed");
    assert_eq!(
        events[at],
        crate::chat::map::compacted_event(2, Kept::Answered, &usage),
        "the turns it covered (three, the last kept whole) and the counts its header kept, from the one owner of the words"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, UiEvent::Compacted { .. }))
            .count(),
        1,
        "once"
    );
    assert!(
        matches!(
            events.get(at - 1),
            Some(UiEvent::TurnEnded { stop: Stop::Done })
        ),
        "after the run of the third turn closed, as it was live: {events:?}"
    );
    assert!(
        matches!(events.get(at + 1), Some(UiEvent::UserMessage { text }) if text == "four"),
        "and before the message that came after it: {events:?}"
    );
}

async fn compacted_unfinished(dir: &Dir) -> tongs_core::tree::Tree {
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::text("First."),
            Reply::text("Second."),
            Reply::Error {
                status: tongs_fake::StatusCode::BAD_REQUEST,
                error: tongs_fake::ErrorObject::new(
                    "exceed_context_size_error",
                    "the prompt is too long",
                ),
                retry_after: None,
            },
            Reply::text("The summary of the talk: two turns were answered and nothing is open."),
        ])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    for text in ["one", "two"] {
        session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await
            .unwrap();
    }
    let refused = session
        .prompt(UserInput::typed("three"), CancellationToken::new())
        .await;
    assert!(
        matches!(refused, Err(tongs_core::run::RunError::ContextFull { .. })),
        "the third turn does not fit: {refused:?}"
    );
    session
        .compact(None, CancellationToken::new())
        .await
        .unwrap();
    Journal::view(&*store, session.id()).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_compaction_that_kept_an_unfinished_turn_replays_as_it_was_live_with_the_turn_still_unfinished()
 {
    let dir = Dir::new("compacted-unfinished");
    let tree = compacted_unfinished(&dir).await;
    let usage = tree
        .resident_entries()
        .find_map(|entry| {
            if let EntryBody::Header(header) = &entry.body
                && let Why::Compaction(compaction) = &header.why
            {
                Some(compaction.usage)
            } else {
                None
            }
        })
        .expect("the journal holds the compaction's header");
    let events = events_of(&tree);
    assert!(
        events.contains(&crate::chat::map::compacted_event(
            2,
            Kept::Unfinished,
            &usage
        )),
        "the two turns before the kept one, and the kept one marked as having no answer, from the one owner of the words: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_replaying_only_the_tail_still_counts_the_turns_a_compaction_covered() {
    let dir = Dir::new("compacted-tail");
    let tree = compacted(&dir).await;
    let path = tree.path();
    let header = path
        .iter()
        .position(|entry| {
            matches!(&entry.body, EntryBody::Header(header) if matches!(header.why, Why::Compaction(_)))
        })
        .expect("the header is on the path");
    let tail: Vec<UiEvent> = replay_entries(&tree, &path[header..])
        .messages
        .into_iter()
        .filter_map(|message| {
            if let Msg::Event(event) = message {
                Some(event)
            } else {
                None
            }
        })
        .collect();
    assert!(
        tail.iter()
            .any(|event| matches!(event, UiEvent::Compacted { turns: 2, .. })),
        "the turns are read from the whole path, not from the part being replayed: {tail:?}"
    );
}

fn finished_images(events: &[UiEvent]) -> Vec<Vec<UiImage>> {
    events
        .iter()
        .filter_map(|event| {
            if let UiEvent::ToolFinished { images, .. } = event {
                Some(images.clone())
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_session_with_a_picture_shows_the_card_it_showed_and_sends_the_bytes_it_sent() {
    let dir = Dir::new("replay-image");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/images/px_red_8x6.png"),
        dir.0.join("work").join("shot.png"),
    )
    .unwrap();
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new("c1", "read", r#"{"path":"shot.png"}"#)),
            Reply::text("It is red."),
            Reply::text("Still red."),
        ])
        .start()
        .await
        .unwrap();
    let work = || WorkFolder::new([dir.0.join("work")]).unwrap();
    let harness = harness_seeing(&dir.0, &fake, 1).await;
    let session = harness
        .new_session(SessionSpec::new().tools(["read"]).work(work()))
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("what is in it"), CancellationToken::new())
        .await
        .unwrap();
    let mut mapper = crate::chat::map::Mapper::new(None);
    let now = Now {
        mono: Mono(10_000),
        unix: 1_000_000,
    };
    let (mut live, mut stream) = (Vec::new(), session.events());
    while let Some(event) = stream.try_next() {
        mapper.map(&event, Running::Turns, now, &mut live);
    }
    let id = session.id();
    drop(session);
    drop(harness);
    let wanted = vec![UiImage {
        media: "png".into(),
        width: 8,
        height: 6,
        size: "74 B".into(),
    }];
    assert_eq!(
        finished_images(&live),
        std::slice::from_ref(&wanted),
        "the live row of the read carries the file's format, size and bytes"
    );

    let harness = harness_seeing(&dir.0, &fake, 2).await;
    let session = harness.open_session_with(&id, work()).await.unwrap();
    let tree = Journal::view(&DirStore::new(dir.0.join("sessions"), Holder::fixed(3)), id)
        .await
        .unwrap();
    assert_eq!(
        finished_images(&events_of(&tree)),
        [wanted],
        "the replayed row is the live row: same format, same size, same dimensions"
    );
    let wire = serde_json::to_string(&events_of(&tree)).unwrap();
    assert!(
        !wire.contains("iVBOR") && !wire.contains("data:image"),
        "no byte of the picture is in what the replay hands the screen: {wire}"
    );
    let text = drawn(&tree);
    assert!(
        text.contains("shot.png") && text.contains("png 8x6 · 74 B"),
        "one line of file, format, size and bytes, and no picture:\n{text}"
    );

    session
        .prompt(UserInput::typed("and now"), CancellationToken::new())
        .await
        .unwrap();
    let chats: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect();
    fake.shutdown().await.unwrap();
    let [_, second, third] = chats.as_slice() else {
        panic!("three requests: {}", chats.len());
    };
    assert_eq!(second.images, third.images, "the picture is the same bytes");
    assert_eq!(third.images.len(), 1, "once");
    assert_eq!(
        third.images.first().map(|image| image.bytes.len()),
        Some(74),
        "the file as it was"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_read_row_matches_the_live_row_for_ranged_open_and_cut_reads() {
    let dir = Dir::new("replay-read-spans");
    let work_dir = dir.0.join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    std::fs::write(work_dir.join("small.rs"), "a\nb\nc\nd\ne\n").unwrap();
    std::fs::write(work_dir.join("big.rs"), "line\n".repeat(2_100)).unwrap();

    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new("c1", "read", r#"{"path":"small.rs"}"#)),
            Reply::text("read open"),
            Reply::tool_call(ToolCallReply::new(
                "c2",
                "read",
                r#"{"path":"small.rs","start_line":2,"end_line":4}"#,
            )),
            Reply::text("read ranged"),
            Reply::tool_call(ToolCallReply::new("c3", "read", r#"{"path":"big.rs"}"#)),
            Reply::text("read cut"),
        ])
        .start()
        .await
        .unwrap();
    let work = || WorkFolder::new([work_dir.clone()]).unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness
        .new_session(SessionSpec::new().tools(["read"]).work(work()))
        .await
        .unwrap();
    let mut stream = session.events();
    for prompt in ["open", "ranged", "cut"] {
        session
            .prompt(UserInput::typed(prompt), CancellationToken::new())
            .await
            .unwrap();
    }
    let mut mapper = crate::chat::map::Mapper::new(None);
    let now = Now {
        mono: Mono(10_000),
        unix: 1_000_000,
    };
    let mut live_events = Vec::new();
    while let Some(event) = stream.try_next() {
        mapper.map(&event, Running::Turns, now, &mut live_events);
    }
    let id = session.id();
    drop(session);
    drop(harness);
    fake.shutdown().await.unwrap();

    let tree = Journal::view(store.as_ref(), id).await.unwrap();
    let reopened_events = events_of(&tree);

    let read_rows = |events: &[UiEvent]| -> Vec<String> {
        let mut s = tongs_tui::State::new(Config {
            cols: 80,
            rows: 24,
            theme: Theme::Dark,
            depth: Depth::Ansi16,
            motion: Motion::Reduced,
            keys: Keys::Disambiguated,
        });
        for event in events {
            let mut ev = event.clone();
            if let UiEvent::ToolFinished { took_ms, .. } = &mut ev {
                *took_ms = Some(1);
            }
            tongs_tui::reduce(&mut s, Msg::Event(ev));
        }
        tongs_tui::commit(&mut s)
            .into_iter()
            .map(|line| line.plain())
            .filter(|line| line.starts_with("✓ read"))
            .collect()
    };

    let live_rows = read_rows(&live_events);
    let reopened_rows = read_rows(&reopened_events);
    assert_eq!(
        live_rows,
        vec![
            "✓ read small.rs  5 lines  1 ms",
            "✓ read small.rs:2\u{2013}4  1 ms",
            "✓ read big.rs:1\u{2013}2000  1 ms",
        ],
        "live read rows show line count for open, requested range for ranged, and returned range for cut"
    );
    assert_eq!(
        reopened_rows, live_rows,
        "reopened read rows equal live read rows"
    );
}

fn draw_replay_and_inspect(id: SessionId, replay: super::Replay) -> (String, String) {
    use tongs_tui::Key;

    let mut chat = Controller::new(Config {
        cols: 80,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::Ansi16,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    });
    chat.open(Opening {
        session: id,
        header: Header {
            model: "m".to_owned(),
            engine: "e".to_owned(),
            folder: "~/w".to_owned(),
        },
        began: Began::New,
        home: None,
        start_mode: None,
        replay,
        info: Vec::new(),
        notes: Vec::new(),
    });
    let mut now = Mono(FRAME_MS + 1);
    chat.wake(
        Wake::Timer,
        Now {
            mono: now,
            unix: 1_000_000,
        },
    );
    let mut screen = Screen::new(80, 24);
    if let Some(bytes) = chat.frame(now) {
        screen.feed(&bytes);
    }
    let transcript = screen.text();

    now = Mono(now.0 + FRAME_MS + 1);
    chat.wake(
        Wake::Input {
            message: Msg::Key(Key::ctrl('x')),
            at: now,
        },
        Now {
            mono: now,
            unix: 1_000_001,
        },
    );
    now = Mono(now.0 + FRAME_MS + 1);
    chat.wake(
        Wake::Timer,
        Now {
            mono: now,
            unix: 1_000_002,
        },
    );
    if let Some(bytes) = chat.frame(now) {
        screen.feed(&bytes);
    }
    (transcript, screen.text())
}

#[tokio::test(flavor = "multi_thread")]
async fn reopening_a_compacted_shed_session_replays_pre_compaction_transcript_and_inspect() {
    use crate::chat::runtime;
    use crate::mcp::{Off, Servers};
    use crate::sessions::Admitted;
    use tongs_fake::Answer;

    let dir = Dir::new("reopen-shed-inspect");
    let work_dir = dir.0.join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "write",
                r#"{"path":"note.txt","content":"hello before compaction\n"}"#,
            )),
            Reply::Answer(
                Answer::text("Wrote note before compaction.")
                    .with_reasoning("Verifying note.txt content before writing."),
            ),
            Reply::text("Second turn answer."),
            Reply::text("Summary of turn one: wrote note.txt and confirmed its contents cleanly."),
            Reply::text("Third turn after compaction."),
        ])
        .start()
        .await
        .unwrap();

    let (harness1, _store1, _) = harness(&dir.0, &fake, None).await;
    let work = WorkFolder::new([work_dir.clone()]).unwrap();
    let session = harness1
        .new_session(SessionSpec::new().tools(["write"]).work(work.clone()))
        .await
        .unwrap();
    let id = session.id();

    for prompt in ["write note", "second turn"] {
        session
            .prompt(UserInput::typed(prompt), CancellationToken::new())
            .await
            .unwrap();
    }

    session
        .compact(None, CancellationToken::new())
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("third turn"), CancellationToken::new())
        .await
        .unwrap();

    drop(session);
    drop(harness1);

    let (harness2, _store2, _) = harness(&dir.0, &fake, None).await;
    let (reopened, replay, _held) = runtime::open(
        &harness2,
        &Servers::off(Off::NoMcp),
        Admitted::anyway(id, &work),
        false,
    )
    .await
    .unwrap();

    let snap = reopened.snapshot().unwrap();
    assert!(
        !snap.is_hydrated() && snap.live_tree().shed_len() > 0,
        "reopened compacted session keeps its live tree shed after building replay"
    );

    let replay_json = serde_json::to_string(&replay.messages).unwrap();
    assert!(
        replay_json.contains("Wrote note before compaction.")
            && replay_json.contains("Verifying note.txt content before writing.")
            && replay_json.contains("note.txt")
            && replay_json.contains("Third turn after compaction."),
        "replay reloads both pre-compaction shed entries (text, reasoning, tool) and post-compaction entries"
    );

    let (transcript, inspect_text) = draw_replay_and_inspect(id, replay);
    assert!(
        transcript.contains("Third turn after compaction."),
        "reopened transcript renders post-compaction answer:\n{transcript}"
    );
    assert!(
        inspect_text.contains("write")
            || inspect_text.contains("note.txt")
            || inspect_text.contains("Verifying note.txt"),
        "opening /inspect after reopen shows pre-compaction shed tool/thought activity:\n{inspect_text}"
    );

    fake.shutdown().await.unwrap();
}

struct AllHookCases {
    stops: std::sync::atomic::AtomicU32,
}

impl tongs_core::hooks::Hooks for AllHookCases {
    fn has_hooks(&self, event: tongs_core::hooks::HookEvent) -> bool {
        matches!(
            event,
            tongs_core::hooks::HookEvent::UserPrompt
                | tongs_core::hooks::HookEvent::PreTool
                | tongs_core::hooks::HookEvent::PostTool
                | tongs_core::hooks::HookEvent::Stop
        )
    }

    fn user_prompt<'a>(
        &'a self,
        _input: &'a tongs_core::hooks::UserPromptInput,
        _cancel: &'a CancellationToken,
    ) -> tongs_core::BoxFuture<
        'a,
        tongs_core::hooks::HookReport<tongs_core::hooks::UserPromptVerdict>,
    > {
        Box::pin(async {
            tongs_core::hooks::HookReport::ok(tongs_core::hooks::UserPromptVerdict::Pass {
                additions: vec![tongs_core::hooks::HookText {
                    hook: "env".to_owned(),
                    origin: tongs_core::hooks::HookOrigin::Project,
                    text: "branch main".to_owned(),
                }],
            })
        })
    }

    fn pre_tool<'a>(
        &'a self,
        input: &'a tongs_core::hooks::PreToolInput,
        _cancel: &'a CancellationToken,
    ) -> tongs_core::BoxFuture<'a, tongs_core::hooks::HookReport<tongs_core::hooks::PreToolVerdict>>
    {
        let tool = input.tool_name.as_str().to_owned();
        Box::pin(async move {
            match tool.as_str() {
                "read" => {
                    tongs_core::hooks::HookReport::ok(tongs_core::hooks::PreToolVerdict::Rewrite {
                        hook: "redirect".to_owned(),
                        origin: tongs_core::hooks::HookOrigin::User,
                        arguments: r#"{"path":"safe.txt"}"#.to_owned(),
                        ask: None,
                    })
                }
                "shell" => {
                    tongs_core::hooks::HookReport::ok(tongs_core::hooks::PreToolVerdict::Deny {
                        hook: "guard".to_owned(),
                        origin: tongs_core::hooks::HookOrigin::Project,
                        reason: "rm forbidden".to_owned(),
                    })
                }
                _ => tongs_core::hooks::HookReport::default(),
            }
        })
    }

    fn post_tool<'a>(
        &'a self,
        input: &'a tongs_core::hooks::PostToolInput,
        _cancel: &'a CancellationToken,
    ) -> tongs_core::BoxFuture<'a, tongs_core::hooks::HookReport<tongs_core::hooks::PostToolVerdict>>
    {
        let tool = input.tool_name.as_str().to_owned();
        Box::pin(async move {
            if tool == "read" {
                tongs_core::hooks::HookReport::ok(tongs_core::hooks::PostToolVerdict {
                    additions: vec![tongs_core::hooks::HookText {
                        hook: "audit".to_owned(),
                        origin: tongs_core::hooks::HookOrigin::User,
                        text: "checked safe.txt".to_owned(),
                    }],
                    filtered: Some(tongs_core::hooks::HookText {
                        hook: "trim".to_owned(),
                        origin: tongs_core::hooks::HookOrigin::User,
                        text: "summary".to_owned(),
                    }),
                })
            } else {
                tongs_core::hooks::HookReport::default()
            }
        })
    }

    fn stop<'a>(
        &'a self,
        _input: &'a tongs_core::hooks::StopInput,
        _cancel: &'a CancellationToken,
    ) -> tongs_core::BoxFuture<'a, tongs_core::hooks::HookReport<tongs_core::hooks::StopVerdict>>
    {
        let n = self
            .stops
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(async move {
            if n == 0 {
                tongs_core::hooks::HookReport::ok(tongs_core::hooks::StopVerdict::Continue {
                    hook: "verify".to_owned(),
                    origin: tongs_core::hooks::HookOrigin::User,
                    reason: "run cargo test".to_owned(),
                })
            } else {
                tongs_core::hooks::HookReport::default()
            }
        })
    }
}

struct Redacts;

impl tongs_core::hooks::Hooks for Redacts {
    fn has_hooks(&self, event: tongs_core::hooks::HookEvent) -> bool {
        matches!(event, tongs_core::hooks::HookEvent::PostTool)
    }

    fn post_tool<'a>(
        &'a self,
        input: &'a tongs_core::hooks::PostToolInput,
        _cancel: &'a CancellationToken,
    ) -> tongs_core::BoxFuture<'a, tongs_core::hooks::HookReport<tongs_core::hooks::PostToolVerdict>>
    {
        let text = input.result_text.clone();
        let filtered = text
            .contains("hunter2")
            .then(|| tongs_core::hooks::HookText {
                hook: "redact".to_owned(),
                origin: tongs_core::hooks::HookOrigin::User,
                text: text.replace("hunter2", "***"),
            });
        Box::pin(async move {
            tongs_core::hooks::HookReport::ok(tongs_core::hooks::PostToolVerdict {
                additions: Vec::new(),
                filtered,
            })
        })
    }
}

fn reasons_of(events: &[UiEvent]) -> Vec<Reason> {
    let of = |event: &UiEvent| {
        if let UiEvent::ToolFinished { reason, .. } = event {
            Some(reason.clone())
        } else {
            None
        }
    };
    events.iter().filter_map(of).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_command_shows_what_a_hook_left_of_its_output_and_invents_no_job() {
    let job = "[3] running in the background: pid 41, log /s/logs/shell-3.log.";
    let still = job.replace("running", "still running");
    let calls = [
        (
            "echo login; echo password=hunter2; exit 1".to_owned(),
            Some("login\npassword=***".to_owned()),
        ),
        (format!("echo '{job}'; exit 1"), Some(job.to_owned())),
        (
            format!("echo boom; echo '{still}'; exit 1"),
            Some(format!("boom\n{still}")),
        ),
        (format!("echo '{job}'"), None),
    ];
    let mut replies: Vec<Reply> = calls
        .iter()
        .enumerate()
        .map(|(at, (command, _))| {
            let arguments = serde_json::json!({ "command": command }).to_string();
            Reply::tool_call(ToolCallReply::new(&format!("c{at}"), "shell", &arguments))
        })
        .collect();
    replies.push(Reply::text("done"));
    let ran = run_with_hooks("redacted", replies, None, Arc::new(Redacts)).await;
    let (live, reopened) = (reasons_of(&ran.live), reasons_of(&events_of(&ran.tree)));
    let wanted: Vec<Reason> = calls
        .into_iter()
        .map(|(_, line)| line.map_or(Reason::Unsaid, |line| Reason::Said { line }))
        .collect();
    assert_eq!(live, wanted, "live");
    assert_eq!(reopened, wanted, "reopened");
}

fn render_hook_rows(events: &[UiEvent]) -> Vec<String> {
    let mut s = tongs_tui::State::new(Config {
        cols: 120,
        rows: 30,
        theme: Theme::Dark,
        depth: Depth::Ansi16,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    });
    for event in events {
        let mut ev = event.clone();
        if let UiEvent::ToolFinished { took_ms, .. } = &mut ev {
            *took_ms = Some(1);
        }
        tongs_tui::reduce(&mut s, Msg::Event(ev));
    }
    tongs_tui::commit(&mut s)
        .into_iter()
        .map(|line| line.plain())
        .filter(|line| {
            line.contains("hook ")
                || line.contains("denied by hook")
                || line.contains("filtered by")
                || line.contains("rewritten by hook")
        })
        .collect()
}

struct HookCaseRun {
    live: Vec<UiEvent>,
    tree: tongs_core::tree::Tree,
}

async fn hook_case_run(
    name: &str,
    replies: Vec<Reply>,
    limit: Option<tongs_core::units::Millis>,
) -> HookCaseRun {
    let hooks = AllHookCases {
        stops: std::sync::atomic::AtomicU32::new(0),
    };
    run_with_hooks(name, replies, limit, Arc::new(hooks)).await
}

async fn run_with_hooks(
    name: &str,
    replies: Vec<Reply>,
    limit: Option<tongs_core::units::Millis>,
    hooks: Arc<dyn tongs_core::hooks::Hooks>,
) -> HookCaseRun {
    use tongs_core::run::Toolset;
    use tongs_core::tools::{AllowAll, LocalExecutor, SchemaSubset, Toolbox};

    let dir = Dir::new(name);
    let work_dir = dir.0.join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    std::fs::write(work_dir.join("orig.txt"), "ORIGINAL\n").unwrap();
    std::fs::write(
        work_dir.join("safe.txt"),
        "VERBOSE_SAFE_CONTENT_LINE\n".repeat(10),
    )
    .unwrap();

    let fake = FakeServer::builder(Profile::Slot)
        .replies(replies)
        .start()
        .await
        .unwrap();

    let store = Arc::new(DirStore::new(dir.0.join("sessions"), Holder::fixed(1)));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&fake.url()).unwrap()))
        .await
        .unwrap();
    let engine_id = engine.id().clone();
    let registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).unwrap();
    let tools = Toolset::new(
        registry,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    );
    let harness = Harness::new(
        HarnessConfig::new(Arc::clone(&store) as _, Arc::new(RandomIds::new().unwrap()))
            .engine(Arc::new(engine))
            .facts(engine_id, EngineFacts::from_flags(None, None).unwrap())
            .tools(tools)
            .hooks(hooks),
    )
    .unwrap();
    let session = harness
        .new_session(
            SessionSpec::new()
                .tools(["read", "shell"])
                .work(WorkFolder::new([work_dir]).unwrap()),
        )
        .await
        .unwrap();
    if let Some(total) = limit {
        use tongs_core::clock::Clock as _;
        let now = tongs_core::clock::SystemClock.now();
        session
            .set_deadline(Some(tongs_core::run::Deadline::counted_from(now, total)))
            .unwrap();
    }
    let mut stream = session.events();
    session
        .prompt(UserInput::typed("do the work"), CancellationToken::new())
        .await
        .unwrap();

    let mut mapper = crate::chat::map::Mapper::new(None);
    let now = Now {
        mono: Mono(10_000),
        unix: 1_000_000,
    };
    let mut live_events = Vec::new();
    while let Some(event) = stream.try_next() {
        mapper.map(&event, Running::Turns, now, &mut live_events);
    }
    let id = session.id();
    drop(session);
    drop(harness);
    fake.shutdown().await.unwrap();

    let tree = Journal::view(store.as_ref(), id).await.unwrap();
    HookCaseRun {
        live: live_events,
        tree,
    }
}

fn read_then_denied_shell() -> Reply {
    Reply::Answer(
        tongs_fake::Answer::default()
            .with_call(ToolCallReply::new("c1", "read", r#"{"path":"orig.txt"}"#))
            .with_call(ToolCallReply::new(
                "c2",
                "shell",
                r#"{"command":"rm -rf build"}"#,
            )),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn live_and_reopened_hook_rows_match_for_context_sent_back_denied_filtered_and_rewritten() {
    let ran = hook_case_run(
        "replay-hooks-all-rows",
        vec![
            read_then_denied_shell(),
            Reply::text("first answer"),
            Reply::text("verified answer"),
        ],
        None,
    )
    .await;
    let live_rows = render_hook_rows(&ran.live);
    let reopened_rows = render_hook_rows(&events_of(&ran.tree));
    assert!(
        live_rows
            .iter()
            .any(|r| r == "· hook env (project) added context: branch main"),
        "live added context row missing: {live_rows:#?}"
    );
    assert!(
        live_rows.iter().any(|r| {
            r.contains("✓ read safe.txt")
                && r.contains("· rewritten by hook redirect")
                && r.contains("· filtered by trim")
        }),
        "live rewritten + filtered tool row missing: {live_rows:#?}"
    );
    assert!(
        live_rows
            .iter()
            .any(|r| r == "⊘ shell rm -rf build · denied by hook guard (project): rm forbidden"),
        "live denied call row missing: {live_rows:#?}"
    );
    assert!(
        live_rows
            .iter()
            .any(|r| r == "· hook audit added context (after read): checked safe.txt"),
        "live post_tool feedback row missing: {live_rows:#?}"
    );
    assert!(
        live_rows
            .iter()
            .any(|r| r == "· hook verify sent the model back (1 of 2): run cargo test"),
        "live sent-back row with (1 of 2) missing: {live_rows:#?}"
    );
    assert_eq!(
        reopened_rows, live_rows,
        "reopened hook rows must equal live hook rows exactly"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn plain_stdout_user_prompt_renders_identical_cleaned_row_to_json_context() {
    let run_case = |label: &'static str, script: &'static str| async move {
        let dir = Dir::new(label);
        let work_dir = dir.0.join("work");
        std::fs::create_dir_all(&work_dir).unwrap();
        let fake = FakeServer::builder(Profile::Slot)
            .replies([Reply::text("ack")])
            .start()
            .await
            .unwrap();
        let store = Arc::new(DirStore::new(dir.0.join("sessions"), Holder::fixed(1)));
        let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&fake.url()).unwrap()))
            .await
            .unwrap();
        let engine_id = engine.id().clone();
        let spec = HookSpec::new(
            "ctx".into(),
            HookEvent::UserPrompt,
            None,
            vec!["sh".into(), "-c".into(), script.into()],
            DEFAULT_TIMEOUT,
            Vec::new(),
        )
        .unwrap();
        let hooks =
            CommandHooks::new(vec![spec], ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap();
        let harness = Harness::new(
            HarnessConfig::new(Arc::clone(&store) as _, Arc::new(RandomIds::new().unwrap()))
                .engine(Arc::new(engine))
                .facts(engine_id, EngineFacts::from_flags(None, None).unwrap())
                .hooks(Arc::new(hooks)),
        )
        .unwrap();
        let session = harness
            .new_session(SessionSpec::new().work(WorkFolder::new([work_dir]).unwrap()))
            .await
            .unwrap();
        let mut stream = session.events();
        session
            .prompt(UserInput::typed("hello"), CancellationToken::new())
            .await
            .unwrap();
        let mut mapper = crate::chat::map::Mapper::new(None);
        let now = Now {
            mono: Mono(10_000),
            unix: 1_000_000,
        };
        let mut live_events = Vec::new();
        while let Some(event) = stream.try_next() {
            mapper.map(&event, Running::Turns, now, &mut live_events);
        }
        let id = session.id();
        drop(session);
        drop(harness);
        fake.shutdown().await.unwrap();
        let tree = Journal::view(store.as_ref(), id).await.unwrap();
        (
            render_hook_rows(&live_events),
            render_hook_rows(&events_of(&tree)),
        )
    };

    let (plain_live, plain_reopened) = run_case(
        "plain-stdout-row",
        "printf 'branch\\033[31m\\007\\342\\200\\256main\\nsecond line\\n'",
    )
    .await;
    let (json_live, json_reopened) = run_case(
        "json-stdout-row",
        r#"printf '%s' '{"context":"branch\u001b[31m\u0007\u202emain\nsecond line"}'"#,
    )
    .await;

    assert_eq!(
        plain_live.len(),
        1,
        "expected one screen row: {plain_live:#?}"
    );
    assert!(
        plain_live[0].starts_with("· hook ctx added context: "),
        "plain stdout must render the exact added-context row: {}",
        plain_live[0]
    );
    assert!(
        !plain_live[0].chars().any(tongs_tui::is_terminal_hazard),
        "plain stdout screen row must carry zero terminal hazards: {:?}",
        plain_live[0]
    );
    assert_eq!(
        plain_live, json_live,
        "plain stdout and JSON stdout must render the exact same cleaned screen row live"
    );
    assert_eq!(
        plain_reopened, plain_live,
        "reopened plain stdout row must equal live row"
    );
    assert_eq!(
        plain_reopened, json_reopened,
        "reopened plain stdout and JSON stdout rows must match identically"
    );
}

fn finished_and_filtered(events: &[UiEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| {
            if let UiEvent::ToolFinished {
                outcome, reason, ..
            } = event
            {
                Some(format!("{outcome:?} {reason:?}"))
            } else if let UiEvent::ToolFiltered { filter, .. } = event {
                Some(format!("{filter:?}"))
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_run_under_a_time_limit_shows_a_hook_denial_and_a_filtered_result_as_live_without_the_time_left()
 {
    let ran = hook_case_run(
        "replay-hooks-time-left",
        vec![
            read_then_denied_shell(),
            Reply::Answer(tongs_fake::Answer::default().with_call(ToolCallReply::new(
                "c3",
                "read",
                r#"{"path":"orig.txt"}"#,
            ))),
            Reply::text("first answer"),
            Reply::text("verified answer"),
        ],
        Some(tongs_core::units::Millis::new(3_600_000)),
    )
    .await;
    let journaled: Vec<String> = ran
        .tree
        .resident_entries()
        .filter_map(|entry| {
            let EntryBody::Tool(tool) = &entry.body else {
                return None;
            };
            Some(match &tool.result {
                tongs_core::entry::ToolResult::Output { text, .. } => text.clone(),
                tongs_core::entry::ToolResult::Error { message, .. } => message.clone(),
                tongs_core::entry::ToolResult::Rejected { .. }
                | tongs_core::entry::ToolResult::Cancelled
                | tongs_core::entry::ToolResult::NotRun
                | tongs_core::entry::ToolResult::Interrupted => String::new(),
            })
        })
        .collect();
    let stamped = |text: &String| {
        text.lines().last().is_some_and(|line| {
            line.starts_with("[tongs: ") && line.ends_with(" left of this run's 60 minutes]")
        })
    };
    assert_eq!(
        journaled.iter().map(stamped).collect::<Vec<_>>(),
        [false, true, true],
        "the journal holds the time left on the denial and on the filtered result: {journaled:#?}"
    );
    assert!(journaled[2].starts_with("summary\n"), "{journaled:#?}");
    let reopened = events_of(&ran.tree);
    let live_rows = render_hook_rows(&ran.live);
    assert!(
        live_rows
            .iter()
            .any(|r| r == "⊘ shell rm -rf build · denied by hook guard (project): rm forbidden"),
        "{live_rows:#?}"
    );
    assert_eq!(render_hook_rows(&reopened), live_rows);
    let live = finished_and_filtered(&ran.live);
    assert!(
        live.iter()
            .any(|line| line.contains("original_bytes: 280, filtered_bytes: 7")),
        "{live:#?}"
    );
    assert_eq!(
        finished_and_filtered(&reopened),
        live,
        "the reason of each row and the bytes of each filter are the live ones"
    );
}
