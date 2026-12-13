//! `ToolCx`: what a tool needs from its host to plan and run a call (design §7.1): the work folder, the executor seat
//! and the limits. A host builds one per session; nothing in it is read from the environment (R18).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::sync::Arc;

use super::check::Session as Checks;
use super::page::PageSeat;
use super::seam::{Bytes, Millis};
use super::shell::{Executor, SandboxState};
use super::stop::{StopChecks, Unpaid};
use crate::ids::SessionId;
use crate::sight::Sight;
use crate::units::UnixMillis;
use crate::workfolder::{GrantOutcome, WorkFolder};

/// The exact environment a command gets: the variables the host lists, with their values, and nothing else (design
/// §7.5). The host decides the values (the CLI reads its own environment for them); tongs-core reads none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellEnv(BTreeMap<String, String>);

impl ShellEnv {
    /// An environment of `vars`.
    #[must_use]
    pub fn new<I, K, V>(vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Self(
            vars.into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }

    /// The variables, by name.
    pub fn vars(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// The names, never the values: what a `policy` entry records.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

/// An environment as the operating system holds it: names and values are bytes, not text. `Debug` shows the names and
/// never a value, since a value may be a secret (design §7.5).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HeldEnv(Arc<[(OsString, OsString)]>);

impl HeldEnv {
    /// An environment of `vars`.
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

    /// The variables, in the order they were given.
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

/// The environment the person's own commands (`!cmd` in the chat) get.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PersonEnv {
    /// The environment of the process that runs the chat, whole: what a host that never replaced its own environment
    /// wants.
    #[default]
    Process,
    /// Exactly these variables, the child's own environment cleared first: a host that keeps the person's environment
    /// out of its own process (the CLI, so that no command of the model can read it there) hands it over here.
    Held(HeldEnv),
}

/// How `shell` runs a command: the host's environment, timeouts, output cap and sandbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellConfig {
    /// The variables the model's commands get.
    pub env: ShellEnv,
    /// The environment the person's own lines get; the default is this process's, whole.
    pub person_env: PersonEnv,
    /// The timeout when the call names none. The `shell` tool's description names the built-in value
    /// (`DEFAULT_SHELL_TIMEOUT`, one constant for both), and a result that ended on the limit names this one.
    pub default_timeout: Millis,
    /// The longest timeout a call may have; a model that asks for more gets this, and the result says so. The tool's
    /// description names the built-in value (`MAX_SHELL_TIMEOUT`, one constant for both).
    pub max_timeout: Millis,
    /// The most output bytes a result keeps (head and tail); the rest is named as dropped.
    pub output_cap: Bytes,
    /// What the model's commands run under. The default asks the machine ([`SandboxState::default`]): confined to the
    /// work folder where the machine can, and said to be unconfined where it cannot. A host that makes the session's
    /// temp folder or takes the person's choice builds the state with [`SandboxState::resolve`].
    pub sandbox: SandboxState,
}

impl Default for ShellConfig {
    /// The default limits under the default sandbox, which asks this machine ([`SandboxState::default`]).
    fn default() -> Self {
        Self::under(SandboxState::default())
    }
}

impl ShellConfig {
    /// How long a command runs when nothing names a time.
    pub const DEFAULT_TIMEOUT: Millis = DEFAULT_SHELL_TIMEOUT;

    /// The longest any command may run: a model that asks for more gets this.
    pub const MAX_TIMEOUT: Millis = MAX_SHELL_TIMEOUT;

    /// The default limits and an empty environment under `sandbox`: for a host that has settled the sandbox itself
    /// ([`SandboxState::resolve`]) and does not want the machine asked twice.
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

/// How many matches `grep` counts once its list is full.
// PIN(2026-12-11): design value. Counting a line costs one regex match, which the search pays anyway for a line that does
// not match; the bound only ends a walk early for a pattern that matches nearly every line of a large tree.
const GREP_COUNT: usize = 10_000;

/// The limits of the file tools: every output that enters the model's context is bounded (design §7.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLimits {
    /// The most bytes `read` returns in one call.
    pub read_bytes: Bytes,
    /// The most lines `read` returns in one call.
    pub read_lines: usize,
    /// The largest file `read` and `edit` take whole.
    pub file_bytes: Bytes,
    /// The most content `write` takes.
    pub write_bytes: Bytes,
    /// The most entries `list` returns.
    pub list_entries: usize,
    /// The most matches `grep` lists.
    pub grep_matches: usize,
    /// The most matches `grep` counts in all once its list is full: the footer says "at least" this many and names the
    /// bound when counting stops there. A value not above `grep_matches` stops counting at the first match past the list.
    pub grep_count: usize,
    /// The most bytes of a matching line `grep` shows. A wider line is cut to a window of at most this many bytes
    /// around its first match, on the start of a character at each end, and the result says how many characters were
    /// left out on each side. With the list's bound (`grep_matches`) it keeps a whole result near what `read` returns
    /// at most (`read_bytes`).
    pub grep_line_bytes: Bytes,
    /// The largest file `grep` opens; a larger one is counted and skipped.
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

/// Where a call stands in its run: what a tool that writes a record of the call (the outbox's `tell`) needs and no other
/// tool reads. The run makes one per call ([`ToolCx::at`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallSite {
    /// The session.
    pub session: SessionId,
    /// The model turn the call was made in, counted from 1 within the run.
    pub turn: u32,
    /// When the call ran, from the clock seat.
    pub at: UnixMillis,
    /// How many calls of this tool the run already answered.
    pub earlier: u32,
}

/// What a tool reads while it plans and runs: the folder it may touch, where commands run, and the limits.
#[derive(Clone)]
pub struct ToolCx {
    work: WorkFolder,
    executor: Arc<dyn Executor>,
    files: FileLimits,
    shell: ShellConfig,
    page: PageSeat,
    sight: Sight,
    site: Option<CallSite>,
    /// The stop checks the person configured for the session; none by default.
    stop: StopChecks,
    /// What the session remembers of the stop checks it could not pay.
    unpaid: Arc<Unpaid>,
    /// What the session's checks of written files remember; shared by every clone, so by every call of the session.
    checks: Arc<Checks>,
}

impl ToolCx {
    /// A context with the default limits and an empty shell environment.
    #[must_use]
    pub fn new(work: WorkFolder, executor: Arc<dyn Executor>) -> Self {
        Self {
            work,
            executor,
            files: FileLimits::default(),
            shell: ShellConfig::default(),
            page: PageSeat::default(),
            sight: Sight::Unknown,
            site: None,
            stop: StopChecks::default(),
            unpaid: Arc::new(Unpaid::default()),
            checks: Arc::new(Checks::default()),
        }
    }

    /// This context for the call that stands at `site` in its run.
    #[must_use]
    pub fn at(&self, site: CallSite) -> Self {
        Self {
            site: Some(site),
            ..self.clone()
        }
    }

    /// Where the call stands in its run; `None` for a call made outside one (a host that runs a tool by itself).
    #[must_use]
    pub const fn site(&self) -> Option<CallSite> {
        self.site
    }

    /// This context with `sight` as the session's: whether the engine takes the images a tool returns. Without it the
    /// sight is [`Sight::Unknown`], and a tool that returns an image says why it did not.
    #[must_use]
    pub fn with_sight(mut self, sight: Sight) -> Self {
        self.sight = sight;
        self
    }

    /// This context with `files` as the file tools' limits.
    #[must_use]
    pub fn with_file_limits(mut self, files: FileLimits) -> Self {
        self.files = files;
        self
    }

    /// This context with `shell` as the shell configuration. When the shell's sandbox carries a session temp folder
    /// (`$TMPDIR`) and this context has a granted work folder, that temp folder is also granted read-only to the file
    /// tools so they can read, list, and search files commands wrote there without recording it as a persisted root.
    #[must_use]
    pub fn with_shell(mut self, shell: ShellConfig) -> Self {
        self.work = with_sandbox_temp(self.work, &shell);
        self.shell = shell;
        self
    }

    /// This context with `page` as the browser `page` opens pages in and its bounds. Without it no browser was looked
    /// for, and `page` says so.
    #[must_use]
    pub fn with_page(mut self, page: PageSeat) -> Self {
        self.page = page;
        self
    }

    /// This context with `checks` as the stop checks the harness runs before it accepts the end of a turn (design
    /// §7.10, `run::check`); without them, and by default, it checks pages as it always did and nothing else.
    #[must_use]
    pub fn with_stop_checks(mut self, checks: StopChecks) -> Self {
        self.stop = checks;
        self
    }

    /// The browser `page` opens pages in, and its bounds.
    #[must_use]
    pub const fn page(&self) -> &PageSeat {
        &self.page
    }

    /// The stop checks the person configured.
    #[must_use]
    pub const fn stop_checks(&self) -> &StopChecks {
        &self.stop
    }

    /// What the session remembers of the stop checks it could not pay.
    pub(crate) fn unpaid(&self) -> &Unpaid {
        &self.unpaid
    }

    /// This context with `work` as the granted folders, keeping every shared seat and session state (including
    /// read-only access to the sandbox's session temp folder, when present).
    #[must_use]
    pub(crate) fn with_work(&self, work: WorkFolder) -> Self {
        let work = with_sandbox_temp(work, &self.shell);
        Self {
            work,
            ..self.clone()
        }
    }

    /// The folder the tools may touch.
    #[must_use]
    pub fn work(&self) -> &WorkFolder {
        &self.work
    }

    /// The seat that starts commands.
    #[must_use]
    pub fn executor(&self) -> &Arc<dyn Executor> {
        &self.executor
    }

    /// The file tools' limits.
    #[must_use]
    pub fn files(&self) -> &FileLimits {
        &self.files
    }

    /// The shell configuration.
    #[must_use]
    pub fn shell(&self) -> &ShellConfig {
        &self.shell
    }

    /// What the session's checks of written files remember between calls.
    pub(crate) fn checks(&self) -> &Checks {
        &self.checks
    }

    /// Whether the session's engine takes images.
    #[must_use]
    pub const fn sight(&self) -> Sight {
        self.sight
    }
}

/// Grants the sandbox's session temp folder (`$TMPDIR`) read-only on `work` when `work` already has at least one
/// granted root (so `$TMPDIR` never becomes root 0 / the default working directory for `WorkFolder::none()`).
fn with_sandbox_temp(work: WorkFolder, shell: &ShellConfig) -> WorkFolder {
    if work.start().is_none() {
        return work;
    }
    let Some(temp) = shell.sandbox.temp() else {
        return work;
    };
    // R4 reason: the sandbox temp folder may not exist in unit tests using synthetic paths, or may already lie under
    // an existing root (`AlreadyCovered`) or overlap; leave `work` unchanged rather than failing context construction.
    match work.grant_read_only(temp) {
        Ok(GrantOutcome::Granted { folder, .. }) => folder,
        Ok(GrantOutcome::AlreadyCovered) | Err(_) => work,
    }
}
