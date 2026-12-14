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

pub trait Hooks: Send + Sync {
    fn has_hooks(&self, _event: HookEvent) -> bool {
        false
    }

    fn session_start<'a>(
        &'a self,
        _input: &'a SessionStartInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionStartVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    fn user_prompt<'a>(
        &'a self,
        _input: &'a UserPromptInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<UserPromptVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    fn pre_tool<'a>(
        &'a self,
        _input: &'a PreToolInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreToolVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    fn post_tool<'a>(
        &'a self,
        _input: &'a PostToolInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PostToolVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    fn stop<'a>(
        &'a self,
        _input: &'a StopInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<StopVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    fn pre_compact<'a>(
        &'a self,
        _input: &'a PreCompactInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreCompactVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    fn session_end<'a>(
        &'a self,
        _input: &'a SessionEndInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionEndVerdict>> {
        Box::pin(async { HookReport::default() })
    }

    fn notify<'a>(
        &'a self,
        _input: &'a NotifyInput,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<NotifyVerdict>> {
        Box::pin(async { HookReport::default() })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoHooks;

impl Hooks for NoHooks {}

#[cfg(test)]
mod tests;
