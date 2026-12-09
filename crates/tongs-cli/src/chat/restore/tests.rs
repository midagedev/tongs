//! The replay of a real journal: a session run through the harness against the fake server (a `write` the approver
//! allows, in a temporary work folder; no command is run), read back and drawn.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine};
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::journal::Journal;
use tongs_core::run::{Harness, HarnessConfig, SessionSpec, Toolset, UserInput};
use tongs_core::store::DirStore;
use tongs_core::tools::{AllowAll, LocalExecutor, SchemaSubset, Toolbox};
use tongs_core::workfolder::WorkFolder;
use tongs_fake::{FakeServer, Profile, Reply, ToolCallReply};
use tongs_tui::{Config, Depth, Mono, Motion, Theme};

use super::{call_view, replay};
use crate::chat::controller::{Controller, FRAME_MS};
use crate::chat::tests::screen::Screen;

/// A directory of its own under the system's temporary one, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tongs-chat-{name}-{}", std::process::id()));
        // R4 reason: a directory left by an earlier run of this test is replaced.
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(dir.join("work")).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // R4 reason: a leftover directory in the temp directory is harmless.
        fs::remove_dir_all(&self.0).ok();
    }
}

/// A harness over the journals in `dir/sessions`, its tools allowed without asking, talking to `fake`.
async fn harness(dir: &Path, fake: &FakeServer) -> (Harness, Arc<DirStore>) {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&fake.url()).unwrap()))
        .await
        .unwrap();
    let id = engine.id().clone();
    let store = Arc::new(DirStore::new(dir.join("sessions")));
    let tools = Toolset::new(
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).unwrap(),
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    );
    let harness = Harness::new(
        HarnessConfig::new(Arc::clone(&store) as _, Arc::new(RandomIds::new().unwrap()))
            .engine(Arc::new(engine))
            .facts(
                id,
                tongs_core::facts::EngineFacts::from_flags(None, None).unwrap(),
            )
            .tools(tools),
    )
    .unwrap();
    (harness, store)
}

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
    let (harness, store) = harness(dir, &fake).await;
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
    let replay = replay(tree);
    let mut chat = Controller::new(Config {
        cols: 80,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::Ansi16,
        motion: Motion::Reduced,
    });
    chat.restore(replay.messages);
    let now = Mono(replay.end.0 + FRAME_MS + 1);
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

    let (harness, store) = harness(&dir.0, &fake).await;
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
