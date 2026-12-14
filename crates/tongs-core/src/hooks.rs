//! Lifecycle hooks: typed host seam ([`Hooks`]) and command-backed runner ([`CommandHooks`]).
//!
//! Hooks run at eight closed lifecycle points ([`HookEvent`]): `session_start`, `user_prompt`, `pre_tool`, `post_tool`,
//! `stop`, `pre_compact`, `session_end`, and `notify`. Each event has its own verdict type so what a hook may decide is
//! enforced statically — in particular, [`PreToolVerdict`] has no `Allow` variant, so a hook can never widen admission
//! past the approval gate or the work-folder limit.
//!
//! This crate reads no config files and no process environment variables: hosts construct [`HookSpec`] values and pass
//! a [`ShellEnv`](crate::tools::ShellEnv) to [`CommandHooks`], or implement [`Hooks`] directly in-process.

mod command;
mod process;
mod protocol;
mod types;

use tokio_util::sync::CancellationToken;

use crate::tools::BoxFuture;

pub use command::CommandHooks;
pub use types::{
    CONTEXT_MAX_BYTES, CompactTrigger, DEFAULT_TIMEOUT, FILTER_OUTPUT_MAX_BYTES, HEAD_MAX_CHARS,
    HookConfigError, HookContext, HookEvent, HookFailure, HookFailureKind, HookFailureRecord,
    HookOrigin, HookReport, HookSpec, HookText, MAX_HOOKS_PER_EVENT, MAX_TIMEOUT, NAME_MAX,
    NOTIFY_DEFAULT_TIMEOUT, NotifyInput, NotifyKind, NotifyVerdict, OUTPUT_MAX_BYTES,
    PRE_COMPACT_MAX_BYTES, PostToolInput, PostToolVerdict, PreCompactInput, PreCompactVerdict,
    PreToolInput, PreToolVerdict, RESULT_HEAD_MAX_BYTES, SHUTDOWN_GRACE, STOP_RETURNS_MAX,
    SessionEndInput, SessionEndReason, SessionEndVerdict, SessionStartInput, SessionStartSource,
    SessionStartVerdict, StopInput, StopVerdict, UserPromptInput, UserPromptVerdict,
    clean_instruction_line, format_hook_entry_text, head_line, hook_entry_said, hook_label,
    sha256_hex, truncate_utf8,
};

/// Host seam for lifecycle hooks.
///
/// Hosts (the CLI, a desktop app, or a test harness) supply an implementation on
/// [`HarnessConfig`](crate::run::HarnessConfig). All methods default to a quiet pass so an in-process host may override
/// only the events it cares about (for example, only `pre_tool` as a host hook before approval).
///
/// # Cancel safety
///
/// Implementations must stop any in-flight work when `cancel` fires or when the returned future is dropped.
/// [`CommandHooks`] enforces this by killing the child's process group on cancellation, timeout, or drop.
pub trait Hooks: Send + Sync {
    /// Whether this implementation may do work on `event`.
    ///
    /// Returning `false` allows the harness to skip building hook inputs completely, guaranteeing zero overhead and
    /// byte-identical requests when hooks are unused.
    fn has_hooks(&self, _event: HookEvent) -> bool {
        false
    }

    /// Runs `session_start` hooks when a session starts, continues with a new prompt, or finishes compacting.
    fn session_start<'a>(
        &'a self,
        _input: &'a SessionStartInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionStartVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    /// Runs `user_prompt` hooks before a user prompt enters the journal.
    fn user_prompt<'a>(
        &'a self,
        _input: &'a UserPromptInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<UserPromptVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    /// Runs `pre_tool` hooks after planning a tool call and before the approval gate.
    fn pre_tool<'a>(
        &'a self,
        _input: &'a PreToolInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreToolVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    /// Runs `post_tool` hooks after a tool call finishes and produces its result.
    fn post_tool<'a>(
        &'a self,
        _input: &'a PostToolInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PostToolVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    /// Runs `stop` hooks when the model would end its turn.
    fn stop<'a>(
        &'a self,
        _input: &'a StopInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<StopVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    /// Runs `pre_compact` hooks before building a compaction summary request.
    fn pre_compact<'a>(
        &'a self,
        _input: &'a PreCompactInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreCompactVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    /// Runs `session_end` hooks when a session ends (observe only).
    fn session_end<'a>(
        &'a self,
        _input: &'a SessionEndInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionEndVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    /// Runs `notify` hooks when tongs starts waiting for the person (observation only; output ignored; never delays
    /// the turn when launched detached).
    fn notify<'a>(
        &'a self,
        _input: &'a NotifyInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<NotifyVerdict>> {
        Box::pin(async { HookReport::default() })
    }
}

/// Default no-op [`Hooks`] implementation: starts no process, allocates nothing, and leaves every request and journal
/// byte-identical.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoHooks;

impl Hooks for NoHooks {}

#[cfg(test)]
mod tests;
