use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::sync::Arc;

use super::check::Session as Checks;
use super::seam::{Bytes, Millis};
use super::shell::{Executor, Jobs, NoExecutor, SandboxState};
use super::stop::{StopChecks, Unpaid};
use crate::ids::SessionId;
use crate::sight::Sight;
use crate::units::{Tokens, UnixMillis};
use crate::workfolder::WorkFolder;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellEnv(BTreeMap<String, String>);

impl ShellEnv {
    #[must_use]
    pub fn new<I, K, V>(vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Self(crate::sort::sorted_map(
            vars.into_iter().map(|(k, v)| (k.into(), v.into())),
        ))
    }

    pub fn vars(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct HeldEnv(Arc<[(OsString, OsString)]>);

impl HeldEnv {
    #[must_use]
    pub fn new<I, K, V>(vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        Self(
            vars.into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }

    pub fn vars(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_os_str(), value.as_os_str()))
    }
}

impl fmt::Debug for HeldEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PersonEnv {
    #[default]
    Process,
    Held(HeldEnv),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellConfig {
    pub env: ShellEnv,
    pub person_env: PersonEnv,
    pub default_timeout: Millis,
    pub max_timeout: Millis,
    pub output_cap: Bytes,
    pub sandbox: SandboxState,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self::under(SandboxState::default())
    }
}

impl ShellConfig {
    pub const DEFAULT_TIMEOUT: Millis = DEFAULT_SHELL_TIMEOUT;

    pub const MAX_TIMEOUT: Millis = MAX_SHELL_TIMEOUT;

    #[must_use]
    pub fn under(sandbox: SandboxState) -> Self {
        Self {
            env: ShellEnv::default(),
            person_env: PersonEnv::default(),
            default_timeout: DEFAULT_SHELL_TIMEOUT,
            max_timeout: MAX_SHELL_TIMEOUT,
            output_cap: DEFAULT_SHELL_OUTPUT,
            sandbox,
        }
    }
}

// PIN(2026-12-09): design values, design §7.5 ("the host's default; a default pinned in code"): a build or a test run
// fits in two minutes, a model that needs more asks for it and is told the limit; 30 KB of output is about 8k tokens
// at 4 bytes a token [d]. The two times also bound a stop check's command (design §7.10), which is a `shell` call's.
pub(super) const DEFAULT_SHELL_TIMEOUT: Millis = Millis::new(120_000);
pub(super) const MAX_SHELL_TIMEOUT: Millis = Millis::new(600_000);
const DEFAULT_SHELL_OUTPUT: Bytes = Bytes::new(30_000);

// PIN(2026-12-21): design values [d]. One tool result may take an eighth of the context window, and a token is 4 bytes
// (design §15.1), so a 16,384-token window caps a result at 8,192 bytes; from 61,440 tokens up the 30,000-byte caps stand.
const RESULT_WINDOW_SHARE: u64 = 8;
const BYTES_PER_TOKEN: u64 = 4;

#[must_use]
fn capped_to_window(cap: Bytes, window: Option<Tokens>) -> Bytes {
    match window {
        Some(window) => cap.min(Bytes::new(
            (window.get() / RESULT_WINDOW_SHARE).saturating_mul(BYTES_PER_TOKEN),
        )),
        None => cap,
    }
}

// PIN(2026-12-11): design value. Counting a line costs one regex match, which the search pays anyway for a line that does
// not match; the bound only ends a walk early for a pattern that matches nearly every line of a large tree.
const GREP_COUNT: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLimits {
    pub read_bytes: Bytes,
    pub read_lines: usize,
    pub file_bytes: Bytes,
    pub write_bytes: Bytes,
    pub list_entries: usize,
    pub grep_matches: usize,
    pub grep_count: usize,
    pub grep_line_bytes: Bytes,
    pub grep_file_bytes: Bytes,
}

impl Default for FileLimits {
    fn default() -> Self {
        Self {
            read_bytes: Bytes::new(30_000),
            read_lines: 2_000,
            file_bytes: Bytes::new(8 * 1024 * 1024),
            write_bytes: Bytes::new(1024 * 1024),
            list_entries: 200,
            grep_matches: 100,
            grep_count: GREP_COUNT,
            grep_line_bytes: Bytes::new(300),
            grep_file_bytes: Bytes::new(4 * 1024 * 1024),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallSite {
    pub session: SessionId,
    pub turn: u32,
    pub at: UnixMillis,
    pub earlier: u32,
}

#[derive(Clone)]
pub struct ToolCx {
    work: WorkFolder,
    executor: Arc<dyn Executor>,
    files: FileLimits,
    shell: ShellConfig,
    sight: Sight,
    site: Option<CallSite>,
    stop: StopChecks,
    unpaid: Arc<Unpaid>,
    checks: Arc<Checks>,
    jobs: Arc<Jobs>,
}

impl ToolCx {
    #[must_use]
    pub fn new(work: WorkFolder, executor: Arc<dyn Executor>) -> Self {
        Self {
            work,
            executor,
            files: FileLimits::default(),
            shell: ShellConfig::default(),
            sight: Sight::Unknown,
            site: None,
            stop: StopChecks::default(),
            unpaid: Arc::new(Unpaid::default()),
            checks: Arc::new(Checks::default()),
            jobs: Arc::new(Jobs::default()),
        }
    }

    #[must_use]
    pub fn without_executor(work: WorkFolder) -> Self {
        Self::new(work, Arc::new(NoExecutor))
    }

    #[must_use]
    pub fn at(&self, site: CallSite) -> Self {
        Self {
            site: Some(site),
            ..self.clone()
        }
    }

    #[must_use]
    pub const fn site(&self) -> Option<CallSite> {
        self.site
    }

    #[must_use]
    pub fn with_sight(mut self, sight: Sight) -> Self {
        self.sight = sight;
        self
    }

    #[must_use]
    pub fn with_window(mut self, window: Option<Tokens>) -> Self {
        self.files.read_bytes = capped_to_window(self.files.read_bytes, window);
        self.shell.output_cap = capped_to_window(self.shell.output_cap, window);
        self
    }

    #[must_use]
    pub fn with_file_limits(mut self, files: FileLimits) -> Self {
        self.files = files;
        self
    }

    #[must_use]
    pub fn with_shell(mut self, shell: ShellConfig) -> Self {
        self.work = with_sandbox_temp(self.work, &shell);
        self.shell = shell;
        self
    }

    #[must_use]
    pub fn with_stop_checks(mut self, checks: StopChecks) -> Self {
        self.stop = checks;
        self
    }

    #[must_use]
    pub const fn stop_checks(&self) -> &StopChecks {
        &self.stop
    }

    pub(crate) fn unpaid(&self) -> &Unpaid {
        &self.unpaid
    }

    #[must_use]
    pub(crate) fn with_jobs(mut self, jobs: Arc<Jobs>) -> Self {
        self.jobs = jobs;
        self
    }

    pub(crate) fn jobs(&self) -> &Arc<Jobs> {
        &self.jobs
    }

    #[must_use]
    pub(crate) fn with_work(&self, work: WorkFolder) -> Self {
        let work = with_sandbox_temp(work, &self.shell);
        Self {
            work,
            ..self.clone()
        }
    }

    #[must_use]
    pub fn work(&self) -> &WorkFolder {
        &self.work
    }

    #[must_use]
    pub fn executor(&self) -> &Arc<dyn Executor> {
        &self.executor
    }

    #[must_use]
    pub fn files(&self) -> &FileLimits {
        &self.files
    }

    #[must_use]
    pub fn shell(&self) -> &ShellConfig {
        &self.shell
    }

    pub(crate) fn checks(&self) -> &Checks {
        &self.checks
    }

    #[must_use]
    pub const fn sight(&self) -> Sight {
        self.sight
    }
}

fn with_sandbox_temp(work: WorkFolder, shell: &ShellConfig) -> WorkFolder {
    let Some(temp) = shell.sandbox.temp() else {
        return work;
    };
    work.with_ephemeral_read_only(temp)
}
