//! Sessions with real journals for the chat's tests: a directory of their own, and a harness over it talking to the
//! fake server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{Engine as _, EngineId};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::run::{Harness, HarnessConfig, Toolset};
use tongs_core::store::{DirStore, Holder, Store};
use tongs_core::tools::{AllowAll, LocalExecutor, SchemaSubset, Toolbox};
use tongs_fake::FakeServer;

/// A directory of its own under the system's temporary one, with a `work` folder, removed at the end.
pub(crate) struct Dir(pub(crate) PathBuf);

impl Dir {
    pub(crate) fn new(name: &str) -> Self {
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

/// A harness over the journals in `dir/sessions`, its tools allowed without asking, talking to `fake` under the reuse
/// fact `reuse` (none: every price is unknown); with its store and its engine's id.
pub(crate) async fn harness(
    dir: &Path,
    fake: &FakeServer,
    reuse: Option<&str>,
) -> (Harness, Arc<DirStore>, EngineId) {
    let store = Arc::new(DirStore::new(dir.join("sessions"), Holder::fixed(1)));
    let (harness, id) = harness_over(Arc::clone(&store), fake, reuse).await;
    (harness, store, id)
}

/// A harness over the journals in `dir/sessions` whose engine takes images (the file's `vision = true`) and whose blobs
/// lie beside the journals, held by `holder`: what a session that reads a picture needs.
pub(crate) async fn harness_seeing(dir: &Path, fake: &FakeServer, holder: u8) -> Harness {
    let store = Arc::new(DirStore::new(dir.join("sessions"), Holder::fixed(holder)));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&fake.url()).unwrap()))
        .await
        .unwrap();
    let id = engine.id().clone();
    let tools = Toolset::new(
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).unwrap(),
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    );
    Harness::new(
        HarnessConfig::new(
            Arc::clone(&store) as Arc<dyn Store>,
            Arc::new(RandomIds::new().unwrap()),
        )
        .engine(Arc::new(engine))
        .facts(id.clone(), EngineFacts::from_flags(None, None).unwrap())
        .vision(id, true)
        .tools(tools)
        .blob_store(store as _),
    )
    .unwrap()
}

/// A harness over `store`, as [`harness`] makes one over a directory: with a [`MemStore`](tongs_core::store::MemStore)
/// a session's lock is the handles alive and no descriptor, so a test that drops a session and opens it again at once
/// has no process another test starts in the way.
pub(crate) async fn harness_over(
    store: Arc<impl Store + 'static>,
    fake: &FakeServer,
    reuse: Option<&str>,
) -> (Harness, EngineId) {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&fake.url()).unwrap()))
        .await
        .unwrap();
    let id = engine.id().clone();
    let tools = Toolset::new(
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).unwrap(),
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    );
    let harness = Harness::new(
        HarnessConfig::new(store as _, Arc::new(RandomIds::new().unwrap()))
            .engine(Arc::new(engine))
            .facts(id.clone(), EngineFacts::from_flags(reuse, None).unwrap())
            .tools(tools),
    )
    .unwrap();
    (harness, id)
}

/// The journal `lines` of session `id`, stored in a directory of its own, and a harness over it: a session that no
/// `Session` has ever locked, so that the first `open_session` of it is the first lock there is. A session made through
/// a `Session` and dropped is locked until every copy of its lock's descriptor is closed, and a process another test of
/// this binary forks holds a copy from its fork to its exec: a test that reopens such a session at once can be refused
/// as locked, whatever the load. So a test that opens a stored session writes it here, never reopens one it made.
pub(crate) async fn stored(
    name: &str,
    fake: &FakeServer,
    reuse: Option<&str>,
    id: SessionId,
    lines: &[u8],
) -> (Dir, Harness, Arc<DirStore>) {
    let dir = Dir::new(name);
    let (harness, store, _engine) = harness(&dir.0, fake, reuse).await;
    store.create(&id, lines).await.unwrap();
    (dir, harness, store)
}
