#![cfg(test)]

#[path = "common/disk.rs"]
#[expect(
    dead_code,
    reason = "the shared helpers' journal-lines writer is not used here"
)]
mod disk;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use disk::TempDir;
use ring::digest::{SHA256, digest};
use serde_json::Value;
use tongs_core::BoxFuture;
use tongs_core::engine::image_words::NO_IMAGE_WORDS;
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine as _, EngineError};
use tongs_core::entry::{EntryBody, HeadName, Kind};
use tongs_core::events::{CallOutcome, Event, EventStream};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{EntryId, RandomIds, SessionId};
use tongs_core::image::{BlobHash, ImageMedia, Unavailability};
use tongs_core::run::{
    Harness, HarnessConfig, Price, RunEnd, RunError, Session, SessionSpec, Stop, Toolset, UserInput,
};
use tongs_core::store::{BlobStore, DirStore, Holder, Put, Store, StoreError};
use tongs_core::tools::{AllowAll, LocalExecutor, SchemaSubset, ShellConfig, ShellEnv, Toolbox};
use tongs_core::workfolder::WorkFolder;
use tongs_fake::{
    Answer, FakeServer, ImageInput, Profile, PropsRoute, RecordedRequest, Reply, SeenImage,
    StatusCode, ToolCallReply,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const RED_SHA: &str = "43d63867d042774ecd99695af8b9cd3de38098727e5ebf8fed47e30a58b768fa";
const GREEN_SHA: &str = "3ddf87964da0212694a67596c6aef0b1c34727c8a4f419904a5768617a3b98d1";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture_path(name: &str) -> PathBuf {
    root().join("tests/fixtures/images").join(name)
}

fn work_in(dir: &Path) -> Res<WorkFolder> {
    let work = dir.join("work");
    fs::create_dir_all(&work)?;
    fs::copy(fixture_path("px_red_8x6.png"), work.join("red.png"))?;
    fs::copy(fixture_path("px_green_6x8.png"), work.join("green.png"))?;
    Ok(WorkFolder::new([work])?)
}

async fn serve(
    profile: Profile,
    images: ImageInput,
    replies: impl IntoIterator<Item = Reply>,
) -> Res<FakeServer> {
    Ok(FakeServer::builder(profile)
        .images(images)
        .replies(replies)
        .start()
        .await?)
}

struct Seats {
    vision: Option<bool>,
    blobs: Option<Arc<dyn BlobStore>>,
    reuse: Option<&'static str>,
}

async fn harness(
    dir: &Path,
    server: &FakeServer,
    holder: u8,
    seats: Seats,
) -> Res<(Harness, Arc<DirStore>)> {
    let store = Arc::new(DirStore::new(dir.join("sessions"), Holder::fixed(holder)));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let id = engine.id().clone();
    let tools = Toolset::new(
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY)?,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    )
    .shell(ShellConfig {
        env: ShellEnv::new(vec![("PATH", "/usr/bin:/bin")]),
        ..ShellConfig::default()
    });
    let mut config = HarnessConfig::new(
        Arc::clone(&store) as Arc<dyn Store>,
        Arc::new(RandomIds::new()?),
    )
    .engine(Arc::new(engine))
    .facts(id.clone(), EngineFacts::from_flags(seats.reuse, None)?)
    .tools(tools);
    if let Some(vision) = seats.vision {
        config = config.vision(id, vision);
    }
    if let Some(blobs) = seats.blobs {
        config = config.blob_store(blobs);
    }
    Ok((Harness::new(config)?, store))
}

async fn seeing(
    dir: &Path,
    server: &FakeServer,
    holder: u8,
    vision: Option<bool>,
) -> Res<(Harness, Arc<DirStore>)> {
    let store = Arc::new(DirStore::new(dir.join("sessions"), Holder::fixed(holder)));
    let blobs = Some(Arc::clone(&store) as Arc<dyn BlobStore>);
    harness(
        dir,
        server,
        holder,
        Seats {
            vision,
            blobs,
            reuse: None,
        },
    )
    .await
}

fn spec(work: WorkFolder) -> SessionSpec {
    SessionSpec::new()
        .system("You are terse.")
        .tools(["shell", "read"])
        .work(work)
}

fn read_call(id: &str, path: &str) -> ToolCallReply {
    ToolCallReply::new(id, "read", format!(r#"{{"path":"{path}"}}"#))
}

fn chats(server: &FakeServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/chat/completions"))
        .collect()
}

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

fn last_text(body: &str, role: &str) -> String {
    let all = messages(body);
    let message = all
        .iter()
        .rfind(|message| message["role"] == role)
        .unwrap_or_else(|| panic!("a {role} message in {body}"));
    if let Some(text) = message["content"].as_str() {
        return text.to_owned();
    }
    message["content"]
        .as_array()
        .unwrap_or_else(|| panic!("a content of text or parts in {message}"))
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn answer(end: &RunEnd) -> String {
    let EntryBody::Assistant(entry) = &end.last.body else {
        panic!("the run ended on {:?}, not on an answer", end.last.body);
    };
    entry.answer.text.clone()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .fold(String::new(), |mut out, byte| {
            write!(out, "{byte:02x}").unwrap();
            out
        })
}

fn session_dir(dir: &Path, session: SessionId) -> PathBuf {
    dir.join("sessions").join(session.to_string())
}

async fn ask(session: &Session, text: &str) -> Result<RunEnd, RunError> {
    session
        .prompt(UserInput::typed(text), CancellationToken::new())
        .await
}

#[tokio::test]
async fn a_picture_the_model_has_a_command_write_is_the_picture_it_sees_next() -> Res<()> {
    let fixture = fixture_path("px_red_8x6.png");
    let command = format!("cp '{}' shot.png", fixture.display());
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "shell",
                serde_json::json!({ "command": command }).to_string(),
            )),
            Reply::tool_call(read_call("c2", "shot.png")),
            Reply::EchoImages,
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let end = ask(&session, "Take a screenshot and tell me what is on it.").await?;
    assert_eq!(end.stop, Stop::EndTurn, "the run answers");
    let mut returned = Vec::new();
    let mut events = session.events();
    while let Some(event) = events.try_next() {
        if let Event::CallFinished {
            outcome: CallOutcome::Output { images, .. },
            ..
        } = event
        {
            returned.push(images);
        }
    }
    let sent = chats(&server);
    server.shutdown().await?;

    let [after_command, after_picture] = returned.as_slice() else {
        panic!("two calls finished with output: {returned:?}");
    };
    assert!(after_command.is_empty(), "the command returned no picture");
    assert_eq!(
        after_picture
            .iter()
            .map(|image| (image.media, image.width, image.height, image.bytes.get()))
            .collect::<Vec<_>>(),
        [(ImageMedia::Png, 8, 6, 74)],
        "the event of the read says what the person's screen shows of the picture, and no byte of it"
    );
    assert_eq!(sent.len(), 3, "the command, the read, the answer");
    let [after_shell, after_read] = [&sent[1], &sent[2]];
    assert!(
        after_shell.images.is_empty(),
        "the command's own result carries no picture"
    );
    assert_eq!(
        roles(&after_read.body),
        [
            "system",
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "user"
        ],
        "the picture rides in the user message after the read's tool message"
    );
    assert!(
        last_text(&after_read.body, "tool").starts_with("shot.png: png image, 8×6, 74 B;"),
        "{}",
        last_text(&after_read.body, "tool")
    );
    let wanted = fs::read(&fixture)?;
    let seen: Vec<String> = after_read.images.iter().map(SeenImage::sha256).collect();
    assert_eq!(seen, [hex(&wanted)], "the server decoded the file's bytes");
    assert_eq!(
        answer(&end),
        format!(
            "images: 1\nimage/png {} bytes sha256 {}",
            wanted.len(),
            hex(&wanted)
        ),
        "and said so, with the length and digest of the fixture as measured here"
    );
    assert_eq!(hex(&wanted), RED_SHA, "the fixture is the red one");
    Ok(())
}

#[tokio::test]
async fn the_viewer_and_the_list_read_the_lines_and_never_a_blob() -> Res<()> {
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::text("Red."),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let id = session.id();
    ask(&session, "Look at red.png.").await?;
    drop(session);
    server.shutdown().await?;
    let seen = |view: &tongs_core::tree::TreeView| {
        view.nodes()
            .iter()
            .map(|node| format!("{:?} {}", node.kind, node.label))
            .collect::<Vec<_>>()
    };
    let with_blobs = seen(&harness.view_session(&id).await?);
    let card = |listed: Vec<tongs_core::tree::Listed>| {
        let [one] = listed.as_slice() else {
            panic!("one session: {listed:?}");
        };
        format!("{:?}", one.card)
    };
    let listed_with = card(harness.sessions().await?);

    fs::remove_dir_all(session_dir(dir.path(), id).join("blobs"))?;
    let without = seen(&harness.view_session(&id).await?);
    assert_eq!(
        without, with_blobs,
        "the viewer reads the lines: a session whose blobs are gone shows the same nodes"
    );
    assert_eq!(
        card(harness.sessions().await?),
        listed_with,
        "so does the list's card"
    );
    let shown = format!("{without:?} {listed_with}");
    assert!(
        !shown.contains("iVBOR") && !shown.contains("data:image"),
        "no byte of a picture is in what they print: {shown}"
    );
    assert!(
        without.iter().any(|node| node.contains("Tool")),
        "and the read's own entry is there: {without:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_sight_of_a_session_is_what_the_config_says_and_nothing_else_the_fake_declares()
-> Res<()> {
    for (vision, want, shown) in [
        (Some(true), true, true),
        (Some(false), false, false),
        (None, false, false),
    ] {
        let server = serve(
            Profile::Bloomery,
            ImageInput::Read,
            [
                Reply::tool_call(read_call("c1", "red.png")),
                Reply::text("Done."),
            ],
        )
        .await?;
        let dir = TempDir::new();
        let (harness, _store) = seeing(dir.path(), &server, 1, vision).await?;
        let session = harness.new_session(spec(work_in(dir.path())?)).await?;
        assert_eq!(
            session.sight()?.sees().is_some(),
            want,
            "vision {vision:?} gives a session that sees: {want}"
        );
        ask(&session, "Look at red.png.").await?;
        let sent = chats(&server);
        server.shutdown().await?;
        let second = sent.get(1).expect("a request after the read");
        assert_eq!(
            !second.images.is_empty(),
            shown,
            "vision {vision:?}: the picture is sent only to an engine that sees"
        );
        let result = last_text(&second.body, "tool");
        match vision {
            Some(true) => assert!(result.starts_with("red.png: png image, 8×6"), "{result}"),
            Some(false) => assert!(
                result.starts_with("cannot_see: red.png is a png image, 8×6, 74 B;")
                    && result.contains("(vision false, configured)"),
                "{result}"
            ),
            None => assert!(
                result.starts_with("cannot_see: red.png")
                    && result.contains("set vision = true on it in the config file"),
                "an engine nothing says anything of is told how to say it sees: {result}"
            ),
        }
    }
    Ok(())
}

async fn serve_declaring(
    profile: Profile,
    route: PropsRoute,
    images: ImageInput,
    replies: impl IntoIterator<Item = Reply>,
) -> Res<FakeServer> {
    Ok(FakeServer::builder(profile)
        .props(route)
        .images(images)
        .replies(replies)
        .start()
        .await?)
}

#[tokio::test]
async fn what_a_server_declares_at_props_decides_whether_read_shows_a_picture() -> Res<()> {
    for profile in [Profile::Slot, Profile::Bloomery] {
        for (route, sees, result, sent) in [
            (PropsRoute::Sees, true, "red.png: png image, 8×6", true),
            (
                PropsRoute::NoImages,
                false,
                "cannot_see: red.png is a png image, 8×6, 74 B;",
                false,
            ),
            (PropsRoute::Silent, false, "cannot_see: red.png", false),
        ] {
            let server = serve_declaring(
                profile,
                route,
                ImageInput::Read,
                [
                    Reply::tool_call(read_call("c1", "red.png")),
                    Reply::text("Done."),
                ],
            )
            .await?;
            let dir = TempDir::new();
            let (harness, _store) = seeing(dir.path(), &server, 1, None).await?;
            let session = harness.new_session(spec(work_in(dir.path())?)).await?;
            assert_eq!(
                session.sight()?.sees().is_some(),
                sees,
                "{profile:?}, /props {route:?}: the sight is what the server declared"
            );
            ask(&session, "Look at red.png.").await?;
            let requests = chats(&server);
            server.shutdown().await?;
            let second = requests.get(1).expect("a request after the read");
            assert_eq!(
                !second.images.is_empty(),
                sent,
                "{profile:?}, /props {route:?}: a picture is sent only to a server that declared it takes them"
            );
            let text = last_text(&second.body, "tool");
            assert!(
                text.starts_with(result),
                "{profile:?}, /props {route:?}: {text}"
            );
            match route {
                PropsRoute::Sees => {}
                PropsRoute::NoImages => assert!(
                    text.contains("(vision false, declared by /props)"),
                    "the refusal says where the word came from: {text}"
                ),
                PropsRoute::Silent => assert!(
                    text.contains("set vision = true on it in the config file"),
                    "a server that declares nothing is told how to say it sees: {text}"
                ),
                PropsRoute::Absent => panic!("not in the list"),
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_declares_images_and_refuses_them_is_image_refused() -> Res<()> {
    let server = serve_declaring(
        Profile::Slot,
        PropsRoute::Sees,
        ImageInput::Refused,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::text("never sent"),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, None).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let refused = ask(&session, "Look at red.png.")
        .await
        .expect_err("the server declared sight and refused the picture");
    assert!(
        matches!(&refused, RunError::ImageRefused { .. }),
        "its own words say images are the cause: {refused}"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_host_with_nowhere_to_keep_an_image_gets_a_named_result_and_the_run_goes_on() -> Res<()> {
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::text("I could not see it."),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = harness(
        dir.path(),
        &server,
        1,
        Seats {
            vision: Some(true),
            blobs: None,
            reuse: None,
        },
    )
    .await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let end = ask(&session, "Look at red.png.").await?;
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "a read that cannot keep its picture is a tool result, not a failed run"
    );
    let sent = chats(&server);
    server.shutdown().await?;
    let second = sent.get(1).expect("the request after the read");
    assert!(second.images.is_empty(), "no image was sent");
    let result = last_text(&second.body, "tool");
    assert!(
        result.starts_with("no_blob_store: "),
        "named, so the model and the person read why: {result}"
    );
    assert!(
        !session_dir(dir.path(), session.id()).join("blobs").exists(),
        "and nothing was written for the picture"
    );
    Ok(())
}

#[tokio::test]
async fn the_twenty_first_picture_a_session_reads_is_sent_and_the_oldest_are_let_go_by_name()
-> Res<()> {
    let mut replies: Vec<Reply> = (0..21)
        .map(|n| Reply::tool_call(read_call(&format!("c{n}"), &format!("r{n}.png"))))
        .collect();
    replies.push(Reply::text("Enough."));
    let server = serve(Profile::Bloomery, ImageInput::Read, replies).await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    for n in 0..21 {
        fs::copy(
            fixture_path("px_red_8x6.png"),
            dir.path().join("work").join(format!("r{n}.png")),
        )?;
    }
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work)).await?;
    let end = ask(&session, "Read every picture.").await?;
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "the run answers: a refused read is a result"
    );
    let sent = chats(&server);
    server.shutdown().await?;
    assert_eq!(sent.len(), 22, "one request per read, and the answer's");
    let counts: Vec<usize> = sent.iter().map(|request| request.images.len()).collect();
    assert_eq!(
        counts,
        (0..=20).chain([10]).collect::<Vec<_>>(),
        "one more a read up to twenty, then the newest ten"
    );
    let last = sent.last().expect("the request after the last read");
    assert!(
        last_text(&last.body, "tool").starts_with("r20.png: png image"),
        "the twenty-first read is answered with its picture: {}",
        last_text(&last.body, "tool")
    );
    assert_eq!(
        last.body
            .matches("This image was let go to make room for newer ones")
            .count(),
        11,
        "each picture let go leaves a note where it was"
    );
    Ok(())
}

#[tokio::test]
async fn a_blob_swept_at_open_is_an_event_with_its_count_and_a_second_open_has_none() -> Res<()> {
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::text("Red."),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let work = || work_in(dir.path()).expect("the work folder");
    let session = harness.new_session(spec(work())).await?;
    let id = session.id();
    ask(&session, "Look at red.png.").await?;
    drop(session);
    drop(harness);
    server.shutdown().await?;

    let server = serve(Profile::Bloomery, ImageInput::Read, []).await?;
    let (harness, store_again) = seeing(dir.path(), &server, 2, Some(true)).await?;
    drop(store);
    let green = tongs_core::image::CheckedImage::check(
        fs::read(fixture_path("px_green_6x8.png"))?,
        &tongs_core::image::ImageLimits::default(),
    )?;
    assert_eq!(store_again.put_blob(&id, &green).await?, Put::Written);
    let session = harness.open_session_with(&id, work()).await?;
    let mut events = session.events();
    let mut seen = Vec::new();
    while let Some(event) = events.try_next() {
        if let Event::JournalRepaired {
            cut,
            calls,
            blobs_removed,
        } = event
        {
            seen.push((cut.get(), calls.len(), blobs_removed));
        }
    }
    assert_eq!(
        seen,
        [(0, 0, 1)],
        "one event: no line cut, no call answered, one blob removed"
    );
    assert!(
        !session_dir(dir.path(), id)
            .join("blobs")
            .join(GREEN_SHA)
            .exists(),
        "the orphan is gone"
    );
    drop(session);
    let session = harness.open_session_with(&id, work()).await?;
    let mut events = session.events();
    while let Some(event) = events.try_next() {
        assert!(
            !matches!(event, Event::JournalRepaired { .. }),
            "a second open has nothing to repair: {event:?}"
        );
    }
    server.shutdown().await?;
    Ok(())
}

struct Counting {
    inner: Arc<DirStore>,
    reads: Mutex<Vec<BlobHash>>,
}

impl Counting {
    fn reads_of(&self, sha: &str) -> usize {
        self.reads
            .lock()
            .unwrap()
            .iter()
            .filter(|hash| hash.to_string() == sha)
            .count()
    }
}

impl BlobStore for Counting {
    fn put_blob<'a>(
        &'a self,
        session: &'a SessionId,
        image: &'a tongs_core::image::CheckedImage,
    ) -> BoxFuture<'a, Result<Put, StoreError>> {
        self.inner.put_blob(session, image)
    }

    fn read_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            self.reads.lock().unwrap().push(hash);
            self.inner.read_blob(session, hash).await
        })
    }

    fn blobs<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<BlobHash>, StoreError>> {
        self.inner.blobs(session)
    }

    fn remove_blob<'a>(
        &'a self,
        session: &'a SessionId,
        hash: BlobHash,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.remove_blob(session, hash)
    }
}

async fn left_with_two_pictures(dir: &Path) -> Res<SessionId> {
    left_with_two_pictures_on(dir, "early").await
}

async fn left_with_two_pictures_on(dir: &Path, active: &str) -> Res<SessionId> {
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::text("Red."),
            Reply::tool_call(read_call("c2", "green.png")),
            Reply::text("Green."),
        ],
    )
    .await?;
    let (harness, _store) = seeing(dir, &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir)?)).await?;
    ask(&session, "Look at red.png.").await?;
    let user = session
        .tree()
        .await?
        .nodes()
        .iter()
        .find(|node| node.kind == Kind::User)
        .map(|node| node.id)
        .expect("the user entry");
    session.branch(user, HeadName::new("early")?).await?;
    ask(&session, "Look at green.png.").await?;
    if active != "early" {
        session.switch(&HeadName::new(active)?).await?;
    }
    let id = session.id();
    server.shutdown().await?;
    Ok(id)
}

#[tokio::test]
async fn a_session_reads_the_blobs_of_the_path_it_projects_once_each_and_not_the_others() -> Res<()>
{
    let dir = TempDir::new();
    let id = left_with_two_pictures(dir.path()).await?;
    let server = serve(Profile::Bloomery, ImageInput::Read, []).await?;
    let store = Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(2)));
    let counting = Arc::new(Counting {
        inner: Arc::clone(&store),
        reads: Mutex::new(Vec::new()),
    });
    let (harness, _) = harness(
        dir.path(),
        &server,
        2,
        Seats {
            vision: Some(true),
            blobs: Some(Arc::clone(&counting) as Arc<dyn BlobStore>),
            reuse: None,
        },
    )
    .await?;
    let session = harness.open_session_with(&id, work_in(dir.path())?).await?;
    assert_eq!(
        session.path_images()?.count,
        1,
        "the active head holds one picture"
    );
    assert_eq!(
        (counting.reads_of(GREEN_SHA), counting.reads_of(RED_SHA)),
        (1, 0),
        "opening reads the blob of the path it opens on, and not the other head's"
    );

    session.switch(&HeadName::main()).await?;
    assert_eq!(
        (counting.reads_of(GREEN_SHA), counting.reads_of(RED_SHA)),
        (1, 1),
        "switching to a head reads the blobs it newly needs"
    );
    session.switch(&HeadName::new("early")?).await?;
    session.switch(&HeadName::main()).await?;
    assert_eq!(
        (counting.reads_of(GREEN_SHA), counting.reads_of(RED_SHA)),
        (1, 1),
        "and a blob read and verified once in a process is not read again for the same session"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_lost_blob_of_another_head_does_not_touch_the_head_in_use_and_refuses_the_move_to_its_own()
-> Res<()> {
    let dir = TempDir::new();
    let id = left_with_two_pictures(dir.path()).await?;
    fs::remove_file(session_dir(dir.path(), id).join("blobs").join(RED_SHA))?;
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [Reply::EchoImages, Reply::EchoImages],
    )
    .await?;
    let (harness, _store) = seeing(dir.path(), &server, 2, Some(true)).await?;
    let session = harness.open_session_with(&id, work_in(dir.path())?).await?;
    let end = ask(&session, "And now?").await?;
    assert_eq!(
        answer(&end),
        format!(
            "images: 1\nimage/png {} bytes sha256 {GREEN_SHA}",
            fs::metadata(fixture_path("px_green_6x8.png"))?.len()
        ),
        "the head in use sends its own picture"
    );
    let journal = session_dir(dir.path(), id).join("journal.jsonl");
    let before = fs::read(&journal)?;
    let refused = session
        .switch(&HeadName::main())
        .await
        .expect_err("the path of `main` holds a picture that cannot be had");
    assert!(
        refused.to_string().starts_with("image_unavailable: entry ")
            && refused
                .to_string()
                .contains(&format!("image {RED_SHA} is missing")),
        "refused by name, saying which picture and why: {refused}"
    );
    assert_eq!(
        fs::read(&journal)?,
        before,
        "a head the build cannot send is not moved to, and nothing is written for the try"
    );
    let end = ask(&session, "Again?").await?;
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "the session is open still, on the head that works, and it sends"
    );
    assert_eq!(chats(&server).len(), 2, "the refused switch sent nothing");
    server.shutdown().await?;
    Ok(())
}

async fn left_with_red(dir: &Path) -> Res<(SessionId, EntryId)> {
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::text("Red."),
            Reply::text("You are welcome."),
        ],
    )
    .await?;
    let (harness, _store) = seeing(dir, &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir)?)).await?;
    ask(&session, "Look at red.png.").await?;
    ask(&session, "Thanks.").await?;
    let user = session
        .tree()
        .await?
        .nodes()
        .iter()
        .find(|node| node.kind == Kind::User)
        .map(|node| node.id)
        .expect("the user entry");
    let id = session.id();
    server.shutdown().await?;
    Ok((id, user))
}

#[tokio::test]
async fn a_session_with_a_picture_reopened_on_a_blind_engine_is_refused_before_anything_is_sent()
-> Res<()> {
    let dir = TempDir::new();
    let (id, before) = left_with_red(dir.path()).await?;
    let journal = session_dir(dir.path(), id).join("journal.jsonl");
    let before_bytes = fs::read(&journal)?;
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [Reply::text("Hello."), Reply::text("Hello.")],
    )
    .await?;
    let (harness, _store) = seeing(dir.path(), &server, 2, Some(false)).await?;
    let session = harness.open_session_with(&id, work_in(dir.path())?).await?;
    assert!(
        session.sight()?.sees().is_none(),
        "this engine takes no images"
    );

    let refused = ask(&session, "Again?")
        .await
        .expect_err("a path that holds a picture is not sent to an engine that takes none");
    let RunError::ImagesNeedSight { count, first, .. } = &refused else {
        panic!("images_need_sight, not {refused}");
    };
    assert_eq!(*count, 1, "one picture on the path");
    assert_ne!(
        *first, before,
        "the entry the picture joins at is named, past the user's"
    );
    assert!(
        refused
            .to_string()
            .starts_with("images_need_sight: the path holds 1 images; ")
            && refused.to_string().contains("(vision false, configured)")
            && refused.to_string().contains("branch before entry"),
        "{refused}"
    );
    assert_eq!(
        fs::read(&journal)?,
        before_bytes,
        "nothing was written for the refused prompt"
    );
    assert_eq!(chats(&server).len(), 0, "and nothing was sent");

    let compaction = session
        .compact(None, CancellationToken::new())
        .await
        .expect_err("a compaction request would carry the pictures too");
    assert!(
        matches!(compaction, RunError::ImagesNeedSight { .. }),
        "the rule is at the one place a request is built for an engine: {compaction}"
    );
    assert_eq!(chats(&server).len(), 0, "nothing was sent for it either");

    session.branch(before, HeadName::new("text")?).await?;
    let end = ask(&session, "Hello?").await?;
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "a branch from before the picture sends to the blind engine"
    );
    let sent = chats(&server);
    assert!(
        sent.last().is_some_and(|request| request.images.is_empty()),
        "with no image"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_believed_to_see_that_refuses_the_picture_is_image_refused_with_its_own_words()
-> Res<()> {
    for (profile, words) in [
        (
            Profile::Slot,
            "image input is not supported - hint: if this is unexpected, you may need to provide the mmproj",
        ),
        (
            Profile::Bloomery,
            "image input is not supported: this server reads text only",
        ),
    ] {
        let server = serve(
            profile,
            ImageInput::Refused,
            [
                Reply::tool_call(read_call("c1", "red.png")),
                Reply::text("never sent"),
            ],
        )
        .await?;
        let dir = TempDir::new();
        let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
        let session = harness.new_session(spec(work_in(dir.path())?)).await?;
        let refused = ask(&session, "Look at red.png.")
            .await
            .expect_err("the server refuses the request that carries the picture");
        let RunError::ImageRefused { error } = &refused else {
            panic!("image_refused, not {refused}");
        };
        assert_eq!(error.message, words, "the server's message, as it came");
        assert!(
            refused.to_string().starts_with("image_refused: ")
                && refused.to_string().ends_with(
                    "set vision = false on this engine, then /edit before the call that made them"
                ),
            "and the next step is named: {refused}"
        );
        assert_eq!(
            chats(&server).len(),
            2,
            "the refusal is the second request, and it is not retried"
        );
        assert_eq!(
            session
                .tree()
                .await?
                .nodes()
                .iter()
                .filter(|node| node.kind == Kind::Tool)
                .count(),
            1,
            "the session is open and holds the read's result"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_400_that_does_not_say_images_keeps_its_own_error_and_gains_one_hint() -> Res<()> {
    let words =
        "This model's maximum context length is 4096 tokens. However, you requested 5000 tokens.";
    let server = serve(
        Profile::Hosted,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::error(StatusCode::BAD_REQUEST, words),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let refused = ask(&session, "Look at red.png.")
        .await
        .expect_err("the server refuses the request that carries the picture");
    let RunError::EngineWithImages { error, images } = &refused else {
        panic!("the engine's own error with the hint, not {refused}");
    };
    assert!(
        matches!(
            error,
            EngineError::Http { status: 400, error: sent, .. } if sent.message == words
        ),
        "the server's error, as it came: {error:?}"
    );
    assert_eq!(*images, 1, "the request carried one picture");
    assert_eq!(
        refused.to_string(),
        format!(
            "{error}; hint: the request carried 1 image(s) — if this engine takes no images, set vision = false on it, then /edit before the call that made them"
        ),
        "its own text first, then one hint on the same line"
    );
    assert!(
        !refused.to_string().starts_with("image_refused"),
        "the error is not renamed: {refused}"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_400_whose_message_has_a_newline_gets_the_hint_on_its_own_line() -> Res<()> {
    let words = "the request was refused:\nmax_tokens must be below 4096";
    let server = serve(
        Profile::Hosted,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::error(StatusCode::BAD_REQUEST, words),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let refused = ask(&session, "Look at red.png.")
        .await
        .expect_err("the server refuses the request that carries the picture");
    let RunError::EngineWithImages { error, .. } = &refused else {
        panic!("the engine's own error with the hint, not {refused}");
    };
    let shown = refused.to_string();
    let lines: Vec<&str> = shown.lines().collect();
    assert_eq!(
        lines.len(),
        3,
        "the server's two lines, then the hint on a third: {shown:?}"
    );
    assert!(
        lines[1].contains("max_tokens must be below 4096") && !lines[1].contains("hint"),
        "the server's last line is as the server sent it, with the engine's own next step and nothing after: {shown:?}"
    );
    assert!(
        lines[2].starts_with("hint: the request carried 1 image(s)")
            && lines[2].ends_with("before the call that made them"),
        "the hint is a whole line of its own: {shown:?}"
    );
    let (name, rest) = lines[2].split_once(": ").expect("the hint line has a name");
    assert!(
        name == "hint" && rest.matches(" — ").count() == 1,
        "the hint line reads `hint: <what> — <next step>`: {}",
        lines[2]
    );
    assert_eq!(
        shown,
        format!(
            "{error}\nhint: the request carried 1 image(s) — if this engine takes no images, set vision = false on it, then /edit before the call that made them"
        ),
        "the engine's error as it came, a newline, the hint"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_500_in_the_words_of_no_image_input_is_image_refused_and_a_500_of_other_words_is_the_engines_failure()
-> Res<()> {
    let llama = NO_IMAGE_WORDS[0];
    let server = serve(
        Profile::Hosted,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::error(StatusCode::INTERNAL_SERVER_ERROR, llama.phrase),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let refused = ask(&session, "Look at red.png.")
        .await
        .expect_err("the server refuses the request that carries the picture");
    assert!(
        matches!(&refused, RunError::ImageRefused { error } if error.message == llama.phrase),
        "llama-server's 500 in its own words is image_refused: {refused}"
    );
    assert_eq!(
        chats(&server).len(),
        2,
        "the 500 is not retried: the refusal is the second request"
    );
    server.shutdown().await?;

    let other = "the model crashed while it read the request";
    let server = serve(
        Profile::Hosted,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::error(StatusCode::INTERNAL_SERVER_ERROR, other),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let failed = ask(&session, "Look at red.png.")
        .await
        .expect_err("the server fails the request that carries the picture");
    assert!(
        matches!(
            &failed,
            RunError::Engine(EngineError::Http { status: 500, error, .. }) if error.message == other
        ),
        "a 500 of other words is the engine's own failure, with no hint about pictures: {failed}"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_400_on_a_path_with_no_picture_is_the_engines_error_and_not_the_pictures() -> Res<()> {
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [Reply::error(StatusCode::BAD_REQUEST, "context too long")],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    let refused = ask(&session, "Hello.")
        .await
        .expect_err("the server refuses the request");
    assert!(
        matches!(refused, RunError::Engine(_)),
        "no picture was sent, so the refusal is not blamed on one: {refused}"
    );
    server.shutdown().await?;
    Ok(())
}

const REUSE: &str = "live-append:1";

async fn priced_one_by_one(session: &Session) -> Res<Vec<(EntryId, Price)>> {
    let view = session.tree().await?;
    let mut each = Vec::new();
    for node in view.nodes() {
        if let Some(price) = session.price(node.id).await? {
            each.push((node.id, price));
        }
    }
    Ok(each)
}

fn is_figure(price: &Price) -> bool {
    matches!(price, Price::Floor { .. } | Price::NoFloor { .. })
}

#[tokio::test]
async fn every_branch_point_after_a_picture_is_priced_as_a_price_alone_prices_it() -> Res<()> {
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::text("Red."),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let store = Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)));
    let blobs = Some(Arc::clone(&store) as Arc<dyn BlobStore>);
    let (harness, _) = harness(
        dir.path(),
        &server,
        1,
        Seats {
            vision: Some(true),
            blobs,
            reuse: Some(REUSE),
        },
    )
    .await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    ask(&session, "Look at red.png.").await?;
    server.shutdown().await?;

    let view = session.tree().await?;
    let prices = session.prices().await?;
    let kinds: Vec<Kind> = prices
        .iter()
        .filter_map(|(id, _)| view.tree().get(*id).map(|entry| entry.kind()))
        .collect();
    assert_eq!(
        kinds,
        [Kind::Header, Kind::User, Kind::Tool, Kind::Assistant],
        "the walk went on past the tool entry that released the picture: the answer after it is priced too"
    );
    assert_eq!(
        prices,
        priced_one_by_one(&session).await?,
        "and each entry has the price the single price gives it"
    );
    for (id, price) in prices.iter().skip(2) {
        assert!(
            is_figure(price),
            "{id} follows the picture and its request was sent and counted: a figure, not {price:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_branch_whose_picture_is_not_held_is_priced_by_name_and_the_head_in_use_by_figure()
-> Res<()> {
    other_head_priced_by_name("early").await
}

#[tokio::test]
async fn a_picture_not_held_under_the_later_branch_of_a_fork_is_priced_by_name_as_well() -> Res<()>
{
    other_head_priced_by_name("main").await
}

async fn other_head_priced_by_name(active: &str) -> Res<()> {
    let dir = TempDir::new();
    let id = left_with_two_pictures_on(dir.path(), active).await?;
    let server = serve(Profile::Bloomery, ImageInput::Read, []).await?;
    let store = Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(2)));
    let (harness, _) = harness(
        dir.path(),
        &server,
        2,
        Seats {
            vision: Some(true),
            blobs: Some(store as Arc<dyn BlobStore>),
            reuse: Some(REUSE),
        },
    )
    .await?;
    let session = harness.open_session_with(&id, work_in(dir.path())?).await?;
    server.shutdown().await?;

    let view = session.tree().await?;
    let tree = view.tree();
    let on_head: Vec<EntryId> = tree
        .head_path(view.active())
        .unwrap_or_default()
        .iter()
        .map(|entry| entry.id)
        .collect();
    let prices = session.prices().await?;
    assert_eq!(
        prices,
        priced_one_by_one(&session).await?,
        "the walk and the single price agree on every branch point, the other head's included"
    );
    let entries = tree.entries_all()?;
    let tool_of_other_head = entries
        .iter()
        .find(|entry| entry.kind() == Kind::Tool && !on_head.contains(&entry.id))
        .map(|entry| entry.id)
        .expect("the other head's tool entry, which names the picture that is not held");
    let mut below_the_picture = 0;
    for (entry, price) in &prices {
        let at = entries.iter().position(|e| e.id == *entry);
        let after_picture = at >= entries.iter().position(|e| e.id == tool_of_other_head)
            && !on_head.contains(entry);
        if after_picture {
            below_the_picture += 1;
            assert_eq!(
                price,
                &Price::ImageUnavailable {
                    entry: tool_of_other_head,
                    why: Unavailability::NotLoaded,
                },
                "{entry} is below a picture that was not read: named, with the entry that names it"
            );
        }
    }
    assert!(
        below_the_picture >= 2,
        "the tool entry and the answer after it are both named, not dropped: {prices:?}"
    );
    let tip = *on_head.last().expect("the head's tip");
    let price = prices
        .iter()
        .find_map(|(id, price)| (*id == tip).then_some(price))
        .expect("the head in use has a price at its tip, which the resume card reads");
    assert!(
        is_figure(price),
        "the head in use holds its picture, so its tip is a figure: {price:?}"
    );
    Ok(())
}

fn seed_pictures(dir: &Path, n: usize) -> Res<()> {
    for k in 0..n {
        fs::copy(
            fixture_path("px_red_8x6.png"),
            dir.join("work").join(format!("r{k}.png")),
        )?;
    }
    Ok(())
}

#[tokio::test]
async fn a_summary_and_a_compaction_after_pictures_were_let_go_send_and_reopen() -> Res<()> {
    let read = |n: usize| Reply::tool_call(read_call(&format!("c{n}"), &format!("r{n}.png")));
    let mut replies: Vec<Reply> = (0..15).map(read).collect();
    replies.push(Reply::text("Fifteen."));
    replies.extend((15..24).map(read));
    replies.extend([
        Reply::text("Nine more."),
        Reply::text(
            "Summary of the first turn: fifteen pictures were read, all of them red, and nothing else is open.",
        ),
        Reply::text("Here."),
        Reply::text("Still here."),
    ]);
    let server = serve(Profile::Bloomery, ImageInput::Read, replies).await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    seed_pictures(dir.path(), 24)?;
    for n in 0..24 {
        let mut png = fs::read(fixture_path("px_red_8x6.png"))?;
        let end = png.len() - 12;
        png.splice(end..end, text_chunk(n));
        fs::write(dir.path().join("work").join(format!("r{n}.png")), png)?;
    }
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work.clone())).await?;
    ask(&session, "Read fifteen.").await?;
    ask(&session, "Read nine more.").await?;
    let before = chats(&server).last().expect("a request").clone();
    assert_eq!(
        before.images.len(),
        13,
        "ten were kept at the twenty-first, and three came after"
    );
    session.compact(None, CancellationToken::new()).await?;
    let sent = chats(&server);
    let summary = sent.last().expect("the summary's request");
    assert_eq!(
        summary.images.len(),
        4,
        "eleven of the fifteen pictures of the first turn were let go, and stay so in the request that summarizes it"
    );
    let shared = raw_messages(&before.body)
        .iter()
        .zip(&raw_messages(&summary.body))
        .take_while(|(was, is)| was == is)
        .count();
    assert_eq!(
        shared + 1,
        raw_messages(&summary.body).len(),
        "the summary's request extends what the server already holds, but for its instruction"
    );
    ask(&session, "Go on.").await?;
    let after = chats(&server).last().expect("a request").clone();
    assert_eq!(
        after.images.len(),
        9,
        "the turn a compaction keeps has all its pictures"
    );
    let id = session.id();
    drop(session);
    drop(harness);
    let (harness, _store) = seeing(dir.path(), &server, 2, Some(true)).await?;
    let session = harness.open_session(&id).await?;
    ask(&session, "And now?").await?;
    let sent = chats(&server);
    server.shutdown().await?;
    every_request_extends_the_one_before(&sent[sent.len() - 2..], "a session opened again");
    Ok(())
}

#[tokio::test]
async fn a_compaction_of_a_reopened_session_takes_back_the_pictures_of_the_turn_it_keeps() -> Res<()>
{
    let read = |n: usize| Reply::tool_call(read_call(&format!("c{n}"), &format!("r{n}.png")));
    let mut replies: Vec<Reply> = (0..8).map(read).collect();
    replies.push(Reply::text("Eight."));
    replies.extend((8..22).map(read));
    replies.extend([
        Reply::text("Fourteen more."),
        Reply::text(
            "Summary of the first turn: eight pictures were read, all of them red, and nothing else is open.",
        ),
        Reply::text("Here."),
    ]);
    let server = serve(Profile::Bloomery, ImageInput::Read, replies).await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    for n in 0..22 {
        let mut png = fs::read(fixture_path("px_red_8x6.png"))?;
        let end = png.len() - 12;
        png.splice(end..end, text_chunk(n));
        fs::write(dir.path().join("work").join(format!("r{n}.png")), png)?;
    }
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work)).await?;
    ask(&session, "Read eight.").await?;
    ask(&session, "Read fourteen more.").await?;
    assert_eq!(
        chats(&server).last().expect("a request").images.len(),
        11,
        "ten at the twenty-first, and one more: three of the fourteen were let go"
    );
    let id = session.id();
    drop(session);
    drop(harness);
    let (harness, _store) = seeing(dir.path(), &server, 2, Some(true)).await?;
    let session = harness.open_session(&id).await?;
    session.compact(None, CancellationToken::new()).await?;
    ask(&session, "Go on.").await?;
    let sent = chats(&server);
    server.shutdown().await?;
    assert_eq!(
        sent.last().expect("a request").images.len(),
        14,
        "the turn that is kept fits, so its pictures are read from their files again and sent"
    );
    Ok(())
}

#[tokio::test]
async fn pictures_the_model_has_not_seen_are_never_let_go() -> Res<()> {
    let calls = (0..21).fold(Answer::default(), |answer, n| {
        answer.with_call(read_call(&format!("d{n}"), &format!("r{n}.png")))
    });
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c0", "green.png")),
            Reply::Answer(calls),
            Reply::text("Twenty."),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    seed_pictures(dir.path(), 21)?;
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work)).await?;
    let mut events = session.events();
    ask(&session, "Look.").await?;
    let mut let_go = Vec::new();
    while let Some(event) = events.try_next() {
        if let Event::ImagesLetGo { count, carried } = event {
            let_go.push((count, carried));
        }
    }
    assert_eq!(
        let_go,
        [(1, 20)],
        "the event counts the pictures of the calls that are answered, before all of them are"
    );
    let sent = chats(&server);
    server.shutdown().await?;
    let last = sent.last().expect("the last request");
    assert_eq!(
        last.images.len(),
        20,
        "the twenty of the one answer are sent, and the green one seen before them is let go"
    );
    assert_eq!(
        last_text(&last.body, "tool"),
        "too_many_images: 20 images you have not seen yet are waiting and one request carries at most 20, so the images this call returned were not kept — go on with the images you get now, then read these in your next answer"
    );
    Ok(())
}

fn let_go_of(events: &mut EventStream) -> Vec<(usize, usize)> {
    let mut let_go = Vec::new();
    while let Some(event) = events.try_next() {
        if let Event::ImagesLetGo { count, carried } = event {
            let_go.push((count, carried));
        }
    }
    let_go
}

#[tokio::test]
async fn a_compaction_whose_kept_pictures_are_lost_is_refused_by_name_before_a_summary_is_asked()
-> Res<()> {
    let read = |n: usize| Reply::tool_call(read_call(&format!("c{n}"), &format!("r{n}.png")));
    let mut replies: Vec<Reply> = (0..8).map(read).collect();
    replies.push(Reply::text("Eight."));
    replies.extend((8..22).map(read));
    replies.push(Reply::text("Fourteen more."));
    let server = serve(Profile::Bloomery, ImageInput::Read, replies).await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    seed_pictures(dir.path(), 22)?;
    let mut lost = fs::read(fixture_path("px_red_8x6.png"))?;
    let end = lost.len() - 12;
    lost.splice(end..end, text_chunk(8));
    fs::write(dir.path().join("work").join("r8.png"), &lost)?;
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work)).await?;
    ask(&session, "Read eight.").await?;
    ask(&session, "Read fourteen more.").await?;
    let asked = chats(&server).len();
    let id = session.id();
    drop(session);
    drop(harness);
    let name = hex(&lost);
    fs::remove_file(session_dir(dir.path(), id).join("blobs").join(&name))?;
    let (harness, _store) = seeing(dir.path(), &server, 2, Some(true)).await?;
    let session = harness.open_session(&id).await?;
    let refused = session
        .compact(None, CancellationToken::new())
        .await
        .expect_err("the turn it keeps holds a picture that cannot be had")
        .to_string();
    assert!(
        refused.starts_with("image_unavailable: entry ") && refused.contains(&name),
        "by name: {refused}"
    );
    assert_eq!(chats(&server).len(), asked, "no summary was asked for");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn one_answer_that_reads_five_pictures_lets_go_once() -> Res<()> {
    let mut replies: Vec<Reply> = (0..20)
        .map(|n| Reply::tool_call(read_call(&format!("c{n}"), &format!("r{n}.png"))))
        .collect();
    replies.push(Reply::Answer(
        (20..25).fold(Answer::default(), |answer, n| {
            answer.with_call(read_call(&format!("d{n}"), &format!("r{n}.png")))
        }),
    ));
    replies.push(Reply::text("Done."));
    let server = serve(Profile::Bloomery, ImageInput::Read, replies).await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    seed_pictures(dir.path(), 25)?;
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work)).await?;
    let mut events = session.events();
    ask(&session, "Look.").await?;
    let sent = chats(&server);
    server.shutdown().await?;
    assert_eq!(let_go_of(&mut events), [(15, 10)]);
    assert_eq!(sent.last().expect("a request").images.len(), 10);
    Ok(())
}

#[tokio::test]
async fn a_compaction_that_lets_go_of_pictures_of_the_turn_it_keeps_names_them() -> Res<()> {
    let read = |n: usize| Reply::tool_call(read_call(&format!("c{n}"), &format!("r{n}.png")));
    let mut replies: Vec<Reply> = (0..5).map(read).collect();
    replies.push(Reply::text("Five."));
    replies.extend((5..26).map(read));
    replies.extend([
        Reply::text("Twenty-one more."),
        Reply::text(
            "Summary of the first turn: five pictures were read, all of them red, and nothing else is open.",
        ),
        Reply::text("Here."),
    ]);
    let server = serve(Profile::Bloomery, ImageInput::Read, replies).await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    seed_pictures(dir.path(), 26)?;
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work)).await?;
    ask(&session, "Read five.").await?;
    ask(&session, "Read twenty-one more.").await?;
    let mut events = session.events();
    session.compact(None, CancellationToken::new()).await?;
    ask(&session, "Go on.").await?;
    let sent = chats(&server);
    server.shutdown().await?;
    let images = |back: usize| sent[sent.len() - back].images.len();
    assert_eq!((images(3), images(1)), (15, 10));
    assert_eq!(
        let_go_of(&mut events),
        [(11, 10), (5, 10)],
        "the break of the reads, and the one of the compaction"
    );
    Ok(())
}

#[tokio::test]
async fn entries_after_a_break_are_priced_as_a_price_alone_prices_them() -> Res<()> {
    let mut replies: Vec<Reply> = (0..22)
        .map(|n| Reply::tool_call(read_call(&format!("c{n}"), &format!("r{n}.png"))))
        .collect();
    replies.extend([Reply::text("Enough."), Reply::text("Early.")]);
    let server = serve(Profile::Bloomery, ImageInput::Read, replies).await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    seed_pictures(dir.path(), 22)?;
    let store = Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)));
    let (harness, _) = harness(
        dir.path(),
        &server,
        1,
        Seats {
            vision: Some(true),
            blobs: Some(store as Arc<dyn BlobStore>),
            reuse: Some(REUSE),
        },
    )
    .await?;
    let session = harness.new_session(spec(work)).await?;
    ask(&session, "Read every picture.").await?;
    let path = session.tree().await?.tree().path();
    let early = path
        .iter()
        .filter(|entry| entry.kind() == Kind::Tool)
        .nth(17)
        .expect("the eighteenth read")
        .id;
    session.branch(early, HeadName::new("early")?).await?;
    ask(&session, "Stop here.").await?;
    let listed = session.prices().await?;
    let alone = priced_one_by_one(&session).await?;
    server.shutdown().await?;
    assert_eq!(listed, alone);
    Ok(())
}

fn text_chunk(n: usize) -> Vec<u8> {
    let mut body = b"tEXt".to_vec();
    body.extend_from_slice(format!("n\0{n:03}").as_bytes());
    let mut crc = u32::MAX;
    for byte in &body {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    let mut chunk = u32::try_from(body.len() - 4)
        .expect("a short chunk")
        .to_be_bytes()
        .to_vec();
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&(!crc).to_be_bytes());
    chunk
}

fn raw_messages(body: &str) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Body<'a> {
        #[serde(borrow)]
        messages: Vec<&'a serde_json::value::RawValue>,
    }
    let parsed: Body<'_> = serde_json::from_str(body).expect("a request body with messages");
    parsed
        .messages
        .iter()
        .map(|raw| raw.get().to_owned())
        .collect()
}

fn every_request_extends_the_one_before(sent: &[RecordedRequest], what: &str) {
    for (at, pair) in sent.windows(2).enumerate() {
        let (earlier, later) = (raw_messages(&pair[0].body), raw_messages(&pair[1].body));
        assert!(
            later.len() >= earlier.len(),
            "{what}: request {} has {} messages, fewer than the {} of request {at}",
            at + 1,
            later.len(),
            earlier.len()
        );
        for (index, (was, is)) in earlier.iter().zip(&later).enumerate() {
            assert!(
                was == is,
                "{what}: message {index} of request {} is not the bytes message {index} of request {at} was ({} B and {} B)",
                at + 1,
                is.len(),
                was.len()
            );
        }
    }
}

#[tokio::test]
async fn across_three_turns_with_pictures_every_request_extends_the_one_before_byte_for_byte()
-> Res<()> {
    let server = serve(
        Profile::Bloomery,
        ImageInput::Read,
        [
            Reply::tool_call(read_call("c1", "red.png")),
            Reply::tool_call(read_call("c2", "green.png")),
            Reply::text("Both."),
            Reply::text("Still."),
            Reply::text("Again."),
        ],
    )
    .await?;
    let dir = TempDir::new();
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work_in(dir.path())?)).await?;
    ask(&session, "Look at red.png, then green.png.").await?;
    ask(&session, "And?").await?;
    ask(&session, "Once more?").await?;
    let sent = chats(&server);
    server.shutdown().await?;
    assert_eq!(
        sent.iter()
            .map(|request| request.images.len())
            .collect::<Vec<_>>(),
        [0, 1, 2, 2, 2],
        "the pictures each request carries: none, the red, then both for the rest of the turns"
    );
    every_request_extends_the_one_before(&sent, "three turns");
    Ok(())
}

#[tokio::test]
async fn across_thirty_one_reads_the_prefix_breaks_twice_and_each_break_is_an_event() -> Res<()> {
    let mut replies: Vec<Reply> = (0..32)
        .map(|n| Reply::tool_call(read_call(&format!("c{n}"), &format!("r{n}.png"))))
        .collect();
    replies.push(Reply::text("Enough."));
    let server = serve(Profile::Bloomery, ImageInput::Read, replies).await?;
    let dir = TempDir::new();
    let work = work_in(dir.path())?;
    seed_pictures(dir.path(), 32)?;
    let (harness, _store) = seeing(dir.path(), &server, 1, Some(true)).await?;
    let session = harness.new_session(spec(work)).await?;
    let mut events = session.events();
    ask(&session, "Read every picture.").await?;
    let sent = chats(&server);
    server.shutdown().await?;
    let mut let_go = Vec::new();
    while let Some(event) = events.try_next() {
        if let Event::ImagesLetGo { count, carried } = event {
            let_go.push((count, carried));
        }
    }
    assert_eq!(let_go, [(11, 10), (11, 10)], "two breaks, each named");
    assert_eq!(sent.len(), 33, "a request for each read, and the first");
    every_request_extends_the_one_before(&sent[..21], "up to twenty pictures");
    every_request_extends_the_one_before(&sent[21..32], "between the two breaks");
    let unlike = sent
        .windows(2)
        .filter(|pair| {
            raw_messages(&pair[0].body)
                .iter()
                .zip(&raw_messages(&pair[1].body))
                .any(|(was, is)| was != is)
        })
        .count();
    assert_eq!(unlike, 2, "and no other request moves the prefix");
    Ok(())
}
