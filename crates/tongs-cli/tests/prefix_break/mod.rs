#![cfg(test)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tongs_core::engine::Engine as _;
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::entry::HeadName;
use tongs_core::facts::{
    Echo as CoreEcho, EngineFacts, Fact, PastReasoning as CorePastReasoning, PositiveTokens,
    ReuseModel as CoreReuseModel, Tenancy,
};
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::run::{Harness, HarnessConfig};
use tongs_core::store::{DirStore, FactStore as _, Holder, Store};
use tongs_core::units::Tokens as CoreTokens;
use tongs_fake::{
    Answer, CountsMode, Echo, FakeServer, PastReasoning, Profile, RecordedRequest, Reply,
    ReuseModel, Tokens,
};

use super::common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};
use super::m0_fixture::CHAT;

const OK: i32 = 0;

struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir_all(tmp.path().join("work"))?;
        Ok(Self { tmp })
    }

    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }

    fn state(&self) -> PathBuf {
        self.tmp.path().join("state")
    }

    fn write_config(&self, name: &str, value: &Value) -> Res<PathBuf> {
        let path = self.tmp.path().join(name);
        fs::write(&path, value.to_string())?;
        Ok(path)
    }

    async fn run(&self, config: &Path, flags: &[&str], prompt: &str) -> Res<Ran> {
        let state = self.state().display().to_string();
        let config_s = config.display().to_string();
        let mut words = vec!["run", "--state-dir", &state, "--config", &config_s];
        words.extend_from_slice(flags);
        words.push(prompt);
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
}

fn chat_requests(server: &FakeServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path == CHAT)
        .collect()
}

fn events_of(stdout: &str, name: &str) -> Res<Vec<Value>> {
    let mut out = Vec::new();
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let value: Value = serde_json::from_str(line)?;
        if value["event"] == name {
            out.push(value);
        }
    }
    Ok(out)
}

fn turn_ended_events(stdout: &str) -> Res<Vec<Value>> {
    events_of(stdout, "turn_ended")
}

fn session_id_of(stdout: &str) -> Res<SessionId> {
    let sessions = events_of(stdout, "session")?;
    let raw = sessions
        .first()
        .and_then(|ev| ev["session"].as_str())
        .ok_or("missing session event in --json output")?;
    Ok(raw.parse()?)
}

async fn branch_at_root(rig: &Rig, url: &str, id: &SessionId, head: &str) -> Res<()> {
    let endpoint = Endpoint::parse(url)?;
    let engine = OpenAi::connect(OpenAiConfig::new(endpoint)).await?;
    let store: Arc<dyn Store> = Arc::new(DirStore::new(
        rig.state().join("sessions"),
        Holder::fixed(1),
    ));
    let harness = Harness::new(
        HarnessConfig::new(store, Arc::new(RandomIds::new()?)).engine(Arc::new(engine)),
    )?;
    let session = harness.open_session(id).await?;
    let root = session
        .tree()
        .await?
        .nodes()
        .first()
        .ok_or("session tree must contain a root header node")?
        .id;
    session.branch(root, HeadName::new(head)?).await?;
    drop(session);
    Ok(())
}

fn engine_config(rig: &Rig, name: &str, url: &str, compact_at: Option<u32>) -> Res<PathBuf> {
    let context = if compact_at.is_some() { 1000 } else { 100_000 };
    let mut engine = json!({
        "endpoint": url,
        "reuse": "live-append:1",
        "exclusive": true,
        "context": context,
    });
    if let Some(at) = compact_at {
        engine["compact_at"] = json!(at);
    }
    rig.write_config(
        name,
        &json!({
            "default": "e",
            "engines": { "e": engine }
        }),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_then_reopen_names_first_diverged_item_and_compaction() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::builder(Profile::Bloomery)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .replies(vec![
            Reply::text("First."),
            Reply::text("Second."),
            Reply::text("Summary of earlier talk: two turns were answered and nothing is open."),
            Reply::text("Third."),
            Reply::text("Fourth."),
            Reply::text("Summary of later talk: four turns were answered and nothing is open."),
            Reply::text("Fifth."),
        ])
        .start()
        .await?;
    let cfg_compact = engine_config(&rig, "compact.json", &server.url(), Some(1))?;
    let cfg_plain = engine_config(&rig, "plain.json", &server.url(), None)?;

    let r1 = rig.run(&cfg_compact, &["--json"], "one").await?;
    assert_eq!(r1.code, Some(OK), "turn 1: {}", r1.stderr);
    let r2 = rig.run(&cfg_compact, &["--json", "-c"], "two").await?;
    assert_eq!(r2.code, Some(OK), "turn 2: {}", r2.stderr);
    assert_eq!(
        events_of(&r2.stdout, "compacted")?.len(),
        1,
        "turn 2 must persist compaction before exiting so turn 3 reopens a compacted journal via -c"
    );

    let r3 = rig.run(&cfg_plain, &["--json", "-c"], "three").await?;
    assert_eq!(
        r3.code,
        Some(OK),
        "turn 3 (-c reopen after compaction): {}",
        r3.stderr
    );
    assert!(
        events_of(&r3.stdout, "compacted")?.is_empty(),
        "turn 3 runs without auto-compaction so Projection::open's last_compaction drives the diagnosis"
    );

    let chats = chat_requests(&server);
    assert_eq!(
        chats.len(),
        4,
        "expected turn1 + turn2 + compact summary + turn3 (-c)"
    );
    let before = super::messages_of(&chats[1].body)?;
    let after = super::messages_of(&chats[3].body)?;
    let expected_index = before
        .iter()
        .zip(&after)
        .position(|(left, right)| left != right)
        .expect("post-compaction messages must diverge from pre-compaction messages");
    let expected_bytes: usize = after[..expected_index].iter().map(String::len).sum();

    let turns = turn_ended_events(&r3.stdout)?;
    assert_eq!(turns.len(), 1, "one turn_ended event: {turns:?}");
    let brk = &turns[0]["cache_break"];
    assert_eq!(brk["side"], "client_moved", "{brk}");
    assert_eq!(brk["kind"], "item_diverged", "{brk}");
    assert_eq!(
        brk["index"],
        json!(expected_index),
        "must name the exact first diverged item: {brk}"
    );
    assert_eq!(brk["role"], "user", "{brk}");
    assert_eq!(
        brk["matched_bytes"],
        json!(expected_bytes),
        "matched_bytes must equal the identical prefix before index {expected_index}: {brk}"
    );
    assert_eq!(brk["why"], "compaction", "{brk}");

    let r4 = rig.run(&cfg_compact, &["--json", "-c"], "four").await?;
    assert_eq!(r4.code, Some(OK), "turn 4 (compact again): {}", r4.stderr);
    assert_eq!(events_of(&r4.stdout, "compacted")?.len(), 1);
    let r5 = rig.run(&cfg_plain, &["-c"], "five").await?;
    assert_eq!(r5.code, Some(OK), "turn 5 (human stderr -c): {}", r5.stderr);
    assert!(
        r5.stderr.contains("prefix_break: message ") && r5.stderr.contains("(compaction)"),
        "human stderr after -c reopen must print one concise compaction line:\n{}",
        r5.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn branched_turn_names_first_diverged_item_and_branched() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::builder(Profile::Bloomery)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .replies(vec![
            Reply::text("First answer."),
            Reply::text("Second answer on branch."),
            Reply::text("Third answer on human branch."),
        ])
        .start()
        .await?;
    let cfg = rig.write_config(
        "branch.json",
        &json!({
            "default": "e",
            "engines": {
                "e": {
                    "endpoint": server.url(),
                    "reuse": "live-append:1",
                    "exclusive": true
                }
            }
        }),
    )?;

    let r1 = rig
        .run(&cfg, &["--json"], "first question on the main branch")
        .await?;
    assert_eq!(r1.code, Some(OK), "turn 1: {}", r1.stderr);
    let id = session_id_of(&r1.stdout)?;
    let id_str = id.to_string();
    branch_at_root(&rig, &server.url(), &id, "other").await?;

    let r2 = rig
        .run(
            &cfg,
            &["--json", "--session", &id_str],
            "different question on the new branch",
        )
        .await?;
    assert_eq!(r2.code, Some(OK), "turn 2 (branched): {}", r2.stderr);

    let chats = chat_requests(&server);
    assert_eq!(chats.len(), 2, "turn 1 + branched turn 2");
    let before = super::messages_of(&chats[0].body)?;
    let after = super::messages_of(&chats[1].body)?;
    let expected_index = before
        .iter()
        .zip(&after)
        .position(|(left, right)| left != right)
        .expect("branched request must diverge from main branch request");
    let expected_bytes: usize = after[..expected_index].iter().map(String::len).sum();

    let turns = turn_ended_events(&r2.stdout)?;
    assert_eq!(turns.len(), 1, "{turns:?}");
    let brk = &turns[0]["cache_break"];
    assert_eq!(brk["side"], "client_moved", "{brk}");
    assert_eq!(brk["kind"], "item_diverged", "{brk}");
    assert_eq!(brk["index"], json!(expected_index), "{brk}");
    assert_eq!(brk["role"], "user", "{brk}");
    assert_eq!(brk["matched_bytes"], json!(expected_bytes), "{brk}");
    assert_eq!(brk["why"], "branched", "{brk}");

    branch_at_root(&rig, &server.url(), &id, "human").await?;
    let r3 = rig
        .run(
            &cfg,
            &["--session", &id_str],
            "third question on human branch",
        )
        .await?;
    assert_eq!(r3.code, Some(OK), "turn 3 (human stderr): {}", r3.stderr);
    assert!(
        r3.stderr.contains("prefix_break: message ") && r3.stderr.contains("(branched)"),
        "human stderr after branch must name (branched):\n{}",
        r3.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn effort_flip_names_reasoning_effort_when_cache_drops() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::builder(Profile::Bloomery)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .replies(vec![
            Reply::text("First."),
            Reply::text("Second."),
            Reply::text("Third."),
        ])
        .start()
        .await?;
    let cfg = rig.write_config(
        "effort.json",
        &json!({
            "default": "e",
            "engines": {
                "e": {
                    "endpoint": server.url(),
                    "reuse": "live-append:1",
                    "exclusive": true,
                    "effort_field": "reasoning_effort",
                    "effort_levels": ["low", "high"]
                }
            }
        }),
    )?;

    let r1 = rig
        .run(&cfg, &["--json", "--effort", "low"], "first")
        .await?;
    assert_eq!(r1.code, Some(OK), "turn 1: {}", r1.stderr);

    server.displace();
    let r2 = rig
        .run(&cfg, &["--json", "-c", "--effort", "high"], "second")
        .await?;
    assert_eq!(r2.code, Some(OK), "turn 2: {}", r2.stderr);
    let turns = turn_ended_events(&r2.stdout)?;
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(
        turns[0]["cache_break"],
        json!({
            "side": "client_moved",
            "kind": "top_field_changed",
            "field": "reasoning_effort",
        }),
        "effort flip that drops cache must name reasoning_effort: {}",
        turns[0]
    );

    server.displace();
    let r3 = rig.run(&cfg, &["-c", "--effort", "low"], "third").await?;
    assert_eq!(r3.code, Some(OK), "turn 3: {}", r3.stderr);
    assert!(
        r3.stderr
            .contains("prefix_break: request field reasoning_effort changed"),
        "human stderr must name reasoning_effort:\n{}",
        r3.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn identical_prefix_and_low_cached_names_server() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::builder(Profile::Bloomery)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .replies(vec![
            Reply::text("First."),
            Reply::text("Second."),
            Reply::text("Third."),
        ])
        .start()
        .await?;
    let cfg = rig.write_config(
        "plain.json",
        &json!({
            "default": "e",
            "engines": {
                "e": {
                    "endpoint": server.url(),
                    "reuse": "live-append:1",
                    "exclusive": true
                }
            }
        }),
    )?;

    let r1 = rig.run(&cfg, &["--json"], "first").await?;
    assert_eq!(r1.code, Some(OK), "turn 1: {}", r1.stderr);
    server.displace();
    let r2 = rig.run(&cfg, &["--json", "-c"], "second").await?;
    assert_eq!(r2.code, Some(OK), "turn 2: {}", r2.stderr);
    let turns = turn_ended_events(&r2.stdout)?;
    assert_eq!(turns.len(), 1, "{turns:?}");
    let brk = &turns[0]["cache_break"];
    assert_eq!(brk["side"], "server_dropped", "{brk}");
    assert_eq!(brk["cause"], json!({"kind": "unexplained"}), "{brk}");
    assert!(
        brk["matched_items"].as_u64().is_some_and(|n| n >= 3),
        "must count system + user1 + assistant1: {brk}"
    );
    assert!(
        brk["matched_bytes"].as_u64().is_some_and(|n| n > 0),
        "must report matched bytes: {brk}"
    );

    server.displace();
    let r3 = rig.run(&cfg, &["-c"], "third").await?;
    assert_eq!(r3.code, Some(OK), "turn 3: {}", r3.stderr);
    assert!(
        r3.stderr
            .contains("prefix_break: request prefix identical through ")
            && r3.stderr.contains("reread happened on the server"),
        "human stderr must report server-side reread:\n{}",
        r3.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn identical_prefix_with_past_reasoning_dropped_fact_names_strip() -> Res<()> {
    let rig_strip = Rig::new()?;
    let strip_server = FakeServer::builder(Profile::Bloomery)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .echo(Echo {
            short_by: Tokens::new(0),
            past_reasoning: PastReasoning::Dropped,
        })
        .replies(vec![
            Reply::Answer(
                Answer::text("First.")
                    .with_reasoning("thinking deeply about the first user turn before answering"),
            ),
            Reply::Answer(
                Answer::text("Second.")
                    .with_reasoning("thinking deeply about the second user turn before answering"),
            ),
            Reply::text("Third."),
        ])
        .start()
        .await?;
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&strip_server.url())?)).await?;
    let store = DirStore::new(rig_strip.state().join("sessions"), Holder::fixed(1));
    let slack = PositiveTokens::new(CoreTokens::new(1)).expect("non-zero slack");
    let facts = EngineFacts {
        reuse: Some(Fact::probed(
            CoreReuseModel::LiveAppend { slack },
            2,
            "fake",
        )),
        echo: Fact::probed(
            CoreEcho {
                short_by: CoreTokens::new(0),
                past_reasoning: CorePastReasoning::Dropped,
            },
            2,
            "fake",
        ),
        tenancy: Fact::configured(Tenancy::Exclusive),
        prefill: None,
        budget: None,
    };
    store.write_facts(engine.id(), &facts).await?;
    let strip_cfg = rig_strip.write_config(
        "strip.json",
        &json!({
            "default": "e",
            "engines": {
                "e": {
                    "endpoint": strip_server.url(),
                    "exclusive": true
                }
            }
        }),
    )?;

    let s1 = rig_strip.run(&strip_cfg, &["--json"], "first").await?;
    assert_eq!(s1.code, Some(OK), "strip turn 1: {}", s1.stderr);
    strip_server.displace();
    let s2 = rig_strip
        .run(&strip_cfg, &["--json", "-c"], "second")
        .await?;
    assert_eq!(s2.code, Some(OK), "strip turn 2: {}", s2.stderr);
    let strip_turns = turn_ended_events(&s2.stdout)?;
    assert_eq!(strip_turns.len(), 1, "{strip_turns:?}");
    let strip_brk = &strip_turns[0]["cache_break"];
    assert_eq!(strip_brk["side"], "server_dropped", "{strip_brk}");
    assert_eq!(
        strip_brk["cause"],
        json!({
            "kind": "template_reasoning_strip",
            "last_assistant_index": 2,
        }),
        "with PastReasoning::Dropped fact and low cached count, names the template reasoning strip at message 2: {strip_brk}"
    );

    strip_server.displace();
    let s3 = rig_strip.run(&strip_cfg, &["-c"], "third").await?;
    assert_eq!(s3.code, Some(OK), "strip turn 3: {}", s3.stderr);
    assert!(
        s3.stderr
            .contains("prefix_break: request prefix identical through ")
            && s3
                .stderr
                .contains("server template drops past reasoning (last at message 4)"),
        "human stderr must name the template reasoning strip:\n{}",
        s3.stderr
    );
    strip_server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn met_turn_emits_nothing_and_keeps_json_line_without_cache_break() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::builder(Profile::Bloomery)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .replies(vec![
            Reply::text("First."),
            Reply::text("Second."),
            Reply::text("Third."),
        ])
        .start()
        .await?;
    let cfg = rig.write_config(
        "met.json",
        &json!({
            "default": "e",
            "engines": {
                "e": {
                    "endpoint": server.url(),
                    "reuse": "live-append:1",
                    "exclusive": true
                }
            }
        }),
    )?;

    let r1 = rig.run(&cfg, &["--json"], "first").await?;
    assert_eq!(r1.code, Some(OK), "turn 1: {}", r1.stderr);
    let r2 = rig.run(&cfg, &["--json", "-c"], "second").await?;
    assert_eq!(r2.code, Some(OK), "turn 2: {}", r2.stderr);
    let turns = turn_ended_events(&r2.stdout)?;
    assert_eq!(turns.len(), 1, "{turns:?}");
    let obj = turns[0]
        .as_object()
        .expect("turn_ended event must be a JSON object");
    assert!(
        obj["verdict"].get("met").is_some(),
        "turn 2 must meet the reuse floor: {}",
        turns[0]
    );
    assert!(
        !obj.contains_key("cache_break"),
        "a met turn must omit cache_break completely: {}",
        turns[0]
    );
    assert!(
        !r2.stdout.contains("cache_break") && !r2.stderr.contains("prefix_break"),
        "a met turn must emit no break in stdout or stderr\nstdout: {}\nstderr: {}",
        r2.stdout,
        r2.stderr
    );

    let r3 = rig.run(&cfg, &["-c"], "third").await?;
    assert_eq!(r3.code, Some(OK), "turn 3: {}", r3.stderr);
    assert!(
        !r3.stderr.contains("prefix_break"),
        "a met turn in human mode must emit no prefix_break line:\n{}",
        r3.stderr
    );
    server.shutdown().await?;
    Ok(())
}
