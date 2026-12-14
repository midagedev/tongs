//! Types, bounds, inputs, verdicts and errors for lifecycle hooks.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::{CallId, ToolName};
use crate::ids::SessionId;
use crate::tools::{Plan, ToolMatcher};
use crate::units::Millis;

/// Default per-hook timeout when the hook entry omits `timeout`.
// PIN(2026-12-14): design value. Ten seconds covers local linters, git checks and policy scripts without stalling a turn
// indefinitely on a hung child.
pub const DEFAULT_TIMEOUT: Millis = Millis::new(10_000);

/// Default per-hook timeout for `notify` hooks when the hook entry omits `timeout`.
// PIN(2026-12-14): design value. Five seconds bounds detached notification commands (desktop alerts, webhooks) so a
// stalled notifier is killed and reported promptly.
pub const NOTIFY_DEFAULT_TIMEOUT: Millis = Millis::new(5_000);

/// Maximum per-hook timeout a configuration may ask for.
// PIN(2026-12-14): design value. Sixty seconds bounds worst-case hook latency per invocation while accommodating slower
// test or static-analysis checks.
pub const MAX_TIMEOUT: Millis = Millis::new(60_000);

/// Grace period between `SIGTERM` and `SIGKILL` when ending a timed-out or cancelled hook's process group.
// PIN(2026-12-14): design value, half a second lets a well-behaved script flush or unlink temp files before force kill,
// keeping cancellation responsive.
pub const SHUTDOWN_GRACE: Millis = Millis::new(500);

/// Maximum bytes captured from each of a hook's standard output and standard error pipes.
// PIN(2026-12-14): design value. Sixty-four KiB holds any documented JSON payload with margin while preventing a noisy
// script from growing memory without bound.
pub const OUTPUT_MAX_BYTES: usize = 64 * 1024;

/// Maximum bytes captured from a `post_tool` hook's standard output when returning a replacement result text.
// PIN(2026-12-14): design value. Two hundred fifty-six KiB holds JSON-escaped equal-byte redactions of the largest
// tool outputs (`shell`/`read`) without prematurely truncating valid filters before the byte-length check.
pub const FILTER_OUTPUT_MAX_BYTES: usize = 256 * 1024;

/// Maximum bytes of context, feedback or reason text a single hook invocation may contribute to the model or user.
// PIN(2026-12-14): design value. Four KiB (~1k tokens) bounds prompt-cache growth and prevents a verbose script from
// flooding the conversation window.
pub const CONTEXT_MAX_BYTES: usize = 4 * 1024;

/// Maximum bytes a `pre_compact` hook may append to the compaction summary instructions.
// PIN(2026-12-14): design value. One bounded instruction line (512 bytes) keeps the summary prompt concise.
pub const PRE_COMPACT_MAX_BYTES: usize = 512;

/// Maximum bytes of a tool result or assistant message sent to a hook on stdin (`result_head` / `last_assistant_message`).
// PIN(2026-12-14): design value. Four KiB gives a hook enough output to inspect without serialising multi-megabyte tool
// outputs into every child process.
pub const RESULT_HEAD_MAX_BYTES: usize = 4 * 1024;

/// Maximum number of hooks configured on any single lifecycle event.
// PIN(2026-12-14): design value. Sixteen hooks per event accommodates layered policies while bounding worst-case
// sequential latency on every tool call.
pub const MAX_HOOKS_PER_EVENT: usize = 16;

/// Maximum number of times `stop` hooks may send the model back to work in a single run.
// PIN(2026-12-14): precedent `run::check::RETURNS` (2). Two return trips let the model fix findings and re-check without
// looping indefinitely when a hook keeps rejecting.
pub const STOP_RETURNS_MAX: u32 = 2;

/// Maximum characters of a hook's display name.
// PIN(2026-12-14): precedent `tools::stop::NAME_MAX` (32); fits cleanly in one TUI row and one JSONL event.
pub const NAME_MAX: usize = 32;

/// Maximum characters of a single-line summary head shown in TUI rows and events.
// PIN(2026-12-14): design value; 120 characters shows the actionable head of a reason while keeping events compact.
pub const HEAD_MAX_CHARS: usize = 120;

/// Closed set of lifecycle points at which hooks may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// When a session starts a fresh conversation, resumes with its first new prompt, or finishes compacting.
    SessionStart,
    /// Before a user prompt enters the session journal; may block or add context.
    UserPrompt,
    /// After a tool call is planned and before the approval gate; may deny, force an approval ask, or pass.
    PreTool,
    /// After a tool call produces its result; may attach bounded feedback for the model.
    PostTool,
    /// When the model would end its turn; may send it back to work at most [`STOP_RETURNS_MAX`] times per run.
    Stop,
    /// Before a compaction summary request is built; may append a bounded instruction line.
    PreCompact,
    /// When a session ends; observe only.
    SessionEnd,
    /// When tongs starts waiting for the person (approval asked, question asked, unfocused turn end, or headless run
    /// end); observation only, output ignored, run detached from the turn.
    Notify,
}

impl HookEvent {
    /// Every lifecycle event, in lifecycle order.
    pub const ALL: [Self; 8] = [
        Self::SessionStart,
        Self::UserPrompt,
        Self::PreTool,
        Self::PostTool,
        Self::Stop,
        Self::PreCompact,
        Self::SessionEnd,
        Self::Notify,
    ];

    /// The canonical `tongs` event name (used in config keys, journal entries, events, and stdin `"event"`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::UserPrompt => "user_prompt",
            Self::PreTool => "pre_tool",
            Self::PostTool => "post_tool",
            Self::Stop => "stop",
            Self::PreCompact => "pre_compact",
            Self::SessionEnd => "session_end",
            Self::Notify => "notify",
        }
    }

    /// The `PascalCase` compatibility event name sent in stdin `"hook_event_name"` so existing hook scripts that switch
    /// on `PreToolUse` / `PostToolUse` / `UserPromptSubmit` / `Stop` / `Notification` work unchanged.
    #[must_use]
    pub const fn compat_name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPrompt => "UserPromptSubmit",
            Self::PreTool => "PreToolUse",
            Self::PostTool => "PostToolUse",
            Self::Stop => "Stop",
            Self::PreCompact => "PreCompact",
            Self::SessionEnd => "SessionEnd",
            Self::Notify => "Notification",
        }
    }

    /// Parses a canonical config event name.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.name() == word)
    }

    /// Default timeout for a hook on this event when `timeout` is omitted in config.
    #[must_use]
    pub const fn default_timeout(self) -> Millis {
        match self {
            Self::Notify => NOTIFY_DEFAULT_TIMEOUT,
            Self::SessionStart
            | Self::UserPrompt
            | Self::PreTool
            | Self::PostTool
            | Self::Stop
            | Self::PreCompact
            | Self::SessionEnd => DEFAULT_TIMEOUT,
        }
    }

    /// Whether hooks on this event accept a tool `matcher`.
    #[must_use]
    pub const fn takes_matcher(self) -> bool {
        match self {
            Self::PreTool | Self::PostTool => true,
            Self::SessionStart
            | Self::UserPrompt
            | Self::Stop
            | Self::PreCompact
            | Self::SessionEnd
            | Self::Notify => false,
        }
    }
}

impl fmt::Display for HookEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Why a `session_start` hook fired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStartSource {
    /// First prompt of a newly created session.
    New,
    /// First new prompt after reopening an existing session.
    Continue,
    /// Immediately after compaction wrote its summary header.
    Compact,
}

impl SessionStartSource {
    /// Wire word sent on stdin (`new`, `continue`, `compact`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Continue => "continue",
            Self::Compact => "compact",
        }
    }
}

/// What initiated a compaction for `pre_compact`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactTrigger {
    /// Explicitly asked by the user (`/compact` or direct call).
    Manual,
    /// Triggered automatically by the context upkeep policy.
    Auto,
}

impl CompactTrigger {
    /// Wire word sent on stdin (`manual` or `auto`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }
}

/// Why a session ended for `session_end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason {
    /// Headless run completed normally.
    Done,
    /// Run or chat was cancelled by signal, timeout, or user interrupt.
    Cancelled,
    /// Interactive chat exited cleanly.
    Exit,
    /// Interactive chat switched to another or a new session.
    Switched,
    /// Session ended after an error.
    Error,
}

impl SessionEndReason {
    /// Wire word sent on stdin.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Exit => "exit",
            Self::Switched => "switched",
            Self::Error => "error",
        }
    }
}

/// Common fields included on every hook invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookContext {
    /// Current session id.
    pub session_id: SessionId,
    /// Canonical work folder root.
    pub work_folder: PathBuf,
}

/// Input passed to `session_start` hooks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStartInput {
    /// Session and work folder.
    pub ctx: HookContext,
    /// Whether the session is new, continued, or just compacted.
    pub source: SessionStartSource,
}

/// Input passed to `user_prompt` hooks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPromptInput {
    /// Session and work folder.
    pub ctx: HookContext,
    /// The prompt text about to enter the journal.
    pub prompt: String,
}

/// Input passed to `pre_tool` hooks, after planning and before the approval gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreToolInput {
    /// Session and work folder.
    pub ctx: HookContext,
    /// Provider call identifier.
    pub call_id: CallId,
    /// Planned tool name.
    pub tool_name: ToolName,
    /// Parsed JSON arguments of the call.
    pub tool_input: Value,
    /// Planned effects (used for matching and serialized as descriptions on stdin).
    pub plan: Plan,
}

/// Input passed to `post_tool` hooks, after a tool call has produced its result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostToolInput {
    /// Session and work folder.
    pub ctx: HookContext,
    /// Provider call identifier.
    pub call_id: CallId,
    /// Tool name.
    pub tool_name: ToolName,
    /// Parsed JSON arguments of the call.
    pub tool_input: Value,
    /// Planned effects (used for matching).
    pub plan: Plan,
    /// Leading UTF-8 text of the tool result, bounded to [`RESULT_HEAD_MAX_BYTES`].
    pub result_head: String,
    /// Full UTF-8 text of the tool result available for `post_tool` result filters (empty when `is_error` is true and
    /// only `result_head` is relevant).
    pub result_text: String,
    /// Byte length of the current tool result text (`result_text.len()`).
    pub result_bytes: usize,
    /// Whether the result text was longer than `result_head`.
    pub result_truncated: bool,
    /// Process exit status when the tool ran a command.
    pub exit: Option<i32>,
    /// Whether the tool call ended as an error or refusal.
    pub is_error: bool,
    /// Stable error name when `is_error` is true.
    pub error_name: Option<String>,
}

/// Input passed to `stop` hooks when the model would end its turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopInput {
    /// Session and work folder.
    pub ctx: HookContext,
    /// Stop reason name (e.g. `"end_turn"`).
    pub stop_reason: String,
    /// Number of times `stop` hooks have already sent the model back in this run.
    pub stop_returns: u32,
    /// Maximum returns permitted per run ([`STOP_RETURNS_MAX`]).
    pub stop_returns_max: u32,
    /// Leading UTF-8 text of the model's last assistant message, bounded to [`RESULT_HEAD_MAX_BYTES`].
    pub last_assistant_message: String,
}

/// Input passed to `pre_compact` hooks before building the summary request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreCompactInput {
    /// Session and work folder.
    pub ctx: HookContext,
    /// Manual or automatic trigger.
    pub trigger: CompactTrigger,
    /// Number of turns being summarized.
    pub summarized_turns: u32,
}

/// Why `tongs` is waiting for the person (`notify` hook `kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyKind {
    /// A tool call asked for approval.
    Approval,
    /// A question was asked of the person.
    Question,
    /// A turn ended while the terminal was unfocused.
    TurnEnded,
    /// A headless run ended.
    RunEnded,
}

impl NotifyKind {
    /// Wire word sent on stdin (`approval`, `question`, `turn_ended`, `run_ended`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Question => "question",
            Self::TurnEnded => "turn_ended",
            Self::RunEnded => "run_ended",
        }
    }
}

/// Input passed to `session_end` hooks when a session closes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEndInput {
    /// Session and work folder.
    pub ctx: HookContext,
    /// Why the session ended.
    pub reason: SessionEndReason,
}

/// Input passed to `notify` hooks when tongs starts waiting for the person (observation only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyInput {
    /// Session and work folder.
    pub ctx: HookContext,
    /// Why tongs is waiting for the person.
    pub kind: NotifyKind,
    /// Session title/name when known, or the session id when untitled.
    pub session_name: String,
    /// One-line summary of what tongs is waiting on.
    pub reason: String,
}

/// A bounded piece of text contributed by one named hook.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookText {
    /// Raw name of the hook that contributed the text (without any origin suffix).
    pub hook: String,
    /// Whether the hook came from user config or a trusted repository file.
    pub origin: HookOrigin,
    /// Bounded text from the hook (before model-facing framing).
    pub text: String,
}

/// Verdict of `session_start` hooks: zero or more context additions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionStartVerdict {
    /// Context pieces added in hook execution order.
    pub additions: Vec<HookText>,
}

impl SessionStartVerdict {
    /// No context added.
    #[must_use]
    pub const fn pass() -> Self {
        Self {
            additions: Vec::new(),
        }
    }

    /// One context addition from `hook`.
    #[must_use]
    pub fn context(hook: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            additions: vec![HookText {
                hook: hook.into(),
                origin: HookOrigin::User,
                text: truncate_utf8(&text.into(), CONTEXT_MAX_BYTES).0,
            }],
        }
    }
}

/// Verdict of `user_prompt` hooks: either pass (optionally adding context) or block the prompt before journaling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserPromptVerdict {
    /// Allow the prompt to proceed, optionally appending hook context entries before it.
    Pass {
        /// Context pieces added in hook execution order.
        additions: Vec<HookText>,
    },
    /// Block the prompt before it enters the journal; `reason` is shown to the person.
    Block {
        /// Name of the blocking hook.
        hook: String,
        /// Whether the hook came from user config or a trusted repository file.
        origin: HookOrigin,
        /// Reason shown to the person.
        reason: String,
    },
}

impl Default for UserPromptVerdict {
    fn default() -> Self {
        Self::Pass {
            additions: Vec::new(),
        }
    }
}

/// Verdict of `pre_tool` hooks.
///
/// By construction this enum has **no `Allow` variant**: a hook can only leave the approval gate's judgment untouched
/// ([`Self::Pass`]), force an interactive approval prompt even when the mode or an allow rule would permit the call
/// ([`Self::Ask`]), or deny the call ([`Self::Deny`]). A hook can never widen admission past the approval gate or the
/// work-folder limit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PreToolVerdict {
    /// Leave the approval gate's decision unchanged.
    #[default]
    Pass,
    /// Force the approval gate to ask, even if the permission mode is `all` or an allow rule matches.
    Ask {
        /// Name of the hook requiring approval.
        hook: String,
        /// Whether the hook came from user config or a trusted repository file.
        origin: HookOrigin,
        /// Optional reason shown on the approval card or unattended refusal.
        reason: Option<String>,
    },
    /// Deny the tool call; `reason` is returned to the model as the call's error result.
    Deny {
        /// Name of the denying hook.
        hook: String,
        /// Whether the hook came from user config or a trusted repository file.
        origin: HookOrigin,
        /// Bounded reason returned to the model.
        reason: String,
    },
    /// A hook rewrote the call's arguments (at most once per call; never re-invokes `pre_tool`).
    ///
    /// The harness re-plans the call from `arguments` and sends the rewritten plan through the normal approval gate,
    /// sandbox, and work-folder rules; a schema/work-folder failure is a named `hook_bad_rewrite` failure that denies
    /// the call.
    Rewrite {
        /// Name of the hook that supplied the rewritten arguments.
        hook: String,
        /// Whether the hook came from user config or a trusted repository file.
        origin: HookOrigin,
        /// JSON text of the replacement arguments.
        arguments: String,
        /// Optional forced approval ask from this or a later `pre_tool` hook on the same call.
        ask: Option<(String, HookOrigin, Option<String>)>,
    },
}

/// Verdict of `post_tool` hooks: optional shorter-or-equal replacement text for what the model reads, plus zero or more
/// bounded feedback additions for the model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostToolVerdict {
    /// Feedback pieces added in hook execution order.
    pub additions: Vec<HookText>,
    /// Optional replacement text for the tool result (must be shorter or equal in bytes to the original tool output).
    pub filtered: Option<HookText>,
}

impl PostToolVerdict {
    /// No feedback or filter.
    #[must_use]
    pub const fn pass() -> Self {
        Self {
            additions: Vec::new(),
            filtered: None,
        }
    }

    /// One feedback addition from `hook`.
    #[must_use]
    pub fn feedback(hook: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            additions: vec![HookText {
                hook: hook.into(),
                origin: HookOrigin::User,
                text: truncate_utf8(&text.into(), CONTEXT_MAX_BYTES).0,
            }],
            filtered: None,
        }
    }

    /// A replacement result text from `hook` (harness enforces `text.len() <= original.len()`).
    #[must_use]
    pub fn filter(hook: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            additions: Vec::new(),
            filtered: Some(HookText {
                hook: hook.into(),
                origin: HookOrigin::User,
                text: text.into(),
            }),
        }
    }
}

/// Verdict of `stop` hooks: either let the turn end or send the model back to work with a reason.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StopVerdict {
    /// Let the turn end.
    #[default]
    Pass,
    /// Send the model back to work with `reason` (subject to [`STOP_RETURNS_MAX`]).
    Continue {
        /// Name of the hook requesting another turn.
        hook: String,
        /// Whether the hook came from user config or a trusted repository file.
        origin: HookOrigin,
        /// Reason given to the model.
        reason: String,
    },
}

/// Verdict of `pre_compact` hooks: zero or more bounded instruction lines appended to the summary prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreCompactVerdict {
    /// Single-line instructions added in hook execution order.
    pub instructions: Vec<HookText>,
}

impl PreCompactVerdict {
    /// No extra compaction instructions.
    #[must_use]
    pub const fn pass() -> Self {
        Self {
            instructions: Vec::new(),
        }
    }

    /// One instruction line from `hook`.
    #[must_use]
    pub fn instruction(hook: impl Into<String>, line: impl Into<String>) -> Self {
        Self {
            instructions: vec![HookText {
                hook: hook.into(),
                origin: HookOrigin::User,
                text: clean_instruction_line(&line.into()),
            }],
        }
    }
}

/// Verdict of `session_end` hooks: observe-only, zero-sized.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionEndVerdict;

/// Verdict of `notify` hooks: observation only, zero-sized (cannot block or add context).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotifyVerdict;

/// Named failure categories for a hook invocation that did not succeed cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookFailureKind {
    /// The hook process could not be spawned (e.g. program not found, permission denied).
    SpawnFailed,
    /// The hook exceeded its timeout and its process group was killed.
    Timeout,
    /// The hook exited with a status other than 0 (or 2 on a blocking event).
    Exit,
    /// The hook was terminated by a signal.
    Signaled,
    /// The hook exited 0 but wrote output that was not valid documented JSON or exceeded the output bound.
    BadOutput,
    /// An I/O error occurred reading or writing the hook's pipes.
    Io,
    /// A `post_tool` result filter returned text longer in bytes than the original tool output.
    FilterTooLong,
    /// A `pre_tool` argument rewrite produced invalid arguments, escaped the work folder, or attempted a second rewrite.
    BadRewrite,
    /// Process-group isolation is unavailable on this platform.
    Unsupported,
}

impl HookFailureKind {
    /// Stable error name emitted in events, logs, and TUI rows.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SpawnFailed => "hook_spawn_failed",
            Self::Timeout => "hook_timeout",
            Self::Exit => "hook_exit",
            Self::Signaled => "hook_signaled",
            Self::BadOutput => "hook_bad_output",
            Self::FilterTooLong => "hook_filter_too_long",
            Self::BadRewrite => "hook_bad_rewrite",
            Self::Io => "hook_io",
            Self::Unsupported => "hook_unsupported",
        }
    }
}

/// A non-fatal failure of one hook invocation: reported visibly to the person; nothing printed reaches the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookFailure {
    /// Stable failure kind.
    pub kind: HookFailureKind,
    /// Short single-line detail for the person (bounded).
    pub detail: String,
}

impl HookFailure {
    /// Constructs a failure with bounded single-line detail.
    #[must_use]
    pub fn new(kind: HookFailureKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: head_line(&detail.into()),
        }
    }

    /// Stable name of the failure kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.kind.name()
    }
}

/// One recorded non-fatal failure from a named hook invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookFailureRecord {
    /// Raw name of the hook that failed.
    pub hook: String,
    /// Whether the hook came from user config or a trusted repository file.
    pub origin: HookOrigin,
    /// Structured failure detail.
    pub failure: HookFailure,
}

/// Result returned by every [`super::Hooks`] method: the typed verdict plus any non-fatal hook failures to report
/// visibly to the person (plain passes produce none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookReport<V> {
    /// Statically typed decision for the lifecycle event.
    pub verdict: V,
    /// Non-fatal failures encountered while running hooks for this event.
    pub failures: Vec<HookFailureRecord>,
}

impl<V: Default> Default for HookReport<V> {
    fn default() -> Self {
        Self {
            verdict: V::default(),
            failures: Vec::new(),
        }
    }
}

impl<V> HookReport<V> {
    /// A report with `verdict` and no failures.
    #[must_use]
    pub const fn ok(verdict: V) -> Self {
        Self {
            verdict,
            failures: Vec::new(),
        }
    }

    /// A report with `verdict` and `failures`.
    #[must_use]
    pub const fn new(verdict: V, failures: Vec<HookFailureRecord>) -> Self {
        Self { verdict, failures }
    }
}

/// Why a [`HookSpec`] was rejected at construction time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookConfigError {
    /// Hook name is empty, too long, or contains control characters.
    BadName {
        /// Detail of why the name is invalid.
        why: &'static str,
    },
    /// Command argv is empty or its program name is empty.
    EmptyCommand,
    /// A tool matcher was given on an event that does not take one (`session_start`, `user_prompt`, `stop`,
    /// `pre_compact`, `session_end`).
    UnexpectedMatcher {
        /// The event that rejected the matcher.
        event: HookEvent,
    },
    /// Timeout is zero or exceeds [`MAX_TIMEOUT`].
    BadTimeout {
        /// The rejected timeout in milliseconds.
        ms: u64,
    },
    /// An environment variable name is empty or contains `=` or NUL.
    BadEnvName {
        /// The rejected variable name.
        name: String,
    },
    /// More than [`MAX_HOOKS_PER_EVENT`] hooks were configured for one event.
    TooManyHooks {
        /// The event that exceeded the cap.
        event: HookEvent,
        /// How many hooks were given.
        count: usize,
    },
}

impl fmt::Display for HookConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadName { why } => write!(f, "hook_bad_name: {why}"),
            Self::EmptyCommand => {
                write!(
                    f,
                    "hook_empty_command: command must be a non-empty list of strings"
                )
            }
            Self::UnexpectedMatcher { event } => write!(
                f,
                "hook_unexpected_matcher: `{}` does not take a `matcher` (only `pre_tool` and `post_tool` match tools)",
                event.name()
            ),
            Self::BadTimeout { ms } => write!(
                f,
                "hook_bad_timeout: timeout {ms} ms is outside 1..={} ms",
                MAX_TIMEOUT.get()
            ),
            Self::BadEnvName { name } => write!(
                f,
                "hook_bad_env_name: environment variable `{name}` is empty or contains `=` or NUL"
            ),
            Self::TooManyHooks { event, count } => write!(
                f,
                "hook_too_many: `{}` lists {count} hooks and the limit is {MAX_HOOKS_PER_EVENT}",
                event.name()
            ),
        }
    }
}

impl std::error::Error for HookConfigError {}

/// Where a configured hook came from: the person's own config file or a trusted repository hooks file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookOrigin {
    /// From the person's own config file.
    #[default]
    User,
    /// From a trusted repository hooks file (`.tongs/hooks.json` or compatible read-only file).
    Project,
}

impl HookOrigin {
    /// Whether this hook came from the person's own config file (used to omit default field in journal lines).
    #[must_use]
    pub const fn is_user(&self) -> bool {
        matches!(self, Self::User)
    }

    /// Whether this hook came from a trusted repository file.
    #[must_use]
    pub const fn is_project(self) -> bool {
        matches!(self, Self::Project)
    }
}

/// Formats a hook's display label for human rows and model messages, marking repository hooks with ` (project)`.
///
/// This is the single owner for rendering `(project)`: internal records, events, and journal entries carry `hook`
/// and `origin` as separate fields.
#[must_use]
pub fn hook_label(name: &str, origin: HookOrigin) -> String {
    if origin.is_project() {
        format!("{name} (project)")
    } else {
        name.to_owned()
    }
}

/// Computes the lowercase 64-character SHA-256 hex digest of `bytes` (used to key project-hook trust decisions).
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        write!(out, "{byte:02x}").ok();
    }
    out
}

/// Validated specification for one command hook, built by the host from user or trusted repository configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookSpec {
    name: String,
    event: HookEvent,
    matcher: Option<ToolMatcher>,
    command: Vec<String>,
    timeout: Millis,
    env: Vec<(String, String)>,
    origin: HookOrigin,
}

impl HookSpec {
    /// Validates and constructs one command hook specification.
    ///
    /// When `matcher` is `None` on `pre_tool` or `post_tool`, it defaults to [`ToolMatcher::any`] (`*`). Supplying a
    /// `matcher` on any other event is rejected with [`HookConfigError::UnexpectedMatcher`].
    ///
    /// # Errors
    ///
    /// Returns [`HookConfigError`] when the name, command, matcher placement, timeout, or env keys violate their rules.
    pub fn new(
        name: String,
        event: HookEvent,
        matcher: Option<ToolMatcher>,
        command: Vec<String>,
        timeout: Millis,
        env: Vec<(String, String)>,
    ) -> Result<Self, HookConfigError> {
        validate_name(&name)?;
        if command.first().is_none_or(String::is_empty) {
            return Err(HookConfigError::EmptyCommand);
        }
        let matcher = if event.takes_matcher() {
            Some(matcher.unwrap_or_else(ToolMatcher::any))
        } else if matcher.is_some() {
            return Err(HookConfigError::UnexpectedMatcher { event });
        } else {
            None
        };
        let ms = timeout.get();
        if ms == 0 || ms > MAX_TIMEOUT.get() {
            return Err(HookConfigError::BadTimeout { ms });
        }
        for (key, _) in &env {
            if key.is_empty() || key.contains('=') || key.contains('\0') {
                return Err(HookConfigError::BadEnvName { name: key.clone() });
            }
        }
        Ok(Self {
            name,
            event,
            matcher,
            command,
            timeout,
            env,
            origin: HookOrigin::User,
        })
    }

    /// Marks where this hook originated (`User` by default; `Project` for trusted repository hooks).
    #[must_use]
    pub const fn with_origin(mut self, origin: HookOrigin) -> Self {
        self.origin = origin;
        self
    }

    /// Where this hook came from (`User` or `Project`).
    #[must_use]
    pub const fn origin(&self) -> HookOrigin {
        self.origin
    }

    /// Whether this hook came from a trusted repository file.
    #[must_use]
    pub const fn is_project(&self) -> bool {
        self.origin.is_project()
    }

    /// Display name of this hook.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Lifecycle event this hook attaches to.
    #[must_use]
    pub const fn event(&self) -> HookEvent {
        self.event
    }

    /// Tool matcher (present iff `event.takes_matcher()`).
    #[must_use]
    pub const fn matcher(&self) -> Option<&ToolMatcher> {
        self.matcher.as_ref()
    }

    /// Argv to execute (`command[0]` is the program, `command[1..]` are its arguments).
    #[must_use]
    pub fn command(&self) -> &[String] {
        &self.command
    }

    /// Timeout for one invocation of this hook.
    #[must_use]
    pub const fn timeout(&self) -> Millis {
        self.timeout
    }

    /// Extra environment variables passed on top of the allow-listed shell environment.
    #[must_use]
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }
}

/// Validates a hook's display name.
fn validate_name(name: &str) -> Result<(), HookConfigError> {
    let chars = name.chars().count();
    if chars == 0 {
        return Err(HookConfigError::BadName {
            why: "name must not be empty",
        });
    }
    if chars > NAME_MAX {
        return Err(HookConfigError::BadName {
            why: "name exceeds 32 characters",
        });
    }
    if name.chars().any(char::is_control) {
        return Err(HookConfigError::BadName {
            why: "name must not contain control characters",
        });
    }
    if name != name.trim() {
        return Err(HookConfigError::BadName {
            why: "name must not start or end with whitespace",
        });
    }
    Ok(())
}

/// Formats model-facing hook text stored in `HookEntry::text`, explicitly marking it as coming from a hook rather than
/// the user.
#[must_use]
pub fn format_hook_entry_text(
    event: HookEvent,
    hook: &str,
    tool: Option<&ToolName>,
    body: &str,
) -> String {
    let (bounded, _) = truncate_utf8(body.trim(), CONTEXT_MAX_BYTES);
    match event {
        HookEvent::SessionStart => {
            format!("Context from a session_start hook ({hook}), not from the user:\n{bounded}")
        }
        HookEvent::UserPrompt => {
            format!("Context from a user_prompt hook ({hook}), not from the user:\n{bounded}")
        }
        HookEvent::PostTool => match tool {
            Some(tool) => format!(
                "Feedback from a post_tool hook ({hook}) for {tool}, not from the user:\n{bounded}"
            ),
            None => {
                format!("Feedback from a post_tool hook ({hook}), not from the user:\n{bounded}")
            }
        },
        HookEvent::Stop => {
            format!("Instruction from a stop hook ({hook}), not from the user:\n{bounded}")
        }
        HookEvent::PreTool | HookEvent::PreCompact | HookEvent::SessionEnd | HookEvent::Notify => {
            format!(
                "Note from a {} hook ({hook}), not from the user:\n{bounded}",
                event.name()
            )
        }
    }
}

/// Extracts the hook's body from a `HookEntry::text` written by [`format_hook_entry_text`], stripping the attribution
/// lead (`…, not from the user:\n`). If the text lacks that lead, returns `text` unchanged.
#[must_use]
pub fn hook_entry_said(text: &str) -> &str {
    text.split_once(", not from the user:\n")
        .map_or(text, |(_, rest)| rest)
}

/// Truncates `text` to at most `max_bytes` along a UTF-8 char boundary, returning `(text, was_truncated)`.
#[must_use]
pub fn truncate_utf8(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut cut = max_bytes;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let prefix = text.get(..cut).unwrap_or("");
    (prefix.to_owned(), true)
}

/// Normalises a `pre_compact` instruction to one trimmed line bounded to [`PRE_COMPACT_MAX_BYTES`].
#[must_use]
pub fn clean_instruction_line(text: &str) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_utf8(&collapsed, PRE_COMPACT_MAX_BYTES).0
}

/// Produces a single-line summary head bounded to [`HEAD_MAX_CHARS`] characters for TUI rows and events.
#[must_use]
pub fn head_line(text: &str) -> String {
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let cleaned: String = first
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= HEAD_MAX_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed
        .chars()
        .take(HEAD_MAX_CHARS.saturating_sub(1))
        .collect();
    out.push('…');
    out
}
