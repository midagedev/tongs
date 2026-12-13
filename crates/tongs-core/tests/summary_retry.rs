#![cfg(test)]
//! The summary request and its second ask, byte for byte (design §8, "The second ask"): a session that lists a tool is
//! asked for a summary, answers with a call, and is asked once more. The two request bodies the server read are
//! `tests/golden/compaction/01.request.json` (the first ask) and `02.request.json` (the second):
//!
//! - the first ask is what an ordinary request's bytes are, with the instruction for its last message: nothing about it
//!   changed with the second ask's rule;
//! - the second ask is the first with one line after the instruction and `"tool_choice":"none"` among the request's own
//!   fields, and not a byte else, so the server's cache of the first holds.
//!
//! A change to those bytes fails the comparison. The goldens are request bodies, outside the digest (design §3.2), so
//! no wire version moves with them, and a re-record is:
//!
//! ```text
//! TONGS_RECORD=1 cargo test -p tongs-core --test summary_retry
//! ```
//!
//! Re-recording is refused when `CI` is set.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use tongs_core::BoxFuture;
use tongs_core::compaction::INSTRUCTION;
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine as _};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::RandomIds;
use tongs_core::run::{Harness, HarnessConfig, SessionSpec, Stop, Toolset, UserInput};
use tongs_core::store::{MemStore, Store};
use tongs_core::tools::{
    AllowAll, Effect, LocalExecutor, Plan, Registry, SchemaSubset, Tool, ToolCx, ToolError,
    ToolOutput, ToolSpec,
};
use tongs_fake::{FakeServer, Profile, RecordedRequest, Reply, ToolCallReply};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The line the second ask appends after a call (`compaction::AGAIN_CALLED`, private there).
const ASK_AGAIN_CALLED: &str = "Answer with the summary as text; call no tool.";

/// A summary a request can be answered with.
const SUMMARY: &str =
    "The user asked about alpha, beta and gamma, and each was answered in one word.";

/// A test-only tool the summary request lists and the model calls in vain: it is never run.
struct Look {
    spec: ToolSpec,
}

impl Look {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            spec: ToolSpec::new(
                "look",
                "Looks at a thing.",
                r#"{"type":"object","properties":{"what":{"type":"string"}},"required":["what"],"additionalProperties":false}"#,
            )
            .unwrap(),
        })
    }
}

impl Tool for Look {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Host {
                class: "look".to_owned(),
            }],
        ))
    }

    fn run<'a>(
        &'a self,
        _plan: Plan,
        _cx: &'a ToolCx,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move { Ok(ToolOutput::new("a thing".to_owned())) })
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A server in bloomery's dialect that answers `replies` in order.
async fn serve(replies: impl IntoIterator<Item = Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Bloomery)
        .replies(replies)
        .start()
        .await?)
}

/// A harness over a memory store, with `look` as its one tool.
async fn harness(server: &FakeServer) -> Res<Harness> {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let id = engine.id().clone();
    let mut registry = Registry::new(SchemaSubset::BLOOMERY);
    registry.register(Look::new())?;
    let tools = Toolset::new(
        registry,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    );
    Ok(Harness::new(
        HarnessConfig::new(
            Arc::new(MemStore::new()) as Arc<dyn Store>,
            Arc::new(RandomIds::new()?),
        )
        .engine(Arc::new(engine))
        .facts(id, EngineFacts::from_flags(None, None)?)
        .tools(tools),
    )?)
}

/// The chat requests the server was sent, in order.
fn chats(server: &FakeServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/chat/completions"))
        .collect()
}

/// Whether the environment variable `name` is set to something. This and nothing else here reads the environment.
#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place this test reads the environment"
)]
fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// Compares `body` with the golden file `name`, or writes it when `TONGS_RECORD` is set (refused when `CI` is).
fn golden(name: &str, body: &str) {
    let path = root().join("tests/golden/compaction").join(name);
    match (flag("TONGS_RECORD"), flag("CI")) {
        (true, true) => panic!(
            "record_in_ci: TONGS_RECORD=1 and CI are both set — re-record on a machine of your own, where CI is not set, and commit the goldens"
        ),
        (true, false) => {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, body).unwrap();
        }
        (false, _) => {
            let want = fs::read_to_string(&path).unwrap_or_else(|error| {
                panic!(
                    "the golden {} is not there ({error}); the body sent was:\n{body}",
                    path.display()
                )
            });
            assert_eq!(
                body, want,
                "the request is not the recorded one: a change to the bytes a summary request sends is a named break (design §8)"
            );
        }
    }
}

/// The body's messages.
fn messages(body: &str) -> Vec<Value> {
    let mut value: Value = serde_json::from_str(body).unwrap();
    serde_json::from_value(value["messages"].take()).expect("a body with a list of messages")
}

#[tokio::test]
async fn the_second_ask_after_a_call_is_the_first_with_one_line_and_tool_choice_none() -> Res<()> {
    let server = serve([
        Reply::text("alpha is one."),
        Reply::text("beta is two."),
        Reply::text("gamma is three."),
        // The summary request is answered with a call to the one tool it lists.
        Reply::tool_call(ToolCallReply::new("c1", "look", r#"{"what":"alpha"}"#)),
        Reply::text(SUMMARY),
    ])
    .await?;
    let harness = harness(&server).await?;
    let session = harness
        .new_session(SessionSpec::new().system("You are terse.").tools(["look"]))
        .await?;
    for text in ["<q1> alpha", "<q2> beta", "<q3> gamma"] {
        let end = session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await?;
        assert_eq!(end.stop, Stop::EndTurn, "{text}: the turn is answered");
    }
    let end = session.compact(None, CancellationToken::new()).await?;
    assert_eq!(
        end.stop,
        Stop::Compacted,
        "the second ask's answer is the summary"
    );
    let sent = chats(&server);
    server.shutdown().await?;
    assert_eq!(
        sent.len(),
        5,
        "three turns, the summary request and the second ask"
    );
    let (ordinary, first, second) = match sent.as_slice() {
        [_, _, third, first, second] => (&third.body, &first.body, &second.body),
        other => panic!("five requests, got {}", other.len()),
    };

    golden("01.request.json", first);
    golden("02.request.json", second);

    // The relation the two goldens hold, stated: everything but the request's last message and its one new field is the
    // first ask's own.
    let (first_messages, second_messages) = (messages(first), messages(second));
    let (last_first, before_first) = first_messages.split_last().expect("messages");
    let (last_second, before_second) = second_messages.split_last().expect("messages");
    assert_eq!(
        before_second, before_first,
        "the messages before the instruction are the first ask's, byte for byte: the cache of the first holds"
    );
    assert_eq!(
        last_first["content"], INSTRUCTION,
        "the first ask's last message"
    );
    assert_eq!(
        last_second["content"],
        format!("{INSTRUCTION}\n{ASK_AGAIN_CALLED}"),
        "the second ask's last message is the instruction and one line"
    );
    let mut first_value: Value = serde_json::from_str(first)?;
    let second_value: Value = serde_json::from_str(second)?;
    assert!(
        first_value.get("tool_choice").is_none() && first_value.get("tools").is_some(),
        "the first ask lists the tool and sends no tool_choice, as every request of the session does"
    );
    first_value["tool_choice"] = Value::String("none".to_owned());
    first_value["messages"] = second_value["messages"].clone();
    assert_eq!(
        first_value, second_value,
        "the second ask is the first with tool_choice none and the longer last message, and nothing else"
    );
    assert!(
        !ordinary.contains("tool_choice"),
        "an ordinary request of the session sends no tool_choice: the rule is the summary's second ask's alone"
    );
    Ok(())
}
