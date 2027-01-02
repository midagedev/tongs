use std::ffi::OsString;

use tongs_core::engine::CancellationToken;
use tongs_core::engine::openai::Endpoint;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::probe::EFFORT_ASK_LIMIT;
use tongs_core::run::{HarnessConfig, SessionSpec, UserInput};
use tongs_core::sight::Sight;
use tongs_core::store::Store;
use tongs_core::store::{DirStore, Holder};
use tongs_fake::{FakeServer, ModelsRoute, Profile, Reply};

use super::*;
use crate::app::tests::dir::TempDir;
use crate::args::{Attached, Command, parse};
use crate::effort::{Declaring, Learned};

fn chat_args(line: &str) -> ChatArgs {
    let words: Vec<OsString> = line.split_whitespace().map(OsString::from).collect();
    match parse(&words, Attached::Elsewhere) {
        Ok(Command::Chat(args)) => *args,
        other => panic!("{line}: not a chat: {other:?}"),
    }
}

fn no_env(name: &str) -> Option<OsString> {
    (name == "TONGS_ASK_BUDGET").then(|| OsString::from("off"))
}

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

fn entry_of(name: &str, model: &str) -> EngineEntry {
    EngineEntry {
        name: EngineName::Named(name.to_owned()),
        engine: engine_of(model),
    }
}

fn engine_of(model: &str) -> EngineId {
    EngineId {
        backend: "fake".to_owned(),
        served_model: tongs_core::engine::ModelName::new(model),
        fingerprint: "test".to_owned(),
    }
}

fn held_of(line: &str, file: &std::path::Path) -> Engines {
    let (basis, args) = basis_of(line, file);
    Engines::of(&basis, Os::Unix, args.config.as_deref(), &no_env)
}

fn basis_of(line: &str, file: &std::path::Path) -> (Basis, ChatArgs) {
    let args = chat_args(&format!("{line} --config {}", file.display()));
    let basis = Basis::resolve(Os::Unix, args.config.as_deref(), &args.flags(), &no_env)
        .unwrap_or_else(|why| panic!("the basis of `{line}`: {why}"));
    (basis, args)
}

#[test]
fn the_list_for_the_menu_has_each_model_and_host_and_an_entry_that_cannot_be_used_has_its_name_alone()
 {
    let dir = TempDir::new("engines-listed");
    let file = dir.write(
        "c.json",
        r#"{"default": "near", "engines": {
            "near": {"endpoint": "http://127.0.0.1:8080"},
            "far": {"endpoint": "https://api.example.com/v1", "model": "m-large"},
            "locked": {"endpoint": "https://api.example.com/v1", "key_env": "NOT_SET_ANYWHERE"}
        }}"#,
    );
    let names = ["near", "far", "locked"].map(str::to_owned);
    assert_eq!(
        held_of("chat", &file).listed(&names),
        [
            EngineRow {
                host: Some("127.0.0.1:8080".to_owned()),
                ..EngineRow::named("near")
            },
            EngineRow {
                model: Some("m-large".to_owned()),
                host: Some("api.example.com".to_owned()),
                ..EngineRow::named("far")
            },
            EngineRow::named("locked"),
        ]
    );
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
fn an_effort_of_an_entry_with_no_field_waits_for_the_connect_and_is_taken_by_a_kept_budget_or_refused()
 {
    use tongs_core::facts::{Fact, ThinkingBudget};
    use tongs_core::wire::{ReasoningBudget, ReasoningEffort};

    let dir = TempDir::new("engines-effort-waits");
    let file = config_of(&dir, &[("first", "http://one.test")]);
    let args = chat_args(&format!("chat --effort high --config {}", file.display()));
    let settings = config::settings(Os::Unix, args.config.as_deref(), &args.flags(), &no_env)
        .expect("the settings of the line");
    let mut basis = Basis::of_owing(settings, &args.flags(), &no_env)
        .expect("the basis: the effort is not refused yet");
    assert!(
        basis.pay().is_ok(),
        "nothing is owed before the connect: a kept fact may take it"
    );
    let kept = EngineFacts {
        budget: Some(Fact::declared(ThinkingBudget::PerRequest, "/props")),
        ..EngineFacts::default()
    };
    let settled = basis
        .effort_with(Learned::of(kept.budget.as_ref(), Declaring::Nothing))
        .expect("a kept budget takes a level");
    assert_eq!(
        settled.reasoning.budget,
        Some(ReasoningBudget::Tokens(16_384)),
        "{:?}: high is its tokens",
        ReasoningEffort::High
    );
    let refused = basis
        .effort_with(Learned::of(None, Declaring::Nothing))
        .expect_err("with no fact the same ask is refused by name");
    assert!(
        refused.to_string().contains("declares no `effort_field`"),
        "{refused}"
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
        effort: crate::effort::Settled::default(),
        cache_release: crate::config::CacheRelease::Off,
        name: "second".to_owned(),
        engine: engine_of("m-two"),
        served_by: "host".to_owned(),
        address: "host".to_owned(),
        window: None,
        context: Context::Unknown,
        reasoning: ReasoningRule::Send,
        info: Vec::new(),
        reach: None,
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

    async fn last(&self, session: SessionId) -> Option<EngineEntry> {
        last_run(&DirStore::new(self.dir.path(), Holder::fixed(9)), session)
            .await
            .engine
    }

    async fn bytes(&self, session: SessionId) -> Vec<u8> {
        DirStore::new(self.dir.path(), Holder::fixed(9))
            .read(&session)
            .await
            .expect("the journal")
    }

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
    assert_eq!(
        chats.last(id).await.map(|entry| entry.name),
        Some(EngineName::Named("second".to_owned())),
        "opening the session changed nothing"
    );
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
    assert!(session.tree().await.is_ok(), "read");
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

#[tokio::test]
async fn a_move_onto_an_engine_the_file_says_takes_images_gives_the_session_that_sight() {
    let (harness, session, _one, dir) = session_on_a_fake().await;
    let two = second_server("m-two").await;
    let file = dir.write(
        "vision.json",
        format!(
            r#"{{"default": "first", "engines": {{"first": {{"endpoint": "http://unused.test"}}, "second": {{"endpoint": "{}", "vision": true}}}}}}"#,
            two.url()
        ),
    );
    assert_eq!(
        session.sight().expect("a sight"),
        Sight::Unknown,
        "on the first engine: the file and the server say nothing"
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
    assert!(matches!(moved, Connected::Moved(_)), "{moved:?}");
    assert!(
        session.sight().expect("a sight").sees().is_some(),
        "on the second engine the file's `vision: true` is the session's sight"
    );
}

#[tokio::test]
async fn a_move_onto_an_engine_with_no_model_list_goes_with_the_model_named_and_says_what_it_does_not_know()
 {
    let (harness, session, _one, dir) = session_on_a_fake().await;
    let hosted = FakeServer::builder(Profile::Hosted)
        .models_route(ModelsRoute::Absent)
        .replies([Reply::text("two")])
        .start()
        .await
        .expect("a fake server");
    let file = dir.write(
        "unlisted.json",
        format!(
            r#"{{"default": "first", "engines": {{"first": {{"endpoint": "http://unused.test"}}, "hosted": {{"endpoint": "{}", "model": "hosted-model"}}, "bare": {{"endpoint": "{}"}}}}}}"#,
            hosted.url(),
            hosted.url()
        ),
    );
    let held = held_of("chat", &file);
    let moved = switch(
        &held,
        &harness,
        &session,
        "hosted",
        "first",
        &CancellationToken::new(),
    )
    .await;
    let Connected::Moved(moved) = moved else {
        panic!("not moved: {moved:?}");
    };
    assert_eq!(moved.engine.served_model.as_str(), "hosted-model");
    assert_eq!(
        moved.reach, None,
        "the fake server is on this machine: a move to it has no line about where the conversation goes"
    );
    assert_eq!(
        moved.info,
        [
            "the server's list of its models could not be read (GET /v1/models: http_404), so hosted-model is used as named and was not checked against the server. The context window and whether it takes images are unknown here — write `context` and `vision` in the engine's entry to say them"
        ]
    );
    let refused = switch(
        &held,
        &harness,
        &session,
        "bare",
        "first",
        &CancellationToken::new(),
    )
    .await;
    let Connected::Failed(refusal) = refused else {
        panic!("a move with no model named and no list is refused: {refused:?}");
    };
    assert_eq!(refusal.name(), Some("connect_failed"));
    assert!(
        refusal.text().contains("http_404:") && refusal.text().contains("--model NAME"),
        "{}",
        refusal.text()
    );
}

async fn second_server(model: &str) -> FakeServer {
    FakeServer::builder(Profile::Slot)
        .models([model])
        .replies([Reply::text("two"), Reply::text("two again")])
        .start()
        .await
        .expect("a fake server")
}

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
        .await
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
            .await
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

#[test]
fn a_session_that_cannot_continue_where_it_last_ran_says_why_in_one_sentence_the_chat_s_row_and_a_run_s_refusal_share()
 {
    let dir = TempDir::new("engines-unplaced");
    let file = config_of(&dir, &[("first", "http://one.test")]);
    let lost = entry_of("second", "m");
    let addressed = EngineEntry {
        name: EngineName::Addressed,
        engine: engine_of("m"),
    };
    for (entry, what) in [
        (
            &lost,
            "this session last ran on second, which the config file does not have",
        ),
        (
            &addressed,
            "this session last ran on an address the command line gave, which cannot be found again",
        ),
    ] {
        let (mut basis, args) = basis_of("chat", &file);
        let unplaced = basis
            .continue_on_last(
                Some(entry),
                args.config.as_deref(),
                &args.flags(),
                Os::Unix,
                &no_env,
            )
            .expect("the session cannot continue");
        assert_eq!(unplaced.what(), what);
        assert!(
            unplaced.row().starts_with(&format!(
                "engine: {what} — it continues on first, what this start chose"
            )),
            "the chat's row is the sentence with the start's choice: {}",
            unplaced.row()
        );
        assert_eq!(
            basis.endpoint, "http://one.test",
            "the start's choice stands"
        );
    }
}

#[test]
fn a_model_flag_names_what_serves_but_does_not_stop_a_session_continuing_on_its_engine() {
    let dir = TempDir::new("engines-model-flag");
    let file = config_of(
        &dir,
        &[("first", "http://one.test"), ("second", "http://two.test")],
    );
    let (mut basis, args) = basis_of("chat --model other", &file);
    assert!(
        names_server(&args.flags()),
        "a model on the command line says what serves"
    );
    assert_eq!(
        basis.continue_on_last(
            Some(&entry_of("second", "m")),
            args.config.as_deref(),
            &args.flags(),
            Os::Unix,
            &no_env
        ),
        None
    );
    assert_eq!(
        (basis.endpoint.as_str(), basis.settings.model.as_deref()),
        ("http://two.test", Some("other")),
        "the session's engine, with the model the command line gave"
    );
    for line in ["chat", "chat --reuse whole", "chat --exclusive"] {
        let (_, args) = basis_of(line, &file);
        assert!(
            !names_server(&args.flags()),
            "{line}: it says nothing of which engine or model serves"
        );
    }
    for line in ["chat --engine second", "chat --endpoint http://x.test"] {
        let (_, args) = basis_of(line, &file);
        assert!(names_server(&args.flags()), "{line}");
    }
}

#[tokio::test]
async fn a_saved_session_the_command_line_put_on_an_engine_is_recorded_there_and_one_it_did_not_is_not()
 {
    let chats = Chats::new().await;
    let harness = chats.harness(1).await;
    let session = harness
        .new_session(SessionSpec::new())
        .await
        .expect("a session");
    let id = session.id();
    let name = EngineName::Named("first".to_owned());
    let before = entries_of(&chats.bytes(id).await);
    let started = Placed::AsStarted {
        name: name.clone(),
        engine: chats.first.clone(),
    };
    started.keep(&session).await.expect("kept");
    assert_eq!(entries_of(&chats.bytes(id).await), before);
    let asked = Placed::Asked {
        name,
        engine: chats.first.clone(),
    };
    for _ in 0..2 {
        asked.keep(&session).await.expect("kept");
    }
    assert_eq!(
        entries_of(&chats.bytes(id).await),
        before + 1,
        "one `engine` entry, as a move writes"
    );
    assert_eq!(
        asked.moved(),
        None,
        "it is no `/model` move: the line the chat ends with repeats nothing"
    );
    assert_eq!(asked.chosen(), Some("first"));
}

#[test]
fn a_start_is_recorded_as_asked_when_the_command_line_named_what_serves_and_a_reopening_keeps_that()
{
    let dir = TempDir::new("engines-asked");
    let file = config_of(
        &dir,
        &[("first", "http://one.test"), ("second", "http://two.test")],
    );
    let placed = |line: &str| {
        let (basis, _) = basis_of(line, &file);
        Placed::started(&basis, engine_of("m"))
    };
    assert!(
        matches!(placed("chat"), Placed::AsStarted { .. }),
        "nothing named: the engine its start chose"
    );
    for line in [
        "chat --engine second",
        "chat --endpoint http://flag.test",
        "chat --model other",
    ] {
        assert!(
            matches!(placed(line), Placed::Asked { .. }),
            "{line}: the person named what serves, and the journal says it"
        );
    }
    for (line, asked) in [("chat --model other", true), ("chat", false)] {
        let (mut basis, args) = basis_of(line, &file);
        assert_eq!(
            basis.continue_on_last(
                Some(&entry_of("second", "m")),
                args.config.as_deref(),
                &args.flags(),
                Os::Unix,
                &no_env
            ),
            None
        );
        assert_eq!(
            basis.endpoint, "http://two.test",
            "{line}: on the session's engine"
        );
        assert_eq!(
            matches!(
                Placed::started(&basis, engine_of("m")),
                Placed::Asked { .. }
            ),
            asked,
            "{line}"
        );
    }
}

fn address_only(line: &str) -> (Basis, ChatArgs) {
    let args = chat_args(line);
    let env = |name: &str| (name == "TONGS_ENDPOINT").then(|| OsString::from("http://h.test"));
    let basis = Basis::resolve(Os::Unix, None, &args.flags(), &env)
        .unwrap_or_else(|why| panic!("the basis of `{line}`: {why}"));
    (basis, args)
}

#[test]
fn a_session_left_on_an_address_goes_on_at_an_address_only_start_unless_another_model_answers_there()
 {
    let addressed = EngineEntry {
        name: EngineName::Addressed,
        engine: engine_of("m"),
    };
    let (mut basis, args) = address_only("chat");
    let env = |name: &str| (name == "TONGS_ENDPOINT").then(|| OsString::from("http://h.test"));
    assert_eq!(
        basis.continue_on_last(Some(&addressed), None, &args.flags(), Os::Unix, &env),
        None,
        "an address-only start has nothing to be refused before it has connected"
    );
    assert_eq!(basis.endpoint, "http://h.test", "it stays where it started");
    assert_eq!(
        basis.engine_left_for_another(Some(&addressed), &engine_of("m")),
        None,
        "the same model answers: the session goes on and nothing is written"
    );
    let mut rebuilt = engine_of("m");
    rebuilt.fingerprint = "rebuilt".to_owned();
    assert_eq!(
        basis.engine_left_for_another(Some(&addressed), &rebuilt),
        None,
        "a fingerprint alone is not another model answering"
    );
    let unplaced = basis
        .engine_left_for_another(Some(&addressed), &engine_of("other"))
        .expect("another model answers at the address");
    assert_eq!(
        unplaced.what(),
        "this session last ran on an address the command line gave, where m served; the address this start was given, http://h.test, serves other"
    );
    assert_eq!(
        unplaced.row(),
        format!(
            "engine: {} — it continues on the address this start was given, what this start chose; --endpoint URL starts it there again",
            unplaced.what()
        ),
        "the chat's row is the comparison a run refuses by, in the chat's words"
    );
    assert_eq!(
        basis.engine_left_for_another(Some(&entry_of("second", "m")), &engine_of("other")),
        None
    );
    assert_eq!(
        basis.engine_left_for_another(None, &engine_of("other")),
        None
    );
    let (named, _) = address_only("chat --model other");
    assert_eq!(
        named.engine_left_for_another(Some(&addressed), &engine_of("other")),
        None,
        "the person named what serves"
    );
}

#[test]
fn a_session_left_on_an_address_is_still_refused_where_the_start_is_an_engine_of_the_file() {
    let dir = TempDir::new("engines-addressed-named");
    let file = config_of(&dir, &[("first", "http://one.test")]);
    let (mut basis, args) = basis_of("chat", &file);
    let addressed = EngineEntry {
        name: EngineName::Addressed,
        engine: engine_of("m"),
    };
    let unplaced = basis
        .continue_on_last(
            Some(&addressed),
            args.config.as_deref(),
            &args.flags(),
            Os::Unix,
            &no_env,
        )
        .expect("a named engine is not the address the session left");
    assert_eq!(
        unplaced.what(),
        "this session last ran on an address the command line gave, which cannot be found again"
    );
    assert_eq!(
        basis.engine_left_for_another(Some(&addressed), &engine_of("other")),
        None,
        "and the second question is not asked of a named start"
    );
}

#[test]
fn an_address_the_variable_holds_is_a_start_on_an_address_alone_even_over_a_file_that_names_a_default_engine()
 {
    let dir = TempDir::new("engines-variable-address");
    let file = config_of(
        &dir,
        &[("first", "http://one.test"), ("second", "http://two.test")],
    );
    let args = chat_args(&format!("chat --config {}", file.display()));
    let env = |name: &str| (name == "TONGS_ENDPOINT").then(|| OsString::from("http://h.test"));
    let mut basis = Basis::resolve(Os::Unix, args.config.as_deref(), &args.flags(), &env)
        .unwrap_or_else(|why| panic!("the basis of a start on the variable's address: {why}"));
    assert_eq!(
        basis.chosen_words(),
        "the address this start was given".to_owned(),
        "the variable's address is given by hand: the file's default engine is not chosen beside it"
    );
    assert_eq!(basis.endpoint, "http://h.test");
    let addressed = EngineEntry {
        name: EngineName::Addressed,
        engine: engine_of("m"),
    };
    assert_eq!(
        basis.continue_on_last(
            Some(&addressed),
            args.config.as_deref(),
            &args.flags(),
            Os::Unix,
            &env
        ),
        None,
        "nothing to be refused before it has connected"
    );
    assert_eq!(
        basis.engine_left_for_another(Some(&addressed), &engine_of("m")),
        None,
        "the same model answers there: the session goes on and nothing is written"
    );
    let other = basis
        .engine_left_for_another(Some(&addressed), &engine_of("other"))
        .expect("another model answers at the address");
    assert_eq!(
        other.what(),
        "this session last ran on an address the command line gave, where m served; the address this start was given, http://h.test, serves other"
    );
    let (mut file_start, file_args) = basis_of("chat", &file);
    assert_eq!(
        (file_start.chosen_words(), file_start.endpoint.as_str()),
        ("first".to_owned(), "http://one.test"),
        "with the variable unset the file's default is chosen, and its address is the engine's"
    );
    let said = file_start
        .continue_on_last(
            Some(&addressed),
            file_args.config.as_deref(),
            &file_args.flags(),
            Os::Unix,
            &no_env,
        )
        .expect("a start on an engine of the file cannot tell");
    assert_eq!(
        said.what(),
        "this session last ran on an address the command line gave, which cannot be found again"
    );
}

#[tokio::test]
async fn a_reopen_effort_learn_never_probes_the_server_even_when_ask_budget_is_on() {
    let server = FakeServer::builder(Profile::Bloomery)
        .replies([Reply::text("ok")])
        .start()
        .await
        .expect("fake server");
    let dir = TempDir::new("engines-reopen-no-probe");
    let file = config_of(&dir, &[("first", &server.url())]);
    let args = chat_args(&format!("chat --config {}", file.display()));
    let ask_on = |name: &str| (name == "TONGS_ASK_BUDGET").then(|| OsString::from("on"));
    let basis = Basis::resolve(Os::Unix, args.config.as_deref(), &args.flags(), &ask_on)
        .expect("resolved basis");
    let engine = OpenAi::connect(OpenAiConfig::new(
        Endpoint::parse(&server.url()).expect("endpoint"),
    ))
    .await
    .expect("connected");
    let id = engine.id().clone();
    let asker = effort::handle(&engine);
    let store = Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)));
    let harness = Harness::new(
        HarnessConfig::new(
            store as Arc<dyn Store>,
            Arc::new(RandomIds::new().expect("ids")),
        )
        .engine(Arc::new(engine)),
    )
    .expect("harness");

    let (reopened, not_kept) = basis
        .effort_learned(&asker, &harness, &id, false, EFFORT_ASK_LIMIT, &mut |_| {})
        .await
        .expect("reopen learn");
    assert_eq!(not_kept, None, "reopen writes no fact");
    assert_eq!(
        reopened.reasoning,
        tongs_core::wire::Reasoning::default(),
        "without kept facts or /props, reopen sends no budget"
    );
    let posts = server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST")
        .count();
    assert_eq!(
        posts, 0,
        "reopen must send zero POST requests before the resumed turn"
    );
    server.shutdown().await.expect("shutdown");
}
