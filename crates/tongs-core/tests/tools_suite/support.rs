//! Shared helpers of the `tools_*` test files: a temporary directory under cargo's own, a tool context over it, and
//! small wrappers that call a tool the way the loop does.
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

/// A named pipe at `at`, made by `mkfifo(1)`: `rustix` has no `mknodat` on Apple targets, where the suite runs too.
#[cfg(unix)]
pub(crate) fn make_pipe(at: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(at)
        .status()
        .expect("mkfifo runs");
    assert!(made.success(), "mkfifo made the pipe at {at:?}: {made}");
}

/// A directory that is removed when the value drops. Its name carries the test's name and the process id, so two test
/// binaries running at once never share one.
pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// A fresh, empty directory for `test`, with its symbolic links resolved.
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

    /// `rel` below this directory.
    pub(crate) fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }

    /// Writes `content` bytes at `rel`, creating folders above it.
    pub(crate) fn bytes(&self, rel: &str, content: &[u8]) -> PathBuf {
        let path = self.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create folders");
        }
        fs::write(&path, content).expect("write the file");
        path
    }

    /// Writes `content` to `rel`, creating folders above it.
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

    /// A symbolic link at `rel` pointing at `target`, written as given.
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

/// Awaits `future` for at most 30 s, so a call that is never ended fails its test and does not hang it.
pub(crate) async fn bounded<T>(what: &str, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(30), future)
        .await
        .unwrap_or_else(|elapsed| panic!("{what} did not finish within 30 s ({elapsed})"))
}

/// A short grace so tests that end a group do not wait the production two seconds.
pub(crate) const TEST_GRACE: Millis = Millis::new(300);

/// The `PATH` a command in a test gets: fixed, so the commands used (`sh`, `echo`, `sleep`, `cat`, `printf`, `head`) are
/// found the same way everywhere.
pub(crate) const TEST_PATH: &str = "/usr/bin:/bin";

pub(crate) fn shell_config(extra: &[(&str, &str)]) -> ShellConfig {
    let mut vars = vec![("PATH", TEST_PATH)];
    vars.extend_from_slice(extra);
    ShellConfig {
        env: ShellEnv::new(vars),
        ..ShellConfig::default()
    }
}

/// A context over `roots` with the default limits and a local executor.
pub(crate) fn cx_over(roots: &[&Path]) -> ToolCx {
    let work = WorkFolder::new(roots).expect("grant the roots");
    ToolCx::new(work, Arc::new(LocalExecutor::new(TEST_GRACE))).with_shell(shell_config(&[]))
}

/// A context over `work` as it is granted, with the default limits and a local executor.
pub(crate) fn cx_of(work: WorkFolder) -> ToolCx {
    ToolCx::new(work, Arc::new(LocalExecutor::new(TEST_GRACE))).with_shell(shell_config(&[]))
}

/// A context over `roots` with `shell` as its shell configuration and a local executor.
#[cfg(unix)]
pub(crate) fn cx_with(roots: &[&Path], shell: ShellConfig) -> ToolCx {
    let work = WorkFolder::new(roots).expect("grant the roots");
    ToolCx::new(work, Arc::new(LocalExecutor::new(TEST_GRACE))).with_shell(shell)
}

/// A toolbox over `roots` with every built-in tool, the default policy and `approver`.
pub(crate) fn toolbox_with(cx: ToolCx, approver: Arc<dyn Approver>) -> Toolbox {
    let registry =
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in tools register");
    Toolbox::new(
        registry,
        cx,
        ApprovalGate::new(approver, ApprovalPolicy::default()),
    )
}

/// A toolbox that allows everything.
pub(crate) fn toolbox(cx: ToolCx) -> Toolbox {
    toolbox_with(cx, Arc::new(AllowAll))
}

/// Calls `tool` with `args` and returns the text the model would read, success or error alike.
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
