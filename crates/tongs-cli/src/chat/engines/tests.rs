use std::ffi::OsString;

use tongs_core::engine::CancellationToken;
use tongs_core::engine::openai::Endpoint;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::run::{HarnessConfig, SessionSpec, UserInput};
use tongs_core::store::Store;
use tongs_core::store::{DirStore, Holder};
use tongs_fake::{FakeServer, Profile, Reply};

use super::*;
use crate::app::tests::dir::TempDir;
use crate::args::{Command, parse};

/// The chat's arguments for `line`.
fn chat_args(line: &str) -> ChatArgs {
    let words: Vec<OsString> = line.split_whitespace().map(OsString::from).collect();
    match parse(&words) {
        Ok(Command::Chat(args)) => args,
        other => panic!("{line}: not a chat: {other:?}"),
    }
}

/// No variable is set: the environment these tests run in is the file's alone.
fn no_env(_name: &str) -> Option<OsString> {
    None
}

/// A config file of `engines` (name, endpoint) in `dir`, the first of them the default.
fn config_of(dir: &TempDir, engines: &[(&str, &str)]) -> std::path::PathBuf {
    let body: Vec<String> = engines
        .iter()
        .map(|(name, endpoint)| format!(r#""{name}": {{"endpoint": "{endpoint}"}}"#))
        .collect();
    let first = engines.first().map_or("", |(name, _)| name);
    dir.write(
        "c.json",
        format!(
            r#"{{"default": "{first}", "engines": {{{}}}}}"#,
            body.join(", ")
        ),
    )
}

/// An `engine` entry for `name` of the config, which served `model`.
fn entry_of(name: &str, model: &str) -> EngineEntry {
    EngineEntry {
        name: EngineName::Named(name.to_owned()),
        engine: engine_of(model),
    }
}

/// An engine id that serves `model`.
fn engine_of(model: &str) -> EngineId {
    EngineId {
        backend: "fake".to_owned(),
        served_model: tongs_core::engine::ModelName::new(model),
        fingerprint: "test".to_owned(),
    }
}

/// The engines of the chat `line` runs with against the config `file`, as a start settles them.
fn held_of(line: &str, file: &std::path::Path) -> Engines {
    let (basis, args) = basis_of(line, file);
    Engines::of(&basis, Os::Unix, args.config.as_deref(), &no_env)
}

/// The basis of the chat `line` runs with against the config `file`.
fn basis_of(line: &str, file: &std::path::Path) -> (Basis, ChatArgs) {
    let args = chat_args(&format!("{line} --config {}", file.display()));
    let basis = Basis::resolve(Os::Unix, args.config.as_deref(), &args.flags(), &no_env)
        .unwrap_or_else(|why| panic!("the basis of `{line}`: {why}"));
    (basis, args)
}

#[test]
fn a_session_last_on_another_engine_of_the_file_resolves_the_settings_again_on_it() {
    let dir = TempDir::new("engines-reopen");
    let file = config_of(
        &dir,
        &[("first", "http://one.test"), ("second", "http://two.test")],
    );
    let (mut basis, args) = basis_of("chat", &file);
    assert_eq!(
        basis.endpoint, "http://one.test",
        "the start's choice is the file's default"
    );
    let note = basis.reopened_on(Some(&entry_of("second", "m")), &args, Os::Unix, &no_env);
    assert_eq!(note, None, "nothing to say: the engine is there");
    assert_eq!(
        (basis.endpoint.as_str(), basis.chosen_words()),
        ("http://two.test", "second".to_owned()),
        "the chat connects to the engine the session last ran on"
    );
}

#[test]
fn the_engine_the_chat_is_on_already_and_a_session_that_never_moved_change_nothing() {
    let dir = TempDir::new("engines-same");
    let file = config_of(
        &dir,
        &[("first", "http://one.test"), ("second", "http://two.test")],
    );
    let (mut basis, args) = basis_of("chat", &file);
    assert_eq!(
        basis.reopened_on(Some(&entry_of("first", "m")), &args, Os::Unix, &no_env),
        None
    );
    assert_eq!(basis.reopened_on(None, &args, Os::Unix, &no_env), None);
    assert_eq!(basis.endpoint, "http://one.test");
}

#[test]
fn an_engine_or_an_address_on_the_command_line_wins_over_what_the_session_last_ran_on() {
    let dir = TempDir::new("engines-flags");
    let file = config_of(
        &dir,
        &[("first", "http://one.test"), ("second", "http://two.test")],
    );
    for line in ["chat --engine first", "chat --endpoint http://flag.test"] {
        let (mut basis, args) = basis_of(line, &file);
        let before = basis.endpoint.clone();
        assert_eq!(
            basis.reopened_on(Some(&entry_of("second", "m")), &args, Os::Unix, &no_env),
            None,
            "{line}: said nothing"
        );
        assert_eq!(basis.endpoint, before, "{line}: the person's choice stands");
    }
}

#[test]
fn an_engine_the_file_lost_is_a_named_row_and_the_start_s_choice_stands() {
    let dir = TempDir::new("engines-lost");
    let file = config_of(&dir, &[("first", "http://one.test")]);
    let (mut basis, args) = basis_of("chat", &file);
    let note = basis
        .reopened_on(Some(&entry_of("second", "m")), &args, Os::Unix, &no_env)
        .expect("a row");
    assert_eq!(
        note,
        "engine: this session last ran on second, which the config file does not have — it continues on first, what this start chose; /model lists the engines of the file"
    );
    assert_eq!(basis.endpoint, "http://one.test");
}

#[test]
fn an_engine_whose_settings_cannot_be_used_now_is_a_named_row_that_carries_the_refusal() {
    let dir = TempDir::new("engines-unusable");
    // The second engine names a key variable the environment does not hold.
    let file = dir.write(
        "c.json",
        r#"{"default": "first", "engines": {"first": {"endpoint": "http://one.test"}, "second": {"endpoint": "http://two.test", "key_env": "TONGS_TEST_KEY_THAT_IS_NOT_SET"}}}"#,
    );
    let (mut basis, args) = basis_of("chat", &file);
    let note = basis
        .reopened_on(Some(&entry_of("second", "m")), &args, Os::Unix, &no_env)
        .expect("a row");
    assert!(
        note.starts_with(
            "engine: this session last ran on second, whose settings cannot be used now ("
        ) && note.contains("TONGS_TEST_KEY_THAT_IS_NOT_SET")
            && note.ends_with("it continues on first, what this start chose"),
        "{note}"
    );
    assert_eq!(
        basis.endpoint, "http://one.test",
        "and the chat stays on the start's choice"
    );
}

#[test]
fn an_address_a_session_last_ran_on_is_a_row_and_the_start_s_choice_stands() {
    let dir = TempDir::new("engines-addressed");
    let file = config_of(
        &dir,
        &[("first", "http://one.test"), ("second", "http://two.test")],
    );
    let (mut basis, args) = basis_of("chat", &file);
    let addressed = EngineEntry {
        name: EngineName::Addressed,
        engine: engine_of("m"),
    };
    let note = basis
        .reopened_on(Some(&addressed), &args, Os::Unix, &no_env)
        .expect("a row");
    assert_eq!(
        note,
        "engine: this session last ran on an address the command line gave, which cannot be found again — it continues on first, what this start chose; --endpoint URL starts it there again"
    );
    assert_eq!(basis.endpoint, "http://one.test");
    // The command line wins here too, and says nothing.
    for line in ["chat --engine second", "chat --endpoint http://flag.test"] {
        let (mut basis, args) = basis_of(line, &file);
        assert_eq!(
            basis.reopened_on(Some(&addressed), &args, Os::Unix, &no_env),
            None,
            "{line}"
        );
    }
}

#[test]
fn an_engine_of_the_same_name_that_serves_another_model_says_so_by_both_models_and_a_hostile_name_is_neutralised()
 {
    let dir = TempDir::new("engines-model");
    let file = config_of(&dir, &[("first", "http://one.test")]);
    let reopened = |last: Option<EngineEntry>| {
        let (basis, args) = basis_of("chat", &file);
        Engaged::of(basis, last, &args, Os::Unix, &no_env)
    };
    let engaged = reopened(Some(entry_of("first", "m-old")));
    assert_eq!(
        engaged.notes(&engine_of("m-new"), Vec::new()),
        [
            "engine: first now serves m-new, another model than m-old, the one this session last used on it — the session goes on with m-new"
        ],
        "the name is the same and the model is not: the row names both models"
    );
    assert!(
        engaged.notes(&engine_of("m-old"), Vec::new()).is_empty(),
        "the same model says nothing"
    );
    let mut rebuilt = engine_of("m-old");
    rebuilt.fingerprint = "rebuilt".to_owned();
    assert!(
        engaged.notes(&rebuilt, Vec::new()).is_empty(),
        "a fingerprint alone says nothing (the corrective entry still records it)"
    );
    let rows =
        reopened(Some(entry_of("elsewhere", "m-old"))).notes(&engine_of("m-new"), Vec::new());
    assert!(
        rows.len() == 1
            && rows
                .iter()
                .all(|row| row.contains("which the config file does not have")),
        "another name is another engine: the reopen rule speaks, and this row does not: {rows:?}"
    );
    assert!(
        reopened(None)
            .notes(&engine_of("m-new"), Vec::new())
            .is_empty(),
        "a session that never moved has no model to compare"
    );
    // A model name the server chose is cut and shown without the bytes a terminal must not get as themselves.
    let hostile = format!("m\u{1b}]52;c;x\u{7}{}", "z".repeat(200));
    let rows = engaged.notes(&engine_of(&hostile), Vec::new());
    let row = rows.first().expect("a row");
    assert!(
        !row.chars().any(char::is_control) && row.len() < 400,
        "neutralised and bounded: {row:?}"
    );
}

#[test]
fn the_start_engine_keeps_the_flags_it_started_with_when_the_chat_comes_back_to_it() {
    let dir = TempDir::new("engines-start-flags");
    let file = config_of(
        &dir,
        &[("first", "http://one.test"), ("second", "http://two.test")],
    );
    let (basis, args) = basis_of("chat --reuse whole", &file);
    let held = Engines::of(&basis, Os::Unix, args.config.as_deref(), &no_env);
    let prepared = |held: &Engines, name: &str| -> EngineFacts {
        held.by_name
            .get(name)
            .and_then(|engine| engine.as_ref().ok())
            .map(|engine| engine.facts.clone())
            .expect("the engine is held and usable")
    };
    assert_eq!(
        prepared(&held, "first"),
        basis.facts,
        "the engine the chat started on is held as it was started: `--reuse whole` is in its facts"
    );
    assert_ne!(
        prepared(&held, "first"),
        prepared(&held_of("chat", &file), "first"),
        "and not as the file alone gives it (that is what a move back would have restored before)"
    );
    assert_eq!(
        prepared(&held, "second"),
        prepared(&held_of("chat", &file), "second"),
        "an engine the chat did not start on is the file's alone: the flags are the start engine's"
    );
}

#[test]
fn one_transition_moves_the_chat_and_every_reading_of_where_it_is_follows() {
    let started = Placed::AsStarted {
        name: EngineName::Addressed,
        engine: engine_of("m-one"),
    };
    assert_eq!(
        (started.chosen(), started.moved()),
        (None, None),
        "an address alone has no name, and a chat that did not move repeats no engine"
    );
    let named = Placed::AsStarted {
        name: EngineName::Named("first".to_owned()),
        engine: engine_of("m-one"),
    };
    assert_eq!((named.chosen(), named.moved()), (Some("first"), None));
    let mut placed = started;
    placed.moved_to(&Moved {
        name: "second".to_owned(),
        engine: engine_of("m-two"),
        served_by: "host".to_owned(),
        context: Context::Unknown,
    });
    assert_eq!(
        (
            placed.chosen(),
            placed.moved(),
            placed.engine().served_model.as_str()
        ),
        (Some("second"), Some("second"), "m-two"),
        "the name, the line the chat ends with and the engine in force are read off the one value"
    );
    assert_eq!(placed.entry(), entry_of("second", "m-two"));
}

/// Two journals' worth of chats on one state directory: the first chat's harness holds the two servers' engines, the
/// second's (a chat that never used `/model`) holds the first server's only.
struct Chats {
    dir: TempDir,
    one: FakeServer,
    two: FakeServer,
    first: EngineId,
}

impl Chats {
    async fn new() -> Self {
        let (_, _, one, dir) = session_on_a_fake().await;
        let two = second_server("m-two").await;
        let first = engine_on(&one).await.id().clone();
        Self {
            dir,
            one,
            two,
            first,
        }
    }

    /// A chat's harness over the state directory as process `n`, holding the first server's engine.
    async fn harness(&self, n: u8) -> Harness {
        let engine = engine_on(&self.one).await;
        let id = engine.id().clone();
        let store = Arc::new(DirStore::new(self.dir.path(), Holder::fixed(n)));
        Harness::new(
            HarnessConfig::new(
                Arc::clone(&store) as _,
                Arc::new(RandomIds::new().expect("ids")),
            )
            .engine(Arc::new(engine))
            .facts(id, EngineFacts::default())
            .fact_store(store as _),
        )
        .expect("a harness")
    }

    /// The last `engine` entry of the journal of `session`, read as the chat reads it before it opens one.
    async fn last(&self, session: SessionId) -> Option<EngineEntry> {
        last_entry(&DirStore::new(self.dir.path(), Holder::fixed(9)), session).await
    }

    /// The journal's bytes.
    async fn bytes(&self, session: SessionId) -> Vec<u8> {
        DirStore::new(self.dir.path(), Holder::fixed(9))
            .read(&session)
            .await
            .expect("the journal")
    }

    /// A session moved to the second engine in a chat that is over: the id of it, stored in the directory as a journal no
    /// `Session` has ever locked. A session made through a `Session` and dropped stays locked until every copy of its
    /// lock's descriptor is closed, and a process another test of this binary forks holds a copy from its fork to its
    /// exec, so the second chat's open of that one at once could be refused as locked, whatever the load
    /// (`chat::tests::journals::stored`, 2026-12-11).
    async fn left_on_second(&self) -> SessionId {
        let harness = self.harness(1).await;
        let session = harness
            .new_session(SessionSpec::new())
            .await
            .expect("a session");
        let held = held_of(
            "chat",
            &config_of(
                &self.dir,
                &[("first", &self.one.url()), ("second", &self.two.url())],
            ),
        );
        let moved = switch(
            &held,
            &harness,
            &session,
            "second",
            "first",
            &CancellationToken::new(),
        )
        .await;
        assert!(matches!(moved, Connected::Moved(_)), "{moved:?}");
        let stored = SessionId::from_bytes([0x5e; 16]);
        DirStore::new(self.dir.path(), Holder::fixed(9))
            .create(&stored, &self.bytes(session.id()).await)
            .await
            .expect("the journal stored under an id nothing has locked");
        stored
    }
}

/// How many entries (lines) a journal's bytes hold.
fn entries_of(journal: &[u8]) -> usize {
    String::from_utf8_lossy(journal).lines().count()
}

async fn engine_on(server: &FakeServer) -> OpenAi {
    OpenAi::connect(OpenAiConfig::new(
        Endpoint::parse(&server.url()).expect("its address"),
    ))
    .await
    .expect("connects")
}

/// The review's three steps, which left the journal saying the engine the session did not last run on: a session moved to
/// the second engine in one chat; another chat that never used `/model` opens it and sends a request on the first; the
/// journal's last entry must then say the first, so a reopening continues where the last request went.
#[tokio::test]
async fn a_session_moved_elsewhere_and_run_by_a_chat_that_never_moved_is_left_on_the_engine_that_ran_it()
 {
    let chats = Chats::new().await;
    let id = chats.left_on_second().await;
    assert_eq!(
        chats.last(id).await.map(|entry| entry.name),
        Some(EngineName::Named("second".to_owned())),
        "step 1: the journal says the second"
    );
    let harness = chats.harness(2).await;
    let session = harness
        .open_session(&id)
        .await
        .expect("the other chat opens it");
    let placed = Placed::AsStarted {
        name: EngineName::Named("first".to_owned()),
        engine: chats.first.clone(),
    };
    // Step 2, the open: nothing was written.
    assert_eq!(
        chats.last(id).await.map(|entry| entry.name),
        Some(EngineName::Named("second".to_owned())),
        "opening the session changed nothing"
    );
    // Step 3, the request: the rule runs first, then the request goes to the engine in force.
    placed.keep(&session).await.expect("kept");
    session
        .prompt(UserInput::typed("x"), CancellationToken::new())
        .await
        .expect("a turn");
    assert_eq!(
        chats.last(id).await,
        Some(EngineEntry {
            name: EngineName::Named("first".to_owned()),
            engine: chats.first.clone(),
        }),
        "the journal says the engine the request ran on"
    );
    assert_eq!(
        (asked(&chats.one), asked(&chats.two)),
        (1, 0),
        "and the request did"
    );
}

#[tokio::test]
async fn a_chat_started_with_an_address_alone_records_itself_as_addressed_over_an_entry_that_names_another_engine()
 {
    let chats = Chats::new().await;
    let id = chats.left_on_second().await;
    let harness = chats.harness(2).await;
    let session = harness.open_session(&id).await.expect("opens");
    let placed = Placed::AsStarted {
        name: EngineName::Addressed,
        engine: chats.first.clone(),
    };
    placed.keep(&session).await.expect("kept");
    assert_eq!(
        chats.last(id).await.map(|entry| entry.name),
        Some(EngineName::Addressed),
        "an address has no name, and the entry says that, not a name that is empty"
    );
}

#[tokio::test]
async fn keeping_is_a_no_op_once_the_journal_says_so_and_for_a_session_that_never_moved_in_a_chat_that_never_moved()
 {
    let chats = Chats::new().await;
    let harness = chats.harness(1).await;
    let session = harness
        .new_session(SessionSpec::new())
        .await
        .expect("a session");
    let id = session.id();
    let started = Placed::AsStarted {
        name: EngineName::Named("first".to_owned()),
        engine: chats.first.clone(),
    };
    let before = chats.bytes(id).await;
    for _ in 0..2 {
        started.keep(&session).await.expect("kept");
    }
    assert_eq!(
        chats.bytes(id).await,
        before,
        "a chat that never moved adds nothing to the journals of the sessions it opens"
    );
    // A chat that moved says it is not on the started engine, so a session with no entry gets one, once.
    let moved = Placed::Moved {
        name: "first".to_owned(),
        engine: chats.first.clone(),
    };
    for _ in 0..2 {
        moved.keep(&session).await.expect("kept");
    }
    assert_eq!(
        entries_of(&chats.bytes(id).await),
        entries_of(&before) + 1,
        "one entry, written the first time"
    );
}

#[tokio::test]
async fn opening_a_session_to_read_it_writes_nothing_and_one_another_chat_holds_is_refused_as_before()
 {
    let chats = Chats::new().await;
    let id = chats.left_on_second().await;
    let before = chats.bytes(id).await;
    let harness = chats.harness(2).await;
    let session = harness.open_session(&id).await.expect("opens");
    assert!(session.tree().is_ok(), "read");
    // A second chat over the same directory finds it held, by name, and the read before the open still works.
    let other = chats.harness(3).await;
    let refused = other
        .open_session(&id)
        .await
        .expect_err("held by another chat");
    assert!(
        matches!(refused, tongs_core::run::SessionError::Locked { .. }),
        "{refused}"
    );
    assert!(
        chats.last(id).await.is_some(),
        "the journal is read without its lock"
    );
    drop(session);
    assert_eq!(
        chats.bytes(id).await,
        before,
        "no byte was written by any of it"
    );
}

/// A harness holding one scripted engine, and a session on it.
async fn session_on_a_fake() -> (Harness, Session, FakeServer, TempDir) {
    let server = FakeServer::builder(Profile::Slot)
        .models(["m-one"])
        .replies([Reply::text("ok")])
        .start()
        .await
        .expect("a fake server");
    let dir = TempDir::new("engines-switch");
    let engine = OpenAi::connect(OpenAiConfig::new(
        Endpoint::parse(&server.url()).expect("its address"),
    ))
    .await
    .expect("connects");
    let engine_id = engine.id().clone();
    let store = Arc::new(DirStore::new(dir.path(), Holder::fixed(1)));
    let ids = RandomIds::new().expect("an id source");
    let harness = Harness::new(
        HarnessConfig::new(Arc::clone(&store) as _, Arc::new(ids))
            .engine(Arc::new(engine))
            .facts(engine_id, EngineFacts::default())
            .fact_store(store as _),
    )
    .expect("a harness");
    let session = harness
        .new_session(SessionSpec::new())
        .await
        .expect("a session");
    (harness, session, server, dir)
}

#[tokio::test]
async fn a_move_to_a_name_the_chat_holds_no_engine_for_is_refused_by_name_and_the_session_is_unchanged()
 {
    let (harness, session, _server, dir) = session_on_a_fake().await;
    let held = held_of("chat", &config_of(&dir, &[("first", "http://unused.test")]));
    let moved = switch(
        &held,
        &harness,
        &session,
        "ghost",
        "first",
        &CancellationToken::new(),
    )
    .await;
    let Connected::Failed(refusal) = moved else {
        panic!("not refused: {moved:?}");
    };
    assert_eq!(refusal.name(), Some("unknown_engine"));
    assert!(
        refusal.text().contains("the chat stays on first"),
        "{}",
        refusal.text()
    );
}

/// A fake server of the served model `model` that answers one request.
async fn second_server(model: &str) -> FakeServer {
    FakeServer::builder(Profile::Slot)
        .models([model])
        .replies([Reply::text("two"), Reply::text("two again")])
        .start()
        .await
        .expect("a fake server")
}

/// The requests `server` was asked a chat completion of.
fn asked(server: &FakeServer) -> usize {
    server
        .requests()
        .iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .count()
}

#[tokio::test]
async fn a_move_connects_holds_the_engine_moves_the_session_and_makes_it_the_default_of_new_ones() {
    let (harness, session, one, dir) = session_on_a_fake().await;
    let two = second_server("m-two").await;
    let file = config_of(
        &dir,
        &[("first", "http://unused.test"), ("second", &two.url())],
    );
    let held = held_of("chat", &file);
    let moved = switch(
        &held,
        &harness,
        &session,
        "second",
        "first",
        &CancellationToken::new(),
    )
    .await;
    let Connected::Moved(moved) = moved else {
        panic!("not moved: {moved:?}");
    };
    assert_eq!(
        (
            moved.name.as_str(),
            moved.engine.served_model.as_str(),
            moved.served_by.as_str()
        ),
        ("second", "m-two", "127.0.0.1"),
        "the name of the file, the model the engine serves, and what the header says serves it"
    );
    let entry = session
        .tree()
        .expect("the tree")
        .tree()
        .engine_entry()
        .map(|entry| (entry.name.clone(), entry.engine.clone()));
    assert_eq!(
        entry,
        Some((EngineName::Named("second".to_owned()), moved.engine.clone())),
        "the move is in the journal"
    );
    session
        .prompt(UserInput::typed("x"), CancellationToken::new())
        .await
        .expect("a turn");
    assert_eq!(
        (asked(&one), asked(&two)),
        (0, 1),
        "the session's next turn went to the new engine"
    );
    let fresh = harness
        .new_session(SessionSpec::new())
        .await
        .expect("a session");
    fresh
        .prompt(UserInput::typed("y"), CancellationToken::new())
        .await
        .expect("a turn");
    assert_eq!(
        (asked(&one), asked(&two)),
        (0, 2),
        "and a session made after it runs on the new engine too"
    );
}

#[tokio::test]
async fn a_connection_whose_token_fired_is_stopped_before_it_asks_the_server_and_changes_nothing() {
    let (harness, session, _one, dir) = session_on_a_fake().await;
    let two = second_server("m-two").await;
    let file = config_of(
        &dir,
        &[("first", "http://unused.test"), ("second", &two.url())],
    );
    let held = held_of("chat", &file);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let moved = switch(&held, &harness, &session, "second", "first", &cancel).await;
    assert!(matches!(moved, Connected::Stopped), "{moved:?}");
    assert!(
        two.requests().is_empty(),
        "the server was asked nothing: {:?}",
        two.requests()
    );
    assert!(
        session
            .tree()
            .expect("the tree")
            .tree()
            .engine_entry()
            .is_none(),
        "no entry was written"
    );
}

#[tokio::test]
async fn an_engine_whose_settings_cannot_be_used_is_refused_by_name_when_a_move_to_it_is_asked() {
    let (harness, session, _one, dir) = session_on_a_fake().await;
    let file = dir.write(
        "c.json",
        r#"{"default": "first", "engines": {"first": {"endpoint": "http://one.test"}, "broken": {"endpoint": "http://two.test", "key_env": "TONGS_TEST_KEY_THAT_IS_NOT_SET"}}}"#,
    );
    let held = held_of("chat", &file);
    let moved = switch(
        &held,
        &harness,
        &session,
        "broken",
        "first",
        &CancellationToken::new(),
    )
    .await;
    let Connected::Failed(refusal) = moved else {
        panic!("not refused: {moved:?}");
    };
    assert_eq!(refusal.name(), Some("engine_unusable"));
    assert!(
        refusal.text().contains("TONGS_TEST_KEY_THAT_IS_NOT_SET")
            && refusal.text().contains("the chat stays on first"),
        "{}",
        refusal.text()
    );
}
