//! Sessions with real journals for the chat's tests: a directory of their own, and a harness over it talking to the
//! fake server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{Engine as _, EngineId};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::RandomIds;
use tongs_core::run::{Harness, HarnessConfig, Toolset};
use tongs_core::store::DirStore;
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
            .facts(id.clone(), EngineFacts::from_flags(reuse, None).unwrap())
            .tools(tools),
    )
    .unwrap();
    (harness, store, id)
}
