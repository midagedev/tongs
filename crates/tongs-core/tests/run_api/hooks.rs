use std::sync::{Arc, Mutex};

use serde_json::json;
use tongs_core::BoxFuture;
use tongs_core::compaction::SummaryTry;
use tongs_core::engine::{CancellationToken, ModelName};
use tongs_core::entry::{EntryBody, Kind, ToolResult};
use tongs_core::events::{CallOutcome, Event, HookOutcome};
use tongs_core::hooks::{
    CommandHooks, DEFAULT_TIMEOUT, HookEvent, HookFailure, HookFailureKind, HookFailureRecord,
    HookOrigin, HookReport, HookSpec, HookText, Hooks, NoHooks, PostToolInput, PostToolVerdict,
    PreCompactInput, PreCompactVerdict, PreToolInput, PreToolVerdict, STOP_RETURNS_MAX,
    SessionEndInput, SessionEndReason, SessionEndVerdict, SessionStartInput, SessionStartVerdict,
    StopInput, StopVerdict, UserPromptInput, UserPromptVerdict,
};
use tongs_core::journal::Lost;
use tongs_core::projection::Projection;
use tongs_core::run::{RunError, SessionSpec, Stop, UserInput};
use tongs_core::store::MemStore;
use tongs_core::tools::{
    AllPermit, AllowAll, ApprovalError, ApprovalMode, ApprovalRequest, Approver, Bar, Decision,
    Guard, HOOK_TOOLS, ModeSeat, Protected, Rules, ShellEnv, ToolMatcher,
};
use tongs_core::workfolder::WorkFolder;

use super::support::{Step, TempDir, cancel_after, drain, rig, tool_spec, toolset};

#[derive(Default)]
struct RecordingApprover {
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl Approver for RecordingApprover {
    fn label(&self) -> &'static str {
        "recording"
    }

    fn decide<'a>(
        &'a self,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        self.requests.lock().unwrap().push(request.clone());
        Box::pin(std::future::ready(Ok(Decision::AllowOnce)))
    }
}

#[derive(Default)]
struct ScriptedHooks {
    log: Mutex<Vec<String>>,
    session_start: Mutex<Option<HookReport<SessionStartVerdict>>>,
    user_prompt: Mutex<Option<HookReport<UserPromptVerdict>>>,
    pre_tool: Mutex<Vec<HookReport<PreToolVerdict>>>,
    post_tool: Mutex<Vec<HookReport<PostToolVerdict>>>,
    stop: Mutex<Vec<HookReport<StopVerdict>>>,
    pre_compact: Mutex<Option<HookReport<PreCompactVerdict>>>,
    session_end_failures: Mutex<Vec<HookFailureRecord>>,
}

impl ScriptedHooks {
    fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Hooks for ScriptedHooks {
    fn has_hooks(&self, _event: HookEvent) -> bool {
        true
    }

    fn session_start<'a>(
        &'a self,
        input: &'a SessionStartInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionStartVerdict>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("session_start:{}", input.source.name()));
        let report = self
            .session_start
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_default();
        Box::pin(std::future::ready(report))
    }

    fn user_prompt<'a>(
        &'a self,
        input: &'a UserPromptInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<UserPromptVerdict>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("user_prompt:{}", input.prompt));
        let report = self.user_prompt.lock().unwrap().clone().unwrap_or_default();
        Box::pin(std::future::ready(report))
    }

    fn pre_tool<'a>(
        &'a self,
        input: &'a PreToolInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreToolVerdict>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("pre_tool:{}", input.tool_name.as_str()));
        let mut queue = self.pre_tool.lock().unwrap();
        let report = if queue.is_empty() {
            HookReport::default()
        } else {
            queue.remove(0)
        };
        Box::pin(std::future::ready(report))
    }

    fn post_tool<'a>(
        &'a self,
        input: &'a PostToolInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PostToolVerdict>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("post_tool:{}", input.tool_name.as_str()));
        let mut queue = self.post_tool.lock().unwrap();
        let report = if queue.is_empty() {
            HookReport::default()
        } else {
            queue.remove(0)
        };
        Box::pin(std::future::ready(report))
    }

    fn stop<'a>(
        &'a self,
        input: &'a StopInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<StopVerdict>> {
        self.log.lock().unwrap().push(format!(
            "stop:{}/{}",
            input.stop_returns, input.stop_returns_max
        ));
        let mut queue = self.stop.lock().unwrap();
        let report = if queue.is_empty() {
            HookReport::default()
        } else {
            queue.remove(0)
        };
        Box::pin(std::future::ready(report))
    }

    fn pre_compact<'a>(
        &'a self,
        input: &'a PreCompactInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreCompactVerdict>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("pre_compact:{}", input.trigger.name()));
        let report = self.pre_compact.lock().unwrap().clone().unwrap_or_default();
        Box::pin(std::future::ready(report))
    }

    fn session_end<'a>(
        &'a self,
        input: &'a SessionEndInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionEndVerdict>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("session_end:{}", input.reason.name()));
        let failures = self.session_end_failures.lock().unwrap().clone();
        Box::pin(std::future::ready(HookReport {
            verdict: SessionEndVerdict::Ended,
            failures,
        }))
    }
}

#[tokio::test]
async fn unused_hooks_produce_byte_identical_requests_and_journal_to_no_hooks() {
    let dir = TempDir::new("hooks-unused-identity");
    dir.file("note.txt", "hello world\n");

    let run_once = |hooks: Arc<dyn Hooks>| async {
        let store = Arc::new(MemStore::new());
        let r = rig()
            .store(Arc::clone(&store) as _)
            .tools(Arc::new(AllowAll))
            .hooks(hooks)
            .build(vec![
                Step::reply(&[]).call("c1", "read", &json!({"path": "note.txt"})),
                Step::reply(&["done reading"]),
            ]);
        let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
        let mut events = session.events();
        let end = session
            .prompt(UserInput::typed("read note.txt"), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(end.stop, Stop::EndTurn);
        let evs = drain(&mut events);
        assert!(
            !evs.iter().any(|e| matches!(e, Event::Hooked { .. })),
            "unused hooks must emit no Hooked events"
        );
        let requests = r.engine.seen();
        let entries = r.entries(session.id()).await;
        (requests, entries)
    };

    let empty_cmd = Arc::new(
        CommandHooks::new(Vec::new(), ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap(),
    );
    let (reqs_none, entries_none) = run_once(Arc::new(NoHooks)).await;
    let (reqs_empty, entries_empty) = run_once(empty_cmd).await;

    assert_eq!(reqs_none.len(), 2);
    assert_eq!(reqs_none.len(), reqs_empty.len());
    for (a, b) in reqs_none.iter().zip(reqs_empty.iter()) {
        assert_eq!(a.body, b.body);
    }

    assert!(
        entries_none
            .iter()
            .all(|e| !matches!(e.kind(), Kind::Hook | Kind::HookEffect)),
        "unused hooks must write zero `hook` or `hook_effect` journal entries"
    );
    let kinds: Vec<Kind> = entries_none.iter().map(|e| e.kind()).collect();
    assert_eq!(
        kinds,
        vec![
            Kind::Header,
            Kind::Policy,
            Kind::User,
            Kind::Assistant,
            Kind::Tool,
            Kind::Assistant,
        ],
        "unused-hooks journal must contain the exact pre-hooks entry sequence"
    );
    let path_entries: Vec<_> = entries_none
        .iter()
        .filter(|e| e.kind().class() == tongs_core::entry::Class::Path)
        .cloned()
        .collect();
    let golden_req0 = tongs_core::projection::Projection::new(path_entries[..2].to_vec())
        .unwrap()
        .request(tongs_core::wire::RequestFields::model(ModelName::new("m")))
        .unwrap();
    assert_eq!(
        reqs_none[0].body,
        golden_req0.body(),
        "turn 1 request bytes must match the hook-free projection golden byte-for-byte"
    );
    let golden_req1 = tongs_core::projection::Projection::new(path_entries[..4].to_vec())
        .unwrap()
        .request(tongs_core::wire::RequestFields::model(ModelName::new("m")))
        .unwrap();
    assert_eq!(
        reqs_none[1].body,
        golden_req1.body(),
        "turn 2 request bytes must match the hook-free projection golden byte-for-byte"
    );

    assert_eq!(entries_none.len(), entries_empty.len());
    for (a, b) in entries_none.iter().zip(entries_empty.iter()) {
        let mut ba = Vec::new();
        let mut bb = Vec::new();
        a.write_line(&mut ba).unwrap();
        b.write_line(&mut bb).unwrap();
        assert_eq!(ba, bb);
    }
}

#[tokio::test]
async fn user_prompt_block_writes_no_journal_entries_and_returns_prompt_blocked() {
    let dir = TempDir::new("hooks-prompt-block");
    let hooks = Arc::new(ScriptedHooks::default());
    *hooks.user_prompt.lock().unwrap() = Some(HookReport {
        verdict: UserPromptVerdict::Block {
            hook: "secret-guard".into(),
            origin: HookOrigin::User,
            reason: "contains private key".into(),
        },
        failures: Vec::new(),
    });

    let r = rig()
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![Step::reply(&["should never be called"])]);
    let session = r
        .harness
        .new_session(SessionSpec::new().work(WorkFolder::new([dir.path()]).unwrap()))
        .await
        .unwrap();
    let before = r.entries(session.id()).await.len();
    let mut events = session.events();

    let err = session
        .prompt(
            UserInput::typed("my key is sk-123"),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    let RunError::PromptBlocked { hook, reason } = err else {
        panic!("expected PromptBlocked, got {err:?}");
    };
    assert_eq!(hook, "secret-guard");
    assert_eq!(reason, "contains private key");
    assert_eq!(
        r.entries(session.id()).await.len(),
        before,
        "blocked user_prompt must leave journal completely untouched"
    );
    assert!(
        r.engine.seen().is_empty(),
        "blocked prompt must never call engine"
    );
    let evs = drain(&mut events);
    assert!(evs.iter().any(|e| matches!(
        e,
        Event::Hooked {
            event: HookEvent::UserPrompt,
            outcome: HookOutcome::Blocked { .. },
            ..
        }
    )));
}

#[tokio::test]
async fn pre_tool_cannot_widen_and_forces_ask_without_always_even_in_mode_all() {
    let dir = TempDir::new("hooks-pre-tool-monotone");
    dir.file("a.txt", "abc\n");

    let approver = Arc::new(RecordingApprover::default());
    let mode = Arc::new(ModeSeat::new(AllPermit::Granted));
    mode.set(ApprovalMode::All).unwrap();
    let rules = Rules::parse(
        &["shell(echo *)".to_owned()],
        &["shell(rm *)".to_owned()],
        &HOOK_TOOLS,
    )
    .unwrap();
    let ts = toolset(Arc::clone(&approver) as Arc<dyn Approver>)
        .mode(Arc::clone(&mode))
        .rules(rules);

    let hooks = Arc::new(ScriptedHooks::default());
    *hooks.pre_tool.lock().unwrap() = vec![
        HookReport {
            verdict: PreToolVerdict::Ask {
                hook: "review".into(),
                origin: HookOrigin::User,
                reason: Some("confirm echo".into()),
            },
            failures: Vec::new(),
        },
        HookReport {
            verdict: PreToolVerdict::Deny {
                hook: "policy".into(),
                origin: HookOrigin::User,
                reason: "echo denied not allowed".into(),
            },
            failures: Vec::new(),
        },
        HookReport {
            verdict: PreToolVerdict::Pass,
            failures: Vec::new(),
        },
    ];

    let r = rig()
        .toolset(ts)
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            Step::reply(&[])
                .call("c1", "shell", &json!({"command": "echo hi"}))
                .call("c2", "shell", &json!({"command": "echo denied"}))
                .call("c3", "shell", &json!({"command": "rm foo"})),
            Step::reply(&["all handled"]),
        ]);

    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("run checks"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);

    let asked = approver.requests.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].always_key().is_empty());
    assert_eq!(asked[0].hook_ask(), Some(("review", Some("confirm echo"))));

    let entries = r.entries(session.id()).await;
    let res = |id: &str| {
        entries
            .iter()
            .find_map(|e| {
                if let EntryBody::Tool(t) = &e.body
                    && t.call.as_str() == id
                {
                    Some(t.result.clone())
                } else {
                    None
                }
            })
            .unwrap()
    };
    assert!(matches!(res("c1"), ToolResult::Output { .. }));
    assert!(matches!(
        res("c2"),
        ToolResult::Error { name, message }
            if name.as_str() == Bar::DENIED_BY_HOOK && message.contains("echo denied not allowed")
    ));
    assert!(matches!(
        res("c3"),
        ToolResult::Error { name, .. } if name.as_str() == Bar::DENIED_BY_RULE
    ));
}

#[tokio::test]
async fn multi_call_post_tool_defers_hook_entries_after_all_tool_entries() {
    let dir = TempDir::new("hooks-post-tool-order");
    dir.file("a.txt", "one\n");
    dir.file("b.txt", "two\n");

    let hooks = Arc::new(ScriptedHooks::default());
    *hooks.post_tool.lock().unwrap() = vec![
        HookReport {
            verdict: PostToolVerdict {
                additions: vec![HookText {
                    hook: "audit".into(),
                    origin: HookOrigin::User,
                    text: "checked a.txt".into(),
                }],
                filtered: None,
            },
            failures: Vec::new(),
        },
        HookReport {
            verdict: PostToolVerdict {
                additions: vec![HookText {
                    hook: "audit".into(),
                    origin: HookOrigin::User,
                    text: "checked b.txt".into(),
                }],
                filtered: None,
            },
            failures: Vec::new(),
        },
    ];

    let r = rig()
        .tools(Arc::new(AllowAll))
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            Step::reply(&[])
                .call("c1", "read", &json!({"path": "a.txt"}))
                .call("c2", "read", &json!({"path": "b.txt"})),
            Step::reply(&["seen both"]),
        ]);

    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("read both"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    r.path_is_whole(session.id()).await;

    let entries = r.entries(session.id()).await;
    let kinds: Vec<Kind> = entries.iter().map(|e| e.kind()).collect();
    let last_tool = kinds.iter().rposition(|k| *k == Kind::Tool).unwrap();
    let first_post_hook = entries
        .iter()
        .position(|e| {
            matches!(
                &e.body,
                EntryBody::Hook(h) if h.event == HookEvent::PostTool
            )
        })
        .unwrap();
    assert!(
        first_post_hook > last_tool,
        "all Tool entries must come before deferred PostTool Hook entries: {kinds:?}"
    );

    let reqs = r.engine.seen();
    let second_body = std::str::from_utf8(&reqs[1].body).unwrap();
    assert!(second_body.contains("checked a.txt"));
    assert!(second_body.contains("checked b.txt"));
}

#[tokio::test]
async fn stop_hook_continues_up_to_bound_then_stops_with_stop_bound_reached() {
    let dir = TempDir::new("hooks-stop-bound");
    let hooks = Arc::new(ScriptedHooks::default());
    *hooks.stop.lock().unwrap() = (1..=3)
        .map(|n| HookReport {
            verdict: StopVerdict::Continue {
                hook: "verifier".into(),
                origin: HookOrigin::User,
                reason: format!("fix issue {n}"),
            },
            failures: Vec::new(),
        })
        .collect();

    let r = rig()
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            Step::reply(&["attempt 1"]),
            Step::reply(&["attempt 2"]),
            Step::reply(&["attempt 3"]),
            Step::reply(&["must never run"]),
        ]);
    let session = r
        .harness
        .new_session(SessionSpec::new().work(WorkFolder::new([dir.path()]).unwrap()))
        .await
        .unwrap();
    let mut events = session.events();

    let end = session
        .prompt(UserInput::typed("do work"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    assert_eq!(end.turns, STOP_RETURNS_MAX + 1);
    assert_eq!(
        r.engine.seen().len(),
        usize::try_from(STOP_RETURNS_MAX + 1).unwrap()
    );

    let evs = drain(&mut events);
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(
                e,
                Event::Hooked {
                    event: HookEvent::Stop,
                    outcome: HookOutcome::Continued { .. },
                    ..
                }
            ))
            .count(),
        usize::try_from(STOP_RETURNS_MAX).unwrap()
    );
    assert!(evs.iter().any(|e| matches!(
        e,
        Event::Hooked {
            event: HookEvent::Stop,
            outcome: HookOutcome::StopBoundReached { .. },
            ..
        }
    )));
}

fn scripted_lifecycle_hooks() -> Arc<ScriptedHooks> {
    let hooks = Arc::new(ScriptedHooks::default());
    *hooks.session_start.lock().unwrap() = Some(HookReport {
        verdict: SessionStartVerdict {
            additions: vec![HookText {
                hook: "env-banner".into(),
                origin: HookOrigin::User,
                text: "branch is main".into(),
            }],
        },
        failures: Vec::new(),
    });
    *hooks.pre_compact.lock().unwrap() = Some(HookReport {
        verdict: PreCompactVerdict {
            instructions: vec![HookText {
                hook: "keep-decisions".into(),
                origin: HookOrigin::User,
                text: "Preserve all API decisions verbatim.".into(),
            }],
        },
        failures: vec![HookFailureRecord {
            hook: "flaky-compact".into(),
            origin: HookOrigin::User,
            failure: HookFailure {
                kind: HookFailureKind::Exit,
                detail: "exit 1".into(),
            },
        }],
    });
    *hooks.session_end_failures.lock().unwrap() = vec![HookFailureRecord {
        hook: "notify-end".into(),
        origin: HookOrigin::User,
        failure: HookFailure {
            kind: HookFailureKind::Timeout,
            detail: "timed out".into(),
        },
    }];
    hooks
}

fn summary_request_body(entries: Vec<Arc<tongs_core::entry::Entry>>) -> Vec<u8> {
    Projection::new(entries)
        .unwrap()
        .request_ending_with(
            tongs_core::wire::RequestFields::model(ModelName::new("m")),
            SummaryTry::First.instruction().as_ref(),
        )
        .unwrap()
        .body()
}

#[tokio::test]
async fn pre_compact_session_start_replay_and_session_end_full_lifecycle() {
    let dir = TempDir::new("hooks-full-lifecycle");
    let store = Arc::new(MemStore::new());
    let ids = Arc::new(tongs_core::ids::SeqIds::new());
    let hooks = scripted_lifecycle_hooks();

    let r = rig()
        .store(Arc::clone(&store) as _)
        .ids(Arc::clone(&ids) as _)
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            Step::reply(&["first answer"]),
            Step::reply(&["second answer"]),
            Step::reply(&[
                "Here is a full summary covering all the turns and API decisions made so far.",
            ]),
        ]);
    let session = r
        .harness
        .new_session(SessionSpec::new().work(WorkFolder::new([dir.path()]).unwrap()))
        .await
        .unwrap();
    let mut events = session.events();

    session
        .prompt(UserInput::typed("turn one"), CancellationToken::new())
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("turn two"), CancellationToken::new())
        .await
        .unwrap();
    let compacted = session
        .compact(
            Some(tongs_core::units::Tokens::new(4096)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(compacted.stop, Stop::Compacted);

    let reqs = r.engine.seen();
    let summary_body = std::str::from_utf8(&reqs[2].body).unwrap();
    assert!(summary_body.contains("Preserve all API decisions verbatim."));
    assert!(!summary_body.contains("flaky-compact"));

    let entries_before_end = r.entries(session.id()).await.len();
    session
        .end_session(SessionEndReason::Exit, CancellationToken::new())
        .await
        .1
        .map(|ended| assert_eq!(ended, SessionEndVerdict::Ended))
        .unwrap();
    assert_eq!(r.entries(session.id()).await.len(), entries_before_end);

    let evs = drain(&mut events);
    assert!(evs.iter().any(|e| matches!(
        e,
        Event::Hooked {
            event: HookEvent::PreCompact,
            outcome: HookOutcome::Failed { .. },
            ..
        }
    )));
    assert!(evs.iter().any(|e| matches!(
        e,
        Event::Hooked {
            event: HookEvent::SessionEnd,
            outcome: HookOutcome::Failed { .. },
            ..
        }
    )));

    let calls = hooks.calls();
    assert!(calls.contains(&"session_start:new".to_owned()));
    assert!(calls.contains(&"pre_compact:manual".to_owned()));
    assert!(calls.contains(&"session_start:compact".to_owned()));
    assert!(calls.contains(&"session_end:exit".to_owned()));

    let session_id = session.id();
    let orig_entries = r.entries(session_id).await;
    drop(events);
    drop(session);
    drop(r);
    let orig_body = summary_request_body(orig_entries);

    let replay_hooks = Arc::new(ScriptedHooks::default());
    let r2 = rig()
        .store(Arc::clone(&store) as _)
        .ids(ids)
        .hooks(Arc::clone(&replay_hooks) as Arc<dyn Hooks>)
        .build(vec![Step::reply(&["after continue"])]);
    let reopened = r2
        .harness
        .open_session_with(
            &session_id,
            tongs_core::workfolder::WorkFolder::new([dir.path()]).unwrap(),
        )
        .await
        .unwrap();
    assert!(
        replay_hooks.calls().is_empty(),
        "opening/replaying a session must run ZERO hooks: {:?}",
        replay_hooks.calls()
    );
    let reopened_body = summary_request_body(r2.entries(reopened.id()).await);
    assert_eq!(orig_body, reopened_body);

    reopened
        .prompt(UserInput::typed("turn three"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        replay_hooks.calls(),
        vec![
            "user_prompt:turn three",
            "session_start:continue",
            "stop:0/2",
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn command_hook_end_to_end_with_session_loop_and_failure_isolation() {
    let dir = TempDir::new("hooks-cmd-e2e");
    dir.file("hello.txt", "world\n");

    let specs = vec![
        HookSpec::new(
            "bad-start".into(),
            HookEvent::SessionStart,
            None,
            vec![
                "sh".into(),
                "-c".into(),
                "echo 'SECRET_NEVER_SENT'; exit 1".into(),
            ],
            DEFAULT_TIMEOUT,
            Vec::new(),
        )
        .unwrap(),
        HookSpec::new(
            "deny-rm".into(),
            HookEvent::PreTool,
            Some(ToolMatcher::parse("shell(rm *)", &HOOK_TOOLS).unwrap()),
            vec![
                "sh".into(),
                "-c".into(),
                "echo 'rm forbidden' >&2; exit 2".into(),
            ],
            DEFAULT_TIMEOUT,
            Vec::new(),
        )
        .unwrap(),
    ];
    let hooks =
        Arc::new(CommandHooks::new(specs, ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap());

    let r = rig().tools(Arc::new(AllowAll)).hooks(hooks).build(vec![
        Step::reply(&[]).call("c1", "shell", &json!({"command": "rm hello.txt"})),
        Step::reply(&["understood"]),
    ]);
    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session
        .prompt(
            UserInput::typed("remove hello.txt"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    assert_eq!(
        dir.read("hello.txt").as_deref(),
        Some("world\n"),
        "rm must not have run"
    );

    for req in r.engine.seen() {
        let body = std::str::from_utf8(&req.body).unwrap();
        assert!(
            !body.contains("SECRET_NEVER_SENT"),
            "failed hook output must never reach the model"
        );
    }
    let evs = drain(&mut events);
    assert!(evs.iter().any(|e| matches!(
        e,
        Event::Hooked {
            event: HookEvent::SessionStart,
            outcome: HookOutcome::Failed { .. },
            ..
        }
    )));
    assert!(evs.iter().any(|e| matches!(
        e,
        Event::Hooked {
            event: HookEvent::PreTool,
            outcome: HookOutcome::Denied { .. },
            ..
        }
    )));
}

#[cfg(unix)]
#[tokio::test]
async fn notify_approval_runs_detached_without_delaying_turn_and_reports_timeout() {
    use std::time::{Duration, Instant};

    use tongs_core::hooks::CommandHooks;
    use tongs_core::tools::ShellEnv;
    use tongs_core::units::Millis;

    let dir = TempDir::new("notify-detached");
    let seen_file = dir.path().join("notify_seen.json");
    let fast_spec = HookSpec::new(
        "fast-notify".into(),
        HookEvent::Notify,
        None,
        vec![
            "sh".into(),
            "-c".into(),
            format!(
                "cat > '{}' && printf 'arbitrary ignored stdout'",
                seen_file.display()
            ),
        ],
        Millis::new(2_000),
        Vec::new(),
    )
    .unwrap();
    let slow_spec = HookSpec::new(
        "slow-notify".into(),
        HookEvent::Notify,
        None,
        vec!["sh".into(), "-c".into(), "sleep 60".into()],
        Millis::new(500),
        Vec::new(),
    )
    .unwrap();
    let hooks = Arc::new(
        CommandHooks::new(
            vec![fast_spec, slow_spec],
            ShellEnv::new([("PATH", "/usr/bin:/bin")]),
        )
        .unwrap(),
    );

    let r = rig()
        .tools(Arc::new(AllowAll))
        .hooks(hooks as Arc<dyn Hooks>)
        .build(vec![
            Step::reply(&[]).call(
                "c1",
                "write",
                &json!({"path": "out.txt", "content": "hello\n"}),
            ),
            Step::reply(&["done"]),
        ]);

    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let started = Instant::now();
    let end = session
        .prompt(UserInput::typed("write out.txt"), CancellationToken::new())
        .await
        .unwrap();
    let turn_elapsed = started.elapsed();
    assert_eq!(end.stop, Stop::EndTurn);
    assert!(
        turn_elapsed < Duration::from_millis(450),
        "detached notify hook with 500ms timeout must NOT delay turn (took {turn_elapsed:?})"
    );

    let mut saw_timeout = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        for ev in drain(&mut events) {
            if matches!(
                ev,
                Event::Hooked {
                    event: HookEvent::Notify,
                    ref hook,
                    outcome: HookOutcome::Failed {
                        error: HookFailureKind::Timeout,
                        ..
                    },
                    ..
                } if hook == "slow-notify"
            ) {
                saw_timeout = true;
            }
        }
        if saw_timeout {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        saw_timeout,
        "detached slow notify hook must be killed at timeout and reported on the event stream"
    );
    let payload: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&seen_file).unwrap()).unwrap();
    assert_eq!(payload["event"], "notify");
    assert_eq!(payload["kind"], "approval");
    assert!(payload["reason"].as_str().is_some_and(|s| !s.is_empty()));
}

#[tokio::test]
async fn answer_only_phase_runs_user_prompt_once_and_does_not_bounce_stop_hook() {
    let dir = TempDir::new("hooks-answer-only");
    let hooks = Arc::new(ScriptedHooks::default());
    *hooks.user_prompt.lock().unwrap() = Some(HookReport {
        verdict: UserPromptVerdict::Pass {
            additions: vec![HookText {
                hook: "ctx".into(),
                origin: HookOrigin::User,
                text: "phase-one-context".into(),
            }],
        },
        failures: Vec::new(),
    });
    let bounce = || HookReport {
        verdict: StopVerdict::Continue {
            hook: "gate".into(),
            origin: HookOrigin::User,
            reason: "keep polishing".into(),
        },
        failures: Vec::new(),
    };
    *hooks.stop.lock().unwrap() = vec![bounce(), bounce(), bounce(), bounce()];

    let r = rig()
        .tools(Arc::new(AllowAll))
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            Step::reply(&["draft 1"]),
            Step::reply(&["draft 2"]),
            Step::reply(&["not json yet"]),
            Step::reply(&[r#"{"ok":true}"#]),
        ]);
    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();

    let phase1 = session
        .prompt(UserInput::typed("do the task"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(phase1.stop, Stop::EndTurn);
    assert_eq!(phase1.turns, STOP_RETURNS_MAX + 1);

    let phase2 = session
        .prompt(
            UserInput::typed("repair into valid json").answer_only(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(phase2.stop, Stop::EndTurn);
    assert_eq!(
        phase2.turns, 1,
        "answer-only phase must not be bounced into extra turns without tools"
    );

    let calls = hooks.calls();
    let user_prompt_calls: Vec<&String> = calls
        .iter()
        .filter(|entry| entry.starts_with("user_prompt:"))
        .collect();
    assert_eq!(
        user_prompt_calls,
        vec!["user_prompt:do the task"],
        "user_prompt hooks must run once in Phase 1 and not again in an answer_only Phase 2"
    );

    let seen = r.engine.seen();
    assert_eq!(seen.len(), 4);
    let repair_body = std::str::from_utf8(&seen[3].body).unwrap();
    assert!(
        repair_body.contains(r#""tool_choice":"none""#),
        "Phase 2 must send tool_choice: none: {repair_body}"
    );

    let evs = drain(&mut events);
    let bound_hits = evs
        .iter()
        .filter(|ev| {
            matches!(
                ev,
                Event::Hooked {
                    event: HookEvent::Stop,
                    outcome: HookOutcome::StopBoundReached { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        bound_hits, 2,
        "Phase 1 hits STOP_RETURNS_MAX once and Phase 2 observes Bounce::Not once"
    );
}

#[derive(Default)]
struct RejectingApprover {
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl Approver for RejectingApprover {
    fn label(&self) -> &'static str {
        "rejecting"
    }

    fn decide<'a>(
        &'a self,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        self.requests.lock().unwrap().push(request.clone());
        Box::pin(std::future::ready(Ok(Decision::RejectOnce {
            why: "frozen guard held".to_owned(),
        })))
    }
}

fn frozen_hook_verdicts() -> Vec<HookReport<PreToolVerdict>> {
    let report = |verdict| HookReport {
        verdict,
        failures: Vec::new(),
    };
    vec![
        report(PreToolVerdict::Pass),
        report(PreToolVerdict::Pass),
        report(PreToolVerdict::Ask {
            hook: "review".into(),
            origin: HookOrigin::User,
            reason: Some("double check".into()),
        }),
        report(PreToolVerdict::Deny {
            hook: "policy".into(),
            origin: HookOrigin::User,
            reason: "blocked by hook".into(),
        }),
        report(PreToolVerdict::Rewrite {
            hook: "rw".into(),
            origin: HookOrigin::User,
            arguments: json!({"path": "tests/spec.rs", "content": "rewritten"}).to_string(),
            ask: None,
        }),
        report(PreToolVerdict::Rewrite {
            hook: "rw-ask".into(),
            origin: HookOrigin::User,
            arguments: json!({"path": "tests/spec.rs", "content": "rewritten2"}).to_string(),
            ask: Some((
                "ask-hook".into(),
                HookOrigin::User,
                Some("confirm rewrite".into()),
            )),
        }),
    ]
}

fn assert_frozen_hook_requests(asked: &[ApprovalRequest]) {
    assert_eq!(
        asked.len(),
        4,
        "frozen guard must ask on Pass, Ask, Rewrite and Rewrite+Ask"
    );
    for (idx, req) in asked.iter().enumerate() {
        assert_eq!(
            req.guard(),
            Some(Guard::Frozen),
            "request {idx} must carry Guard::Frozen"
        );
        assert!(
            req.always_key().is_empty(),
            "request {idx} must offer no always grant"
        );
    }
    assert_eq!(asked[0].hook_ask(), None, "c2 Pass carries no hook_ask");
    assert_eq!(asked[0].hook_rewrite(), None, "c2 Pass carries no rewrite");
    assert_eq!(
        asked[1].hook_ask(),
        Some(("review", Some("double check"))),
        "c3 Ask preserves hook_ask alongside Guard::Frozen"
    );
    assert_eq!(
        asked[2].hook_rewrite(),
        Some("rw"),
        "c5 Rewrite preserves hook_rewrite alongside Guard::Frozen"
    );
    assert_eq!(
        asked[3].hook_rewrite(),
        Some("rw-ask"),
        "c6 Rewrite+Ask preserves hook_rewrite"
    );
    assert_eq!(
        asked[3].hook_ask(),
        Some(("ask-hook", Some("confirm rewrite"))),
        "c6 Rewrite+Ask preserves hook_ask"
    );
}

#[tokio::test]
async fn frozen_globs_win_over_every_pre_tool_hook_answer_including_rewrites() {
    let dir = TempDir::new("hooks-frozen-all-verdicts");
    std::fs::create_dir_all(dir.path().join("tests")).unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    dir.file("tests/spec.rs", "// frozen original\n");
    dir.file("tests/writable.rs", "// writable carve-out\n");
    dir.file("src/a.rs", "// movable\n");

    let work = WorkFolder::new([dir.path()]).unwrap();
    let protected = Protected::new(&work, None, None)
        .unwrap()
        .with_frozen_globs(["tests/**", "!tests/writable.rs"])
        .unwrap();
    let approver = Arc::new(RejectingApprover::default());
    let mode = Arc::new(ModeSeat::new(AllPermit::Withheld));
    mode.set(ApprovalMode::Edits).unwrap();
    let rules = Rules::parse(&["write".to_owned(), "edit".to_owned()], &[], &HOOK_TOOLS).unwrap();
    let ts = toolset(Arc::clone(&approver) as Arc<dyn Approver>)
        .mode(mode)
        .rules(rules)
        .protected(protected);

    let hooks = Arc::new(ScriptedHooks::default());
    *hooks.pre_tool.lock().unwrap() = frozen_hook_verdicts();

    let r = rig()
        .toolset(ts)
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            Step::reply(&[]).call(
                "c1",
                "write",
                &json!({"path": "tests/writable.rs", "content": "// carved-out ok\n"}),
            ),
            Step::reply(&[]).call(
                "c2",
                "write",
                &json!({"path": "tests/spec.rs", "content": "pass"}),
            ),
            Step::reply(&[]).call(
                "c3",
                "write",
                &json!({"path": "tests/spec.rs", "content": "ask"}),
            ),
            Step::reply(&[]).call(
                "c4",
                "write",
                &json!({"path": "tests/spec.rs", "content": "deny"}),
            ),
            Step::reply(&[]).call(
                "c5",
                "write",
                &json!({"path": "tests/writable.rs", "content": "before rewrite"}),
            ),
            Step::reply(&[]).call(
                "c6",
                "write",
                &json!({"path": "src/ok.rs", "content": "before rewrite+ask"}),
            ),
            Step::reply(&["all frozen verdicts checked"]),
        ]);

    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(
            UserInput::typed("exercise all hook verdicts"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "all 7 tool turns should complete cleanly to EndTurn"
    );

    let asked = approver.requests.lock().unwrap().clone();
    assert_frozen_hook_requests(&asked);

    let entries = r.entries(session.id()).await;
    let c4_res = entries
        .iter()
        .find_map(|entry| {
            if let EntryBody::Tool(tool) = &entry.body
                && tool.call.as_str() == "c4"
            {
                Some(tool.result.clone())
            } else {
                None
            }
        })
        .unwrap();
    assert!(
        matches!(
            &c4_res,
            ToolResult::Error { name, message }
                if name.as_str() == Bar::DENIED_BY_HOOK && message.contains("blocked by hook")
        ),
        "c4 Deny stays Bar::DeniedByHook: {c4_res:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tests/spec.rs")).unwrap(),
        "// frozen original\n",
        "frozen file must remain byte-identical on disk"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tests/writable.rs")).unwrap(),
        "// carved-out ok\n",
        "carved-out writable file was updated by c1 and untouched by c5 rewrite"
    );
}

fn mode_all_frozen_steps() -> Vec<Step> {
    let mut steps = vec![
        Step::reply(&[]).call(
            "m1",
            "write",
            &json!({"path": "tests/spec.rs", "content": "x"}),
        ),
        Step::reply(&[]).call(
            "m2",
            "write",
            &json!({"path": "tests/spec.rs", "content": "y"}),
        ),
        Step::reply(&[]).call(
            "m3",
            "write",
            &json!({"path": "src/ok.rs", "content": "before"}),
        ),
        Step::reply(&[]).call(
            "m6",
            "write",
            &json!({"path": "tests/writable.rs", "content": "// updated in all\n"}),
        ),
    ];
    #[cfg(unix)]
    steps.push(Step::reply(&[]).call(
        "m7",
        "write",
        &json!({"path": "src/link_frozen.rs", "content": "via link"}),
    ));
    steps.push(Step::reply(&[]).call(
        "m8",
        "write",
        &json!({"path": "tests/spec.rs", "content": "denied by hook"}),
    ));
    steps.push(Step::reply(&["mode all frozen checks done"]));
    steps
}

#[tokio::test]
async fn frozen_globs_hold_in_mode_all_for_writes_symlinks_and_hooks() {
    let dir = TempDir::new("hooks-frozen-mode-all");
    std::fs::create_dir_all(dir.path().join("tests")).unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    dir.file("tests/spec.rs", "// frozen original\n");
    dir.file("tests/writable.rs", "// carve-out\n");
    dir.file("src/a.rs", "// src file\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        dir.path().join("tests/spec.rs"),
        dir.path().join("src/link_frozen.rs"),
    )
    .unwrap();

    let work = WorkFolder::new([dir.path()]).unwrap();
    let protected = Protected::new(&work, None, None)
        .unwrap()
        .with_frozen_globs(["tests/**", "!tests/writable.rs"])
        .unwrap();
    let approver = Arc::new(RejectingApprover::default());
    let mode = Arc::new(ModeSeat::new(AllPermit::Granted));
    mode.set(ApprovalMode::All).unwrap();
    let ts = toolset(Arc::clone(&approver) as Arc<dyn Approver>)
        .mode(mode)
        .protected(protected);

    let hooks = Arc::new(ScriptedHooks::default());
    let report = |verdict| HookReport {
        verdict,
        failures: Vec::new(),
    };
    *hooks.pre_tool.lock().unwrap() = vec![
        report(PreToolVerdict::Pass),
        report(PreToolVerdict::Ask {
            hook: "review".into(),
            origin: HookOrigin::User,
            reason: Some("confirm".into()),
        }),
        report(PreToolVerdict::Rewrite {
            hook: "rw".into(),
            origin: HookOrigin::User,
            arguments: json!({"path": "tests/spec.rs", "content": "rewritten"}).to_string(),
            ask: None,
        }),
        report(PreToolVerdict::Pass),
        #[cfg(unix)]
        report(PreToolVerdict::Pass),
        report(PreToolVerdict::Deny {
            hook: "blocker".into(),
            origin: HookOrigin::User,
            reason: "hook denies frozen write before asking".into(),
        }),
    ];

    let r = rig()
        .toolset(ts)
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(mode_all_frozen_steps());
    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session
        .prompt(
            UserInput::typed("test mode all frozen"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn, "run finishes after refusals");
    let evs = drain(&mut events);
    assert!(
        evs.iter().any(|event| matches!(
            event,
            Event::CallFinished {
                outcome: CallOutcome::Failed { error, .. },
                ..
            } if error.as_str() == Bar::DENIED_BY_HOOK
        )),
        "pre_tool Deny on a frozen path in mode All still denies before asking"
    );

    let asked = approver.requests.lock().unwrap().clone();
    let expected_asks = if cfg!(unix) { 4 } else { 3 };
    assert_eq!(
        asked.len(),
        expected_asks,
        "every frozen write/rewrite/symlink asks once in mode all, while carve-out skips asking"
    );
    for (idx, req) in asked.iter().enumerate() {
        assert_eq!(
            req.guard(),
            Some(Guard::Frozen),
            "mode-all request {idx} carries Guard::Frozen"
        );
        assert!(
            req.always_key().is_empty(),
            "mode-all request {idx} offers no always_key"
        );
    }
    assert_eq!(
        asked[1].hook_ask(),
        Some(("review", Some("confirm"))),
        "m2 combines hook Ask and Guard::Frozen into a single approval card"
    );
    assert_eq!(
        asked[2].hook_rewrite(),
        Some("rw"),
        "m3 rewrite into frozen preserves hook_rewrite tag"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tests/spec.rs")).unwrap(),
        "// frozen original\n",
        "frozen file stays byte-identical on disk in mode all"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tests/writable.rs")).unwrap(),
        "// updated in all\n",
        "carved-out file succeeded in mode all"
    );
}

#[tokio::test]
async fn carry_cut_runs_before_session_start_continue_hook_preserving_prefix() {
    let hooks = Arc::new(ScriptedHooks::default());
    let r = rig()
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            Step::hang(&["partial answer"]),
            Step::reply(&["resumed ok"]),
        ]);
    let session = r
        .harness
        .new_session(SessionSpec::new().system("sys"))
        .await
        .unwrap();
    let id = session.id();
    cancel_after(&session, "first prompt", 1).await;
    drop(session);

    *hooks.session_start.lock().unwrap() = Some(HookReport {
        verdict: SessionStartVerdict {
            additions: vec![HookText {
                hook: "reopen".into(),
                origin: HookOrigin::User,
                text: "reopen context".into(),
            }],
        },
        failures: Vec::new(),
    });
    let reopened = r.harness.open_session(&id).await.unwrap();
    let end = reopened
        .prompt(UserInput::typed("second prompt"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn, "reopened turn ends cleanly");

    let seen = r.engine.seen();
    assert_eq!(seen.len(), 2, "cancelled request + reopened request");
    let prefix = seen[0]
        .body
        .strip_suffix(b"]}")
        .expect("request 1 ends with ]}");
    assert!(
        seen[1].body.starts_with(prefix),
        "request 2 must extend request 1 byte-for-byte"
    );
    let body0: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    let body1: serde_json::Value = serde_json::from_slice(&seen[1].body).unwrap();
    assert_eq!(
        body0["messages"][1], body1["messages"][1],
        "messages[1] must not coalesce the SessionStart(Continue) hook"
    );
    assert_eq!(
        body1["messages"][2],
        json!({"role": "assistant", "content": "partial answer"}),
        "CutEntry must close the cancelled partial answer as messages[2]"
    );
    let user2 = body1["messages"][3]["content"]
        .as_str()
        .expect("messages[3] string");
    assert!(
        user2.contains("reopen context") && user2.contains("second prompt"),
        "messages[3] carries SessionStart(Continue) addition and second prompt: {user2}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn the_end_of_a_session_says_whether_its_hooks_were_cut() {
    for (script, wanted) in [
        ("sleep 30", SessionEndVerdict::Cut),
        ("true", SessionEndVerdict::Ended),
        // WHY: it ends by itself, and the wait for its open output goes over the cancel.
        ("sleep 30 & sleep 0.8", SessionEndVerdict::Ended),
    ] {
        let spec = HookSpec::new(
            "slow".to_owned(),
            HookEvent::SessionEnd,
            None,
            vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()],
            DEFAULT_TIMEOUT,
            Vec::new(),
        )
        .unwrap();
        let hooks =
            CommandHooks::new(vec![spec], ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap();
        let r = rig().hooks(Arc::new(hooks)).build(Vec::new());
        let session = r.harness.new_session(SessionSpec::new()).await.unwrap();
        let cancel = CancellationToken::new();
        let ending = session.end_session(SessionEndReason::Exit, cancel.clone());
        tokio::pin!(ending);
        let in_time = tokio::time::timeout(std::time::Duration::from_secs(1), &mut ending).await;
        cancel.cancel();
        let (_, ended) = match in_time {
            Ok(ended) => ended,
            Err(_) => ending.await,
        };
        assert_eq!(ended.unwrap(), wanted, "{script}");
    }
}

struct CancelOnceStartHooks {
    cancel_next: Mutex<bool>,
    starts: Mutex<Vec<&'static str>>,
}

impl Hooks for CancelOnceStartHooks {
    fn has_hooks(&self, event: HookEvent) -> bool {
        event == HookEvent::SessionStart
    }

    fn session_start<'a>(
        &'a self,
        input: &'a SessionStartInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionStartVerdict>> {
        self.starts.lock().unwrap().push(input.source.name());
        let mut armed = self.cancel_next.lock().unwrap();
        if *armed {
            *armed = false;
            cancel.cancel();
        }
        Box::pin(std::future::ready(HookReport::default()))
    }
}

#[tokio::test]
async fn cancel_during_session_start_after_carry_cut_keeps_cut_idempotent() {
    let hooks = Arc::new(CancelOnceStartHooks {
        cancel_next: Mutex::new(false),
        starts: Mutex::new(Vec::new()),
    });
    let r = rig()
        .hooks(Arc::clone(&hooks) as Arc<dyn Hooks>)
        .build(vec![
            Step::hang(&["partial answer"]),
            Step::reply(&["after retry"]),
        ]);
    let session = r
        .harness
        .new_session(SessionSpec::new().system("sys"))
        .await
        .unwrap();
    let id = session.id();
    cancel_after(&session, "first prompt", 1).await;
    drop(session);

    *hooks.cancel_next.lock().unwrap() = true;
    let reopened = r.harness.open_session(&id).await.unwrap();
    let cancelled = reopened
        .prompt(UserInput::typed("interrupted"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        (cancelled.stop, cancelled.turns),
        (Stop::Cancelled, 0),
        "cancellation during SessionStart stops before sending"
    );
    assert_eq!(
        cancelled.lost,
        Some(Lost::Message),
        "the end says that the message is not in the session"
    );
    assert!(
        matches!(cancelled.last.body, EntryBody::Cut(_)),
        "CutEntry is already committed before SessionStart runs"
    );

    let end = reopened
        .prompt(UserInput::typed("third prompt"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn, "next prompt completes cleanly");
    assert_eq!(end.lost, None);
    assert_eq!(
        *hooks.starts.lock().unwrap(),
        ["new", "continue", "continue"],
        "a start hook that was stopped runs again with the next message"
    );

    let seen = r.engine.seen();
    assert_eq!(seen.len(), 2, "cancelled request + third prompt request");
    let prefix = seen[0]
        .body
        .strip_suffix(b"]}")
        .expect("request 1 ends with ]}");
    assert!(
        seen[1].body.starts_with(prefix),
        "request 2 extends request 1 byte-for-byte"
    );
    let body1: serde_json::Value = serde_json::from_slice(&seen[1].body).unwrap();
    assert_eq!(
        body1["messages"].as_array().map(Vec::len),
        Some(4),
        "CutEntry must not be duplicated: {}",
        body1["messages"]
    );
    assert_eq!(
        body1["messages"][2],
        json!({"role": "assistant", "content": "partial answer"}),
        "single CutEntry preserved across cancel and retry"
    );
}
