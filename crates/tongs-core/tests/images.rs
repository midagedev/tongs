#![cfg(test)]
//! Images through the whole loop (the vision design §h, R1 tests 1, 2, 4 and 6): a harness with the OpenAI adapter, a
//! disk store and a tool that returns images, talking to the fake in bloomery's dialect, which refuses an image anywhere
//! but in a user message.
//!
//! - the second request of a run whose tool returned an image is `tests/golden/images/01.request.json`, byte for byte:
//!   the tool message is text, the image follows it as a user message, after the label the tool gave. A change to those
//!   bytes fails the comparison until the same change bumps `WireVersion`, adds a `PREFIX_MOVES` entry and re-records:
//!
//!   ```text
//!   TONGS_RECORD=1 cargo test -p tongs-core --test images
//!   ```
//!
//!   Re-recording is refused when `CI` is set;
//! - two calls of one turn that return an image each give one user message after both tool messages;
//! - a session read back from its files sends what it sent, and the digest it recorded is the chain over the bytes it
//!   sends now;
//! - a blob that is gone or damaged does not stop the session opening, nor a branch from before the image sending; the
//!   path that holds the image is refused by name and writes nothing.

#[path = "common/disk.rs"]
#[expect(
    dead_code,
    reason = "the shared helpers' journal-lines writer is not used here"
)]
mod disk;

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use disk::TempDir;
use ring::digest::{Context, SHA256};
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;
use tongs_core::BoxFuture;
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine as _};
use tongs_core::entry::HeadName;
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::image::{CheckedImage, ImageLimits, LabeledImage};
use tongs_core::run::{Harness, HarnessConfig, SessionSpec, Stop, Toolset, UserInput};
use tongs_core::store::{BlobStore as _, DirStore, Holder, Store};
use tongs_core::tools::{
    AllowAll, Effect, LocalExecutor, Plan, Registry, SchemaSubset, Tool, ToolCx, ToolError,
    ToolOutput, ToolSpec,
};
use tongs_fake::{Answer, FakeServer, Profile, RecordedRequest, Reply, SeenImage, ToolCallReply};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The red fixture's SHA-256, as `shasum -a 256` prints it.
const RED_SHA: &str = "43d63867d042774ecd99695af8b9cd3de38098727e5ebf8fed47e30a58b768fa";
/// The green fixture's SHA-256, as `shasum -a 256` prints it.
const GREEN_SHA: &str = "3ddf87964da0212694a67596c6aef0b1c34727c8a4f419904a5768617a3b98d1";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(name: &str) -> CheckedImage {
    let bytes = fs::read(root().join("tests/fixtures/images").join(name)).unwrap();
    CheckedImage::check(bytes, &ImageLimits::default()).unwrap()
}

/// A test-only tool: `snap` of `{"name":"red"}` or `{"name":"green"}` returns a line of text and that fixture, with a
/// label the tool wrote and nothing could derive from the image (`frame 1`); `{"name":"both"}` returns the red one and then
/// the green one, as a host's tool that takes several pictures a call would.
struct Snap {
    spec: ToolSpec,
}

impl Snap {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            spec: ToolSpec::new(
                "snap",
                "Takes a picture and returns it.",
                r#"{"type":"object","properties":{"name":{"type":"string"}},"required":["name"],"additionalProperties":false}"#,
            )
            .unwrap(),
        })
    }
}

#[derive(Deserialize)]
struct SnapArguments {
    name: String,
}

impl Tool for Snap {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Host {
                class: "snap".to_owned(),
            }],
        ))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let sees = cx
                .sight()
                .sees()
                .expect("these tests serve an engine the harness says takes images");
            let arguments: SnapArguments =
                serde_json::from_str(plan.arguments()).map_err(|error| {
                    ToolError::BadArguments {
                        tool: self.spec.name().to_string(),
                        detail: error.to_string(),
                    }
                })?;
            let pictures = match arguments.name.as_str() {
                "red" => vec![fixture("px_red_8x6.png")],
                "both" => vec![fixture("px_red_8x6.png"), fixture("px_green_6x8.png")],
                _ => vec![fixture("px_green_6x8.png")],
            };
            let shown = pictures
                .into_iter()
                .enumerate()
                .map(|(frame, image)| LabeledImage {
                    label: format!(
                        "Image returned by snap {}: png {}×{} (frame {})",
                        arguments.name,
                        image.width(),
                        image.height(),
                        frame + 1
                    ),
                    image,
                })
                .collect();
            Ok(ToolOutput::new(format!("snapped {}", arguments.name)).with_images(sees, shown))
        })
    }
}

fn call(id: &str, name: &str) -> ToolCallReply {
    ToolCallReply::new(id, "snap", format!(r#"{{"name":"{name}"}}"#))
}

/// A server in bloomery's dialect that answers `replies` in order.
async fn serve(replies: impl IntoIterator<Item = Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Bloomery)
        .replies(replies)
        .start()
        .await?)
}

/// A harness over the sessions in `dir`, with `snap` as its one tool and blobs beside the journals.
async fn harness(dir: &Path, server: &FakeServer, holder: u8) -> Res<(Harness, Arc<DirStore>)> {
    let store = Arc::new(DirStore::new(dir.join("sessions"), Holder::fixed(holder)));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let id = engine.id().clone();
    let mut registry = Registry::new(SchemaSubset::BLOOMERY);
    registry.register(Snap::new())?;
    let tools = Toolset::new(
        registry,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    );
    let harness = Harness::new(
        HarnessConfig::new(
            Arc::clone(&store) as Arc<dyn Store>,
            Arc::new(RandomIds::new()?),
        )
        .engine(Arc::new(engine))
        .facts(id.clone(), EngineFacts::from_flags(None, None)?)
        .vision(id, true)
        .tools(tools)
        .blob_store(Arc::clone(&store) as _),
    )?;
    Ok((harness, store))
}

fn spec() -> SessionSpec {
    SessionSpec::new().system("You are terse.").tools(["snap"])
}

/// The chat requests the server was sent, in order.
fn chats(server: &FakeServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/chat/completions"))
        .collect()
}

/// A request body's messages as JSON values.
fn messages(body: &str) -> Vec<Value> {
    let mut value: Value = serde_json::from_str(body).unwrap();
    serde_json::from_value(value["messages"].take())
        .expect("a request body with a list of messages")
}

fn roles(body: &str) -> Vec<String> {
    messages(body)
        .iter()
        .map(|message| message["role"].as_str().unwrap().to_owned())
        .collect()
}

/// The `type` of each part of a user message's content.
fn part_types(message: &Value) -> Vec<String> {
    message["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["type"].as_str().unwrap().to_owned())
        .collect()
}

/// The text of the last `tool` message of a request body.
fn last_tool_text(body: &str) -> String {
    messages(body)
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .and_then(|message| message["content"].as_str())
        .map(str::to_owned)
        .expect("a request whose last tool message has a text")
}

// ---- the golden ------------------------------------------------------------------------------------------------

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
    let path = root().join("tests/golden/images").join(name);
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
                "the request is not the recorded one: a change to the bytes sent needs a WireVersion bump, a PREFIX_MOVES entry and a re-record"
            );
        }
    }
}

#[tokio::test]
async fn a_tool_image_is_the_first_part_of_the_user_message_after_the_tool_message() -> Res<()> {
    let server = serve([
        Reply::tool_call(call("c1", "red")),
        Reply::text("It is red."),
    ])
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = harness(dir.path(), &server, 1).await?;
    let session = harness.new_session(spec()).await?;
    let end = session
        .prompt(
            UserInput::typed("What colour is it?"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(end.stop, Stop::EndTurn, "the run answers");
    let sent = chats(&server);
    server.shutdown().await?;

    assert_eq!(
        sent.len(),
        2,
        "one request for the call, one for the answer"
    );
    let [first, second] = sent.as_slice() else {
        panic!("two requests");
    };
    assert!(
        first.images.is_empty(),
        "the first request carries no image"
    );
    assert_eq!(
        roles(&second.body),
        ["system", "user", "assistant", "tool", "user"],
        "the second ends with the tool's message and then the user message that holds its image"
    );
    assert_eq!(
        second.status.as_u16(),
        200,
        "bloomery's dialect refuses an image in a tool message (`only user messages carry images`); this one is a user's"
    );
    let decoded: Vec<_> = second.images.iter().map(SeenImage::sha256).collect();
    assert_eq!(
        decoded,
        [RED_SHA],
        "the fake's own decoder reads back the fixture's bytes"
    );
    golden("01.request.json", &second.body);
    Ok(())
}

#[tokio::test]
async fn two_calls_of_one_turn_give_one_user_message_after_both_tool_messages() -> Res<()> {
    let server = serve([
        Reply::Answer(Answer::tool_call(call("c1", "red")).with_call(call("c2", "green"))),
        Reply::text("Red, then green."),
    ])
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = harness(dir.path(), &server, 1).await?;
    let session = harness.new_session(spec()).await?;
    session
        .prompt(UserInput::typed("Both, please."), CancellationToken::new())
        .await?;
    let sent = chats(&server);
    server.shutdown().await?;

    let second = sent.get(1).expect("a second request");
    assert_eq!(
        roles(&second.body),
        ["system", "user", "assistant", "tool", "tool", "user"],
        "both tool messages first, then the one user message: a call's own message is never split from the rest of its turn's"
    );
    let all = messages(&second.body);
    assert_eq!(
        part_types(all.last().unwrap()),
        ["text", "image_url", "text", "image_url"],
        "each image after the label its tool wrote"
    );
    let labels: Vec<&str> = all
        .last()
        .unwrap()
        .get("content")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect();
    assert_eq!(
        labels,
        [
            "Image returned by snap red: png 8×6 (frame 1)",
            "Image returned by snap green: png 6×8 (frame 1)"
        ],
        "in the order of the calls, as the tools wrote them"
    );
    let decoded: Vec<_> = second.images.iter().map(SeenImage::sha256).collect();
    assert_eq!(
        decoded,
        [RED_SHA, GREEN_SHA],
        "and the images in that order"
    );
    Ok(())
}

// ---- reopened ---------------------------------------------------------------------------------------------------

/// SHA-256 of the concatenated parts, with `ring` called directly.
fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut context = Context::new(&SHA256);
    for part in parts {
        context.update(part);
    }
    context.finish().as_ref().try_into().unwrap()
}

/// A body's header and message bytes, read back out of the body by a JSON reader that keeps raw slices.
#[derive(Deserialize)]
struct BodyParts<'a> {
    #[serde(borrow)]
    tools: Option<&'a RawValue>,
    #[serde(borrow)]
    messages: Vec<&'a RawValue>,
}

/// The chain over the first `count` messages of `body`, from scratch: `d₀` over the domain, version 1 and the header
/// (the body's tools, here); then each message's length and bytes.
fn chain(body: &str, count: usize) -> String {
    let parts: BodyParts<'_> = serde_json::from_str(body).unwrap();
    let mut header = String::new();
    if let Some(tools) = parts.tools {
        header.push_str("\"tools\":");
        header.push_str(tools.get());
    }
    let mut digest = sha256(&[b"tongs-wire", &1u32.to_be_bytes(), header.as_bytes()]);
    for message in parts.messages.iter().take(count) {
        let bytes = message.get().as_bytes();
        digest = sha256(&[&digest, &(bytes.len() as u64).to_be_bytes(), bytes]);
    }
    digest.iter().fold(String::new(), |mut hex, byte| {
        write!(hex, "{byte:02x}").unwrap();
        hex
    })
}

/// The `request` the journal's last `assistant` line recorded: its digest and its message count.
fn recorded_request(journal: &[u8]) -> (String, usize) {
    let last = journal
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .rfind(|line| line["kind"] == "assistant")
        .expect("an assistant line");
    (
        last["request"]["digest"].as_str().unwrap().to_owned(),
        usize::try_from(last["request"]["messages"].as_u64().unwrap()).unwrap(),
    )
}

fn session_dir(dir: &Path, session: SessionId) -> PathBuf {
    dir.join("sessions").join(session.to_string())
}

#[tokio::test]
async fn a_session_read_back_from_its_files_sends_what_it_sent_and_the_digest_it_recorded_holds()
-> Res<()> {
    let server = serve([
        Reply::tool_call(call("c1", "red")),
        Reply::text("It is red."),
        Reply::text("Still red."),
    ])
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = harness(dir.path(), &server, 1).await?;
    let session = harness.new_session(spec()).await?;
    let id = session.id();
    session
        .prompt(
            UserInput::typed("What colour is it?"),
            CancellationToken::new(),
        )
        .await?;
    drop(session);
    drop(harness);

    let folder = session_dir(dir.path(), id);
    let journal = fs::read(folder.join("journal.jsonl"))?;
    let blob = fs::read(folder.join("blobs").join(RED_SHA))?;
    assert_eq!(
        blob,
        fs::read(root().join("tests/fixtures/images/px_red_8x6.png"))?,
        "the blob is the fixture's file, under its SHA-256"
    );
    let journal_text = String::from_utf8(journal.clone())?;
    assert!(
        journal_text.contains("Image returned by snap red: png 8×6 (frame 1)")
            && !journal_text.contains("iVBOR"),
        "the journal holds the tool's own label and no image bytes"
    );

    // A new harness, as a new process would have: nothing of the first one is in it.
    let (harness, _store) = harness_again(dir.path(), &server).await?;
    let session = harness.open_session(&id).await?;
    assert_eq!(
        fs::read(folder.join("journal.jsonl"))?,
        journal,
        "opening a settled session writes no byte"
    );
    assert_eq!(
        fs::read(folder.join("blobs").join(RED_SHA))?,
        blob,
        "nor does it touch the blob"
    );
    session
        .prompt(UserInput::typed("And now?"), CancellationToken::new())
        .await?;
    let sent = chats(&server);
    server.shutdown().await?;

    assert_eq!(sent.len(), 3, "the request after the reopen is the third");
    let (digest, count) = recorded_request(&journal);
    let (second, third) = (&sent[1], &sent[2]);
    assert_eq!(
        chain(&third.body, count),
        digest,
        "the chain over the first {count} messages of the request sent after the reopen is the digest recorded when they were first sent: the label and the image came back byte for byte"
    );
    assert_eq!(
        third
            .images
            .iter()
            .map(SeenImage::sha256)
            .collect::<Vec<_>>(),
        [RED_SHA],
        "and the image the fake decodes is the same one"
    );
    assert_eq!(
        messages(&second.body),
        messages(&third.body)[..messages(&second.body).len()],
        "every message of the earlier request is in the later one as it was"
    );
    Ok(())
}

/// A second harness over `dir` for the same server: the holder differs, as a process's does.
async fn harness_again(dir: &Path, server: &FakeServer) -> Res<(Harness, Arc<DirStore>)> {
    harness(dir, server, 2).await
}

// ---- an image that cannot be had --------------------------------------------------------------------------------

/// A session in `dir` that ran one turn with an image, closed; the entry a branch can start from before the image, and
/// the journal as it was left.
async fn left_with_image(
    dir: &Path,
    server: &FakeServer,
) -> Res<(SessionId, tongs_core::ids::EntryId)> {
    let (harness, _store) = harness(dir, server, 1).await?;
    let session = harness.new_session(spec()).await?;
    session
        .prompt(
            UserInput::typed("What colour is it?"),
            CancellationToken::new(),
        )
        .await?;
    let before = session
        .tree()
        .await?
        .nodes()
        .iter()
        .find(|node| node.kind == tongs_core::entry::Kind::User)
        .map(|node| node.id)
        .expect("the user entry");
    Ok((session.id(), before))
}

/// What a damaged or lost blob does, for a way of breaking `blob`'s file: the session opens, the path with the image
/// is refused by name before anything is written, and a branch from before the image sends.
async fn unavailable(break_blob: impl FnOnce(&Path), name: &str) -> Res<()> {
    let server = serve([
        Reply::tool_call(call("c1", "red")),
        Reply::text("It is red."),
        Reply::text("Hello."),
    ])
    .await?;
    let dir = TempDir::new();
    let (id, before_image) = left_with_image(dir.path(), &server).await?;
    let folder = session_dir(dir.path(), id);
    break_blob(&folder.join("blobs").join(RED_SHA));
    let journal = fs::read(folder.join("journal.jsonl"))?;

    let (harness, _store) = harness_again(dir.path(), &server).await?;
    let session = harness
        .open_session(&id)
        .await
        .expect("a session whose blob is gone or damaged still opens");
    let refused = session
        .prompt(UserInput::typed("Again?"), CancellationToken::new())
        .await
        .expect_err("a path that holds an image that cannot be had is not sent");
    let text = refused.to_string();
    assert!(
        text.starts_with("image_unavailable: entry ")
            && text.contains(&format!("image {RED_SHA} is {name}")),
        "refused by name, saying which image and why: {text}"
    );
    assert_eq!(
        fs::read(folder.join("journal.jsonl"))?,
        journal,
        "and nothing was written for the refused prompt: not the input, not a policy"
    );
    assert_eq!(chats(&server).len(), 2, "nothing was sent for it either");

    session
        .branch(before_image, HeadName::new("early")?)
        .await?;
    session
        .prompt(UserInput::typed("Hello?"), CancellationToken::new())
        .await?;
    let sent = chats(&server);
    server.shutdown().await?;
    let last = sent.last().expect("a request from the branch");
    assert_eq!(sent.len(), 3, "the branch's prompt is the third request");
    assert!(
        last.images.is_empty() && last.status.as_u16() == 200,
        "the branch from before the image sends, with no image in it"
    );
    Ok(())
}

#[tokio::test]
async fn a_missing_blob_refuses_its_path_by_name_and_an_earlier_branch_still_sends() -> Res<()> {
    unavailable(
        |blob| fs::remove_file(blob).expect("remove the blob"),
        "missing",
    )
    .await
}

#[tokio::test]
async fn a_flipped_blob_refuses_its_path_by_name_and_an_earlier_branch_still_sends() -> Res<()> {
    unavailable(
        |blob| {
            let mut bytes = fs::read(blob).expect("read the blob");
            bytes[30] ^= 1;
            fs::write(blob, bytes).expect("write the blob");
        },
        "damaged",
    )
    .await
}

#[tokio::test]
async fn a_blob_no_line_names_is_gone_after_the_session_is_opened() -> Res<()> {
    let server = serve([
        Reply::tool_call(call("c1", "red")),
        Reply::text("It is red."),
    ])
    .await?;
    let dir = TempDir::new();
    let (id, _) = left_with_image(dir.path(), &server).await?;
    // The crash between a blob and the line that names it: the green blob is there, no line names it.
    let (harness, store) = harness_again(dir.path(), &server).await?;
    store.put_blob(&id, &fixture("px_green_6x8.png")).await?;
    let orphan = session_dir(dir.path(), id).join("blobs").join(GREEN_SHA);
    assert!(orphan.exists(), "the orphan is written");
    let _session = harness.open_session(&id).await?;
    assert!(!orphan.exists(), "opening the session removes it");
    assert!(
        session_dir(dir.path(), id)
            .join("blobs")
            .join(RED_SHA)
            .exists(),
        "and keeps the blob a line names"
    );
    server.shutdown().await?;
    Ok(())
}

/// The review's M1. A host's tool may return several pictures in one call (`ToolOutput::with_images` takes a list). Each
/// picture's room is judged against the images of the request's path, and the call's own pictures are on no path until
/// its `tool` entry is appended, so two pictures that each fit would both be kept, past the bound, unless the call is
/// judged as a whole before its first blob is written (`keep_images`). Nineteen pictures are on the path (the green one,
/// under nineteen names: the same call twice in a run is blocked) and the call returns two: it is refused whole, the
/// request after it carries nineteen, and the session wrote no blob for the call (the red one, which was the first of
/// the two, has none).
#[tokio::test]
async fn a_call_whose_pictures_do_not_fit_together_is_refused_whole_and_writes_no_blob() -> Res<()>
{
    let mut replies: Vec<Reply> = (0..19)
        .map(|n| Reply::tool_call(call(&format!("c{n}"), &format!("green{n}"))))
        .collect();
    replies.push(Reply::tool_call(call("c19", "both")));
    replies.push(Reply::text("Enough."));
    let server = serve(replies).await?;
    let dir = TempDir::new();
    let (harness, store) = harness(dir.path(), &server, 1).await?;
    let session = harness.new_session(spec()).await?;
    session
        .prompt(UserInput::typed("Take twenty."), CancellationToken::new())
        .await?;
    let sent = chats(&server);
    server.shutdown().await?;

    assert_eq!(
        sent.len(),
        21,
        "nineteen calls and the call of two, each answered, and then the end: one request for each"
    );
    let last = sent.last().expect("the last request");
    assert!(
        last_tool_text(&last.body).starts_with(
            "too_many_images: the request already carries 19 images and one request carries at most 20, so the images this call returned were not kept"
        ),
        "the call is answered by name, with the count that was over: {}",
        last_tool_text(&last.body)
    );
    assert_eq!(
        last.images.len(),
        19,
        "the request after it carries the nineteen of the path, and neither of the call's two"
    );
    assert_eq!(
        store.blobs(&session.id()).await?,
        [fixture("px_green_6x8.png").sha256()],
        "one blob: the green one the nineteen name; the call's red picture was never written"
    );
    Ok(())
}
