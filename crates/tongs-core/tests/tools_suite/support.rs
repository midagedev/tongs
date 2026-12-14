#![cfg(test)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    AllowAll, ApprovalGate, ApprovalPolicy, Approver, LocalExecutor, Millis, SchemaSubset,
    ShellConfig, ShellEnv, ToolCx, ToolError, Toolbox,
};
use tongs_core::workfolder::WorkFolder;

#[cfg(unix)]
pub(crate) fn make_pipe(at: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(at)
        .status()
        .expect("mkfifo runs");
    assert!(made.success(), "mkfifo made the pipe at {at:?}: {made}");
}

pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(test: &str) -> Self {
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("{test}-{}", std::process::id()));
        fs::remove_dir_all(&raw).ok();
        fs::create_dir_all(&raw).expect("create the test directory");
        let path = fs::canonicalize(&raw).expect("resolve the test directory");
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }

    pub(crate) fn bytes(&self, rel: &str, content: &[u8]) -> PathBuf {
        let path = self.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create folders");
        }
        fs::write(&path, content).expect("write the file");
        path
    }

    pub(crate) fn file(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create folders");
        }
        fs::write(&path, content).expect("write a file");
        path
    }

    pub(crate) fn dir(&self, rel: &str) -> PathBuf {
        let path = self.join(rel);
        fs::create_dir_all(&path).expect("create a folder");
        path
    }

    #[cfg(unix)]
    pub(crate) fn link(&self, rel: &str, target: impl AsRef<Path>) {
        let path = self.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create folders");
        }
        std::os::unix::fs::symlink(target, path).expect("create a link");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.path).ok();
    }
}

pub(crate) async fn bounded<T>(what: &str, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(30), future)
        .await
        .unwrap_or_else(|elapsed| panic!("{what} did not finish within 30 s ({elapsed})"))
}

pub(crate) const TEST_GRACE: Millis = Millis::new(300);

pub(crate) const TEST_PATH: &str = "/usr/bin:/bin";

pub(crate) fn shell_config(extra: &[(&str, &str)]) -> ShellConfig {
    let mut vars = vec![("PATH", TEST_PATH)];
    vars.extend_from_slice(extra);
    ShellConfig {
        env: ShellEnv::new(vars),
        ..ShellConfig::default()
    }
}

pub(crate) fn cx_over(roots: &[&Path]) -> ToolCx {
    let work = WorkFolder::new(roots).expect("grant the roots");
    ToolCx::new(work, Arc::new(LocalExecutor::new(TEST_GRACE))).with_shell(shell_config(&[]))
}

pub(crate) fn cx_of(work: WorkFolder) -> ToolCx {
    ToolCx::new(work, Arc::new(LocalExecutor::new(TEST_GRACE))).with_shell(shell_config(&[]))
}

#[cfg(unix)]
pub(crate) fn cx_with(roots: &[&Path], shell: ShellConfig) -> ToolCx {
    let work = WorkFolder::new(roots).expect("grant the roots");
    ToolCx::new(work, Arc::new(LocalExecutor::new(TEST_GRACE))).with_shell(shell)
}

pub(crate) fn toolbox_with(cx: ToolCx, approver: Arc<dyn Approver>) -> Toolbox {
    let registry =
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in tools register");
    Toolbox::new(
        registry,
        cx,
        ApprovalGate::new(approver, ApprovalPolicy::default()),
    )
}

pub(crate) fn toolbox(cx: ToolCx) -> Toolbox {
    toolbox_with(cx, Arc::new(AllowAll))
}

pub(crate) async fn call(
    toolbox: &Toolbox,
    tool: &str,
    args: &serde_json::Value,
) -> Result<String, ToolError> {
    let cancel = CancellationToken::new();
    toolbox
        .execute(tool, &args.to_string(), &cancel)
        .await
        .map(|executed| executed.output.into_text())
}
