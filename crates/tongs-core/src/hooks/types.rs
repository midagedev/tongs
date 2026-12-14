use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::{CallId, ToolName};
use crate::ids::SessionId;
use crate::tools::{Plan, ToolMatcher};
use crate::units::Millis;

// PIN(2026-12-14): design value. Ten seconds covers local linters, git checks and policy scripts without stalling a turn
// indefinitely on a hung child.
pub const DEFAULT_TIMEOUT: Millis = Millis::new(10_000);

// PIN(2026-12-14): design value. Five seconds bounds detached notification commands (desktop alerts, webhooks) so a
// stalled notifier is killed and reported promptly.
pub const NOTIFY_DEFAULT_TIMEOUT: Millis = Millis::new(5_000);

// PIN(2026-12-14): design value. Sixty seconds bounds worst-case hook latency per invocation while accommodating slower
// test or static-analysis checks.
pub const MAX_TIMEOUT: Millis = Millis::new(60_000);

// PIN(2026-12-14): design value, half a second lets a well-behaved script flush or unlink temp files before force kill,
// keeping cancellation responsive.
pub const SHUTDOWN_GRACE: Millis = Millis::new(500);

// PIN(2026-12-14): design value. Sixty-four KiB holds any documented JSON payload with margin while preventing a noisy
// script from growing memory without bound.
pub const OUTPUT_MAX_BYTES: usize = 64 * 1024;

// PIN(2026-12-14): design value. Two hundred fifty-six KiB holds JSON-escaped equal-byte redactions of the largest
// tool outputs (`shell`/`read`) without prematurely truncating valid filters before the byte-length check.
pub const FILTER_OUTPUT_MAX_BYTES: usize = 256 * 1024;

// PIN(2026-12-14): design value. Four KiB (~1k tokens) bounds prompt-cache growth and prevents a verbose script from
// flooding the conversation window.
pub const CONTEXT_MAX_BYTES: usize = 4 * 1024;

// PIN(2026-12-14): design value. One bounded instruction line (512 bytes) keeps the summary prompt concise.
pub const PRE_COMPACT_MAX_BYTES: usize = 512;

// PIN(2026-12-14): design value. Four KiB gives a hook enough output to inspect without serialising multi-megabyte tool
// outputs into every child process.
pub const RESULT_HEAD_MAX_BYTES: usize = 4 * 1024;

// PIN(2026-12-14): design value. Sixteen hooks per event accommodates layered policies while bounding worst-case
// sequential latency on every tool call.
pub const MAX_HOOKS_PER_EVENT: usize = 16;

// PIN(2026-12-14): precedent `run::check::RETURNS` (2). Two return trips let the model fix findings and re-check without
// looping indefinitely when a hook keeps rejecting.
pub const STOP_RETURNS_MAX: u32 = 2;

// PIN(2026-12-14): precedent `tools::stop::NAME_MAX` (32); fits cleanly in one TUI row and one JSONL event.
pub const NAME_MAX: usize = 32;

// PIN(2026-12-14): design value; 120 characters shows the actionable head of a reason while keeping events compact.
pub const HEAD_MAX_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    SessionStart,
    UserPrompt,
    PreTool,
    PostTool,
    Stop,
    PreCompact,
    SessionEnd,
    Notify,
}

impl HookEvent {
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

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.name() == word)
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStartSource {
    New,
    Continue,
    Compact,
}

impl SessionStartSource {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Continue => "continue",
            Self::Compact => "compact",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactTrigger {
    Manual,
    Auto,
}

impl CompactTrigger {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason {
    Done,
    Cancelled,
    Exit,
    Switched,
    Error,
}

impl SessionEndReason {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookContext {
    pub session_id: SessionId,
    pub work_folder: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStartInput {
    pub ctx: HookContext,
    pub source: SessionStartSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPromptInput {
    pub ctx: HookContext,
    pub prompt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreToolInput {
    pub ctx: HookContext,
    pub call_id: CallId,
    pub tool_name: ToolName,
    pub tool_input: Value,
    pub plan: Plan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostToolInput {
    pub ctx: HookContext,
    pub call_id: CallId,
    pub tool_name: ToolName,
    pub tool_input: Value,
    pub plan: Plan,
    pub result_head: String,
    pub result_text: String,
    pub result_bytes: usize,
    pub result_truncated: bool,
    pub exit: Option<i32>,
    pub is_error: bool,
    pub error_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopInput {
    pub ctx: HookContext,
    pub stop_reason: String,
    pub stop_returns: u32,
    pub stop_returns_max: u32,
    pub last_assistant_message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreCompactInput {
    pub ctx: HookContext,
    pub trigger: CompactTrigger,
    pub summarized_turns: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyKind {
    Approval,
    Question,
    TurnEnded,
    RunEnded,
}

impl NotifyKind {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEndInput {
    pub ctx: HookContext,
    pub reason: SessionEndReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyInput {
    pub ctx: HookContext,
    pub kind: NotifyKind,
    pub session_name: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookText {
    pub hook: String,
    pub origin: HookOrigin,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionStartVerdict {
    pub additions: Vec<HookText>,
}

impl SessionStartVerdict {
    #[must_use]
    pub const fn pass() -> Self {
        Self {
            additions: Vec::new(),
        }
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserPromptVerdict {
    Pass {
        additions: Vec<HookText>,
    },
    Block {
        hook: String,
        origin: HookOrigin,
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PreToolVerdict {
    #[default]
    Pass,
    Ask {
        hook: String,
        origin: HookOrigin,
        reason: Option<String>,
    },
    Deny {
        hook: String,
        origin: HookOrigin,
        reason: String,
    },
    Rewrite {
        hook: String,
        origin: HookOrigin,
        arguments: String,
        ask: Option<(String, HookOrigin, Option<String>)>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostToolVerdict {
    pub additions: Vec<HookText>,
    pub filtered: Option<HookText>,
}

impl PostToolVerdict {
    #[must_use]
    pub const fn pass() -> Self {
        Self {
            additions: Vec::new(),
            filtered: None,
        }
    }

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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StopVerdict {
    #[default]
    Pass,
    Continue {
        hook: String,
        origin: HookOrigin,
        reason: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreCompactVerdict {
    pub instructions: Vec<HookText>,
}

impl PreCompactVerdict {
    #[must_use]
    pub const fn pass() -> Self {
        Self {
            instructions: Vec::new(),
        }
    }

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionEndVerdict;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotifyVerdict;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookFailureKind {
    SpawnFailed,
    Timeout,
    Exit,
    Signaled,
    BadOutput,
    Io,
    FilterTooLong,
    BadRewrite,
    Unsupported,
}

impl HookFailureKind {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookFailure {
    pub kind: HookFailureKind,
    pub detail: String,
}

impl HookFailure {
    #[must_use]
    pub fn new(kind: HookFailureKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: head_line(&detail.into()),
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.kind.name()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookFailureRecord {
    pub hook: String,
    pub origin: HookOrigin,
    pub failure: HookFailure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookReport<V> {
    pub verdict: V,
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
    #[must_use]
    pub const fn ok(verdict: V) -> Self {
        Self {
            verdict,
            failures: Vec::new(),
        }
    }

    #[must_use]
    pub const fn new(verdict: V, failures: Vec<HookFailureRecord>) -> Self {
        Self { verdict, failures }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookConfigError {
    BadName { why: &'static str },
    EmptyCommand,
    UnexpectedMatcher { event: HookEvent },
    BadTimeout { ms: u64 },
    BadEnvName { name: String },
    TooManyHooks { event: HookEvent, count: usize },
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookOrigin {
    #[default]
    User,
    Project,
}

impl HookOrigin {
    #[must_use]
    pub const fn is_user(&self) -> bool {
        matches!(self, Self::User)
    }

    #[must_use]
    pub const fn is_project(self) -> bool {
        matches!(self, Self::Project)
    }
}

#[must_use]
pub fn hook_label(name: &str, origin: HookOrigin) -> String {
    if origin.is_project() {
        format!("{name} (project)")
    } else {
        name.to_owned()
    }
}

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

    #[must_use]
    pub const fn with_origin(mut self, origin: HookOrigin) -> Self {
        self.origin = origin;
        self
    }

    #[must_use]
    pub const fn origin(&self) -> HookOrigin {
        self.origin
    }

    #[must_use]
    pub const fn is_project(&self) -> bool {
        self.origin.is_project()
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn event(&self) -> HookEvent {
        self.event
    }

    #[must_use]
    pub const fn matcher(&self) -> Option<&ToolMatcher> {
        self.matcher.as_ref()
    }

    #[must_use]
    pub fn command(&self) -> &[String] {
        &self.command
    }

    #[must_use]
    pub const fn timeout(&self) -> Millis {
        self.timeout
    }

    #[must_use]
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }
}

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

#[must_use]
pub fn hook_entry_said(text: &str) -> &str {
    text.split_once(", not from the user:\n")
        .map_or(text, |(_, rest)| rest)
}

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

#[must_use]
pub fn clean_instruction_line(text: &str) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_utf8(&collapsed, PRE_COMPACT_MAX_BYTES).0
}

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
