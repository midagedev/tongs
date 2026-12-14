//! Command-backed [`Hooks`] implementation: runs configured hook commands sequentially in config order using
//! allow-listed environment variables, JSON stdin/stdout protocol, bounded pipes, and process-group teardown.

use tokio_util::sync::CancellationToken;

use super::Hooks;
use super::process::{ProcessOutcome, run as run_process, run_with_limit};
use super::protocol::{
    RewriteAsk, SinglePostTool, SinglePreCompact, SinglePreTool, SingleSessionStart, SingleStop,
    SingleUserPrompt, decode_notify, decode_post_tool, decode_pre_compact, decode_pre_tool,
    decode_session_end, decode_session_start, decode_stop, decode_user_prompt, encode_notify,
    encode_post_tool, encode_pre_compact, encode_pre_tool, encode_session_end,
    encode_session_start, encode_stop, encode_user_prompt,
};
use super::types::{
    FILTER_OUTPUT_MAX_BYTES, HookConfigError, HookEvent, HookFailure, HookFailureKind,
    HookFailureRecord, HookOrigin, HookReport, HookSpec, HookText, MAX_HOOKS_PER_EVENT,
    NotifyInput, NotifyVerdict, PostToolInput, PostToolVerdict, PreCompactInput, PreCompactVerdict,
    PreToolInput, PreToolVerdict, RESULT_HEAD_MAX_BYTES, SessionEndInput, SessionEndVerdict,
    SessionStartInput, SessionStartVerdict, StopInput, StopVerdict, UserPromptInput,
    UserPromptVerdict, hook_label, truncate_utf8,
};
use crate::tools::{BoxFuture, Plan, ShellEnv};

/// [`Hooks`] runner that executes user-configured command hooks sequentially in config order.
#[derive(Clone, Debug)]
pub struct CommandHooks {
    session_start: Vec<HookSpec>,
    user_prompt: Vec<HookSpec>,
    pre_tool: Vec<HookSpec>,
    post_tool: Vec<HookSpec>,
    stop: Vec<HookSpec>,
    pre_compact: Vec<HookSpec>,
    session_end: Vec<HookSpec>,
    notify: Vec<HookSpec>,
    shell_env: ShellEnv,
}

impl CommandHooks {
    /// Builds a [`CommandHooks`] runner from validated hook specifications and the allow-listed shell environment.
    ///
    /// # Errors
    ///
    /// Returns [`HookConfigError::TooManyHooks`] if any single event has more than [`MAX_HOOKS_PER_EVENT`] hooks.
    pub fn new(specs: Vec<HookSpec>, shell_env: ShellEnv) -> Result<Self, HookConfigError> {
        let mut runner = Self {
            session_start: Vec::new(),
            user_prompt: Vec::new(),
            pre_tool: Vec::new(),
            post_tool: Vec::new(),
            stop: Vec::new(),
            pre_compact: Vec::new(),
            session_end: Vec::new(),
            notify: Vec::new(),
            shell_env,
        };
        for spec in specs {
            let event = spec.event();
            let list = runner.list_mut(event);
            list.push(spec);
            if list.len() > MAX_HOOKS_PER_EVENT {
                return Err(HookConfigError::TooManyHooks {
                    event,
                    count: list.len(),
                });
            }
        }
        Ok(runner)
    }

    /// Whether no hooks are configured on any event.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        HookEvent::ALL
            .into_iter()
            .all(|event| self.list(event).is_empty())
    }

    /// Configured hooks for `event` in execution order.
    #[must_use]
    pub fn list(&self, event: HookEvent) -> &[HookSpec] {
        match event {
            HookEvent::SessionStart => &self.session_start,
            HookEvent::UserPrompt => &self.user_prompt,
            HookEvent::PreTool => &self.pre_tool,
            HookEvent::PostTool => &self.post_tool,
            HookEvent::Stop => &self.stop,
            HookEvent::PreCompact => &self.pre_compact,
            HookEvent::SessionEnd => &self.session_end,
            HookEvent::Notify => &self.notify,
        }
    }

    fn list_mut(&mut self, event: HookEvent) -> &mut Vec<HookSpec> {
        match event {
            HookEvent::SessionStart => &mut self.session_start,
            HookEvent::UserPrompt => &mut self.user_prompt,
            HookEvent::PreTool => &mut self.pre_tool,
            HookEvent::PostTool => &mut self.post_tool,
            HookEvent::Stop => &mut self.stop,
            HookEvent::PreCompact => &mut self.pre_compact,
            HookEvent::SessionEnd => &mut self.session_end,
            HookEvent::Notify => &mut self.notify,
        }
    }

    /// Returns whether `spec` matches `plan` (non-matcher events always match).
    fn matches_plan(spec: &HookSpec, plan: &Plan) -> bool {
        spec.matcher().is_none_or(|matcher| matcher.matches(plan))
    }

    async fn run_session_start(
        &self,
        input: &SessionStartInput,
        cancel: &CancellationToken,
    ) -> HookReport<SessionStartVerdict> {
        let specs = self.list(HookEvent::SessionStart);
        if specs.is_empty() {
            return HookReport::default();
        }
        let payload = encode_session_start(input);
        let mut additions = Vec::new();
        let mut failures = Vec::new();
        for spec in specs {
            match run_process(
                spec,
                &input.ctx.work_folder,
                &self.shell_env,
                &payload,
                cancel,
            )
            .await
            {
                Ok(ProcessOutcome::Cancelled) => break,
                Ok(ProcessOutcome::Finished(raw)) => match decode_session_start(&raw) {
                    Ok(SingleSessionStart::Pass) => {}
                    Ok(SingleSessionStart::Add(text)) => additions.push(HookText {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        text,
                    }),
                    Err(failure) => failures.push(HookFailureRecord {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        failure,
                    }),
                },
                Err(failure) => failures.push(HookFailureRecord {
                    hook: spec.name().to_owned(),
                    origin: spec.origin(),
                    failure,
                }),
            }
        }
        HookReport::new(SessionStartVerdict { additions }, failures)
    }

    async fn run_user_prompt(
        &self,
        input: &UserPromptInput,
        cancel: &CancellationToken,
    ) -> HookReport<UserPromptVerdict> {
        let specs = self.list(HookEvent::UserPrompt);
        if specs.is_empty() {
            return HookReport::default();
        }
        let payload = encode_user_prompt(input);
        let mut additions = Vec::new();
        let mut failures = Vec::new();
        for spec in specs {
            match run_process(
                spec,
                &input.ctx.work_folder,
                &self.shell_env,
                &payload,
                cancel,
            )
            .await
            {
                Ok(ProcessOutcome::Cancelled) => break,
                Ok(ProcessOutcome::Finished(raw)) => match decode_user_prompt(spec.name(), &raw) {
                    Ok(SingleUserPrompt::Pass) => {}
                    Ok(SingleUserPrompt::Add(text)) => additions.push(HookText {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        text,
                    }),
                    Ok(SingleUserPrompt::Block(reason)) => {
                        return HookReport::new(
                            UserPromptVerdict::Block {
                                hook: spec.name().to_owned(),
                                origin: spec.origin(),
                                reason,
                            },
                            failures,
                        );
                    }
                    Err(failure) => failures.push(HookFailureRecord {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        failure,
                    }),
                },
                Err(failure) => failures.push(HookFailureRecord {
                    hook: spec.name().to_owned(),
                    origin: spec.origin(),
                    failure,
                }),
            }
        }
        HookReport::new(UserPromptVerdict::Pass { additions }, failures)
    }

    async fn run_pre_tool(
        &self,
        input: &PreToolInput,
        cancel: &CancellationToken,
    ) -> HookReport<PreToolVerdict> {
        let specs = self.list(HookEvent::PreTool);
        if specs.is_empty()
            || !specs
                .iter()
                .any(|spec| Self::matches_plan(spec, &input.plan))
        {
            return HookReport::default();
        }
        let payload = encode_pre_tool(input);
        let mut pending_ask: Option<(String, HookOrigin, Option<String>)> = None;
        let mut pending_rewrite: Option<(String, HookOrigin, String)> = None;
        let mut failures = Vec::new();
        for spec in specs {
            if !Self::matches_plan(spec, &input.plan) {
                continue;
            }
            match run_process(
                spec,
                &input.ctx.work_folder,
                &self.shell_env,
                &payload,
                cancel,
            )
            .await
            {
                Ok(ProcessOutcome::Cancelled) => break,
                Ok(ProcessOutcome::Finished(raw)) => match decode_pre_tool(spec.name(), &raw) {
                    Ok(SinglePreTool::Pass) => {}
                    Ok(SinglePreTool::Ask(reason)) => {
                        if pending_ask.is_none() {
                            pending_ask = Some((spec.name().to_owned(), spec.origin(), reason));
                        }
                    }
                    Ok(SinglePreTool::Rewrite { arguments, ask }) => {
                        if let Some((first, first_origin, _)) = &pending_rewrite {
                            let first_label = hook_label(first, *first_origin);
                            failures.push(HookFailureRecord {
                                hook: spec.name().to_owned(),
                                origin: spec.origin(),
                                failure: HookFailure::new(
                                    HookFailureKind::BadRewrite,
                                    format!(
                                        "at most one rewrite per call (already rewritten by hook {first_label})"
                                    ),
                                ),
                            });
                        } else {
                            pending_rewrite =
                                Some((spec.name().to_owned(), spec.origin(), arguments));
                        }
                        if let RewriteAsk::Ask(reason) = ask
                            && pending_ask.is_none()
                        {
                            pending_ask = Some((spec.name().to_owned(), spec.origin(), reason));
                        }
                    }
                    Ok(SinglePreTool::Deny(reason)) => {
                        return HookReport::new(
                            PreToolVerdict::Deny {
                                hook: spec.name().to_owned(),
                                origin: spec.origin(),
                                reason,
                            },
                            failures,
                        );
                    }
                    Err(failure) => failures.push(HookFailureRecord {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        failure,
                    }),
                },
                Err(failure) => failures.push(HookFailureRecord {
                    hook: spec.name().to_owned(),
                    origin: spec.origin(),
                    failure,
                }),
            }
        }
        let verdict = match (pending_rewrite, pending_ask) {
            (Some((hook, origin, arguments)), ask) => PreToolVerdict::Rewrite {
                hook,
                origin,
                arguments,
                ask,
            },
            (None, Some((hook, origin, reason))) => PreToolVerdict::Ask {
                hook,
                origin,
                reason,
            },
            (None, None) => PreToolVerdict::Pass,
        };
        HookReport::new(verdict, failures)
    }

    async fn run_post_tool(
        &self,
        input: &PostToolInput,
        cancel: &CancellationToken,
    ) -> HookReport<PostToolVerdict> {
        let specs = self.list(HookEvent::PostTool);
        if specs.is_empty()
            || !specs
                .iter()
                .any(|spec| Self::matches_plan(spec, &input.plan))
        {
            return HookReport::default();
        }
        let mut current = input.clone();
        let mut payload = encode_post_tool(&current);
        let mut filtered_by: Option<(String, HookOrigin)> = None;
        let mut additions = Vec::new();
        let mut failures = Vec::new();
        for spec in specs {
            if !Self::matches_plan(spec, &input.plan) {
                continue;
            }
            match run_with_limit(
                spec,
                &input.ctx.work_folder,
                &self.shell_env,
                &payload,
                FILTER_OUTPUT_MAX_BYTES,
                cancel,
            )
            .await
            {
                Ok(ProcessOutcome::Cancelled) => break,
                Ok(ProcessOutcome::Finished(raw)) => match decode_post_tool(&raw) {
                    Ok(SinglePostTool { replace, feedback }) => {
                        if let Some(replacement) = replace {
                            if current.is_error {
                                failures.push(HookFailureRecord {
                                    hook: spec.name().to_owned(),
                                    origin: spec.origin(),
                                    failure: HookFailure::new(
                                        HookFailureKind::BadOutput,
                                        "cannot replace an error tool result",
                                    ),
                                });
                            } else if replacement.len() > current.result_text.len() {
                                failures.push(HookFailureRecord {
                                    hook: spec.name().to_owned(),
                                    origin: spec.origin(),
                                    failure: HookFailure::new(
                                        HookFailureKind::FilterTooLong,
                                        format!(
                                            "returned {} bytes, longer than the {} byte result",
                                            replacement.len(),
                                            current.result_text.len()
                                        ),
                                    ),
                                });
                            } else {
                                let (head, truncated) =
                                    truncate_utf8(&replacement, RESULT_HEAD_MAX_BYTES);
                                current.result_bytes = replacement.len();
                                current.result_text = replacement;
                                current.result_head = head;
                                current.result_truncated = truncated;
                                filtered_by = Some((spec.name().to_owned(), spec.origin()));
                                payload = encode_post_tool(&current);
                            }
                        }
                        if let Some(text) = feedback {
                            additions.push(HookText {
                                hook: spec.name().to_owned(),
                                origin: spec.origin(),
                                text,
                            });
                        }
                    }
                    Err(failure) => failures.push(HookFailureRecord {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        failure,
                    }),
                },
                Err(failure) => failures.push(HookFailureRecord {
                    hook: spec.name().to_owned(),
                    origin: spec.origin(),
                    failure,
                }),
            }
        }
        let filtered = filtered_by.map(|(hook, origin)| HookText {
            hook,
            origin,
            text: current.result_text,
        });
        HookReport::new(
            PostToolVerdict {
                additions,
                filtered,
            },
            failures,
        )
    }

    async fn run_stop(
        &self,
        input: &StopInput,
        cancel: &CancellationToken,
    ) -> HookReport<StopVerdict> {
        let specs = self.list(HookEvent::Stop);
        if specs.is_empty() {
            return HookReport::default();
        }
        let payload = encode_stop(input);
        let mut failures = Vec::new();
        for spec in specs {
            match run_process(
                spec,
                &input.ctx.work_folder,
                &self.shell_env,
                &payload,
                cancel,
            )
            .await
            {
                Ok(ProcessOutcome::Cancelled) => break,
                Ok(ProcessOutcome::Finished(raw)) => match decode_stop(spec.name(), &raw) {
                    Ok(SingleStop::Pass) => {}
                    Ok(SingleStop::Continue(reason)) => {
                        return HookReport::new(
                            StopVerdict::Continue {
                                hook: spec.name().to_owned(),
                                origin: spec.origin(),
                                reason,
                            },
                            failures,
                        );
                    }
                    Err(failure) => failures.push(HookFailureRecord {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        failure,
                    }),
                },
                Err(failure) => failures.push(HookFailureRecord {
                    hook: spec.name().to_owned(),
                    origin: spec.origin(),
                    failure,
                }),
            }
        }
        HookReport::new(StopVerdict::Pass, failures)
    }

    async fn run_pre_compact(
        &self,
        input: &PreCompactInput,
        cancel: &CancellationToken,
    ) -> HookReport<PreCompactVerdict> {
        let specs = self.list(HookEvent::PreCompact);
        if specs.is_empty() {
            return HookReport::default();
        }
        let payload = encode_pre_compact(input);
        let mut instructions = Vec::new();
        let mut failures = Vec::new();
        for spec in specs {
            match run_process(
                spec,
                &input.ctx.work_folder,
                &self.shell_env,
                &payload,
                cancel,
            )
            .await
            {
                Ok(ProcessOutcome::Cancelled) => break,
                Ok(ProcessOutcome::Finished(raw)) => match decode_pre_compact(&raw) {
                    Ok(SinglePreCompact::Pass) => {}
                    Ok(SinglePreCompact::Instruction(text)) => instructions.push(HookText {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        text,
                    }),
                    Err(failure) => failures.push(HookFailureRecord {
                        hook: spec.name().to_owned(),
                        origin: spec.origin(),
                        failure,
                    }),
                },
                Err(failure) => failures.push(HookFailureRecord {
                    hook: spec.name().to_owned(),
                    origin: spec.origin(),
                    failure,
                }),
            }
        }
        HookReport::new(PreCompactVerdict { instructions }, failures)
    }

    async fn run_session_end(
        &self,
        input: &SessionEndInput,
        cancel: &CancellationToken,
    ) -> HookReport<SessionEndVerdict> {
        let specs = self.list(HookEvent::SessionEnd);
        if specs.is_empty() {
            return HookReport::default();
        }
        let payload = encode_session_end(input);
        let mut failures = Vec::new();
        for spec in specs {
            match run_process(
                spec,
                &input.ctx.work_folder,
                &self.shell_env,
                &payload,
                cancel,
            )
            .await
            {
                Ok(ProcessOutcome::Cancelled) => break,
                Ok(ProcessOutcome::Finished(raw)) => {
                    if let Err(failure) = decode_session_end(&raw) {
                        failures.push(HookFailureRecord {
                            hook: spec.name().to_owned(),
                            origin: spec.origin(),
                            failure,
                        });
                    }
                }
                Err(failure) => failures.push(HookFailureRecord {
                    hook: spec.name().to_owned(),
                    origin: spec.origin(),
                    failure,
                }),
            }
        }
        HookReport::new(SessionEndVerdict, failures)
    }

    async fn run_notify(
        &self,
        input: &NotifyInput,
        cancel: &CancellationToken,
    ) -> HookReport<NotifyVerdict> {
        let specs = self.list(HookEvent::Notify);
        if specs.is_empty() {
            return HookReport::default();
        }
        let payload = encode_notify(input);
        let mut failures = Vec::new();
        for spec in specs {
            match run_process(
                spec,
                &input.ctx.work_folder,
                &self.shell_env,
                &payload,
                cancel,
            )
            .await
            {
                Ok(ProcessOutcome::Cancelled) => break,
                Ok(ProcessOutcome::Finished(raw)) => {
                    if let Err(failure) = decode_notify(&raw) {
                        failures.push(HookFailureRecord {
                            hook: spec.name().to_owned(),
                            origin: spec.origin(),
                            failure,
                        });
                    }
                }
                Err(failure) => failures.push(HookFailureRecord {
                    hook: spec.name().to_owned(),
                    origin: spec.origin(),
                    failure,
                }),
            }
        }
        HookReport::new(NotifyVerdict, failures)
    }
}

impl Hooks for CommandHooks {
    fn has_hooks(&self, event: HookEvent) -> bool {
        !self.list(event).is_empty()
    }

    fn session_start<'a>(
        &'a self,
        input: &'a SessionStartInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionStartVerdict>> {
        Box::pin(self.run_session_start(input, cancel))
    }

    fn user_prompt<'a>(
        &'a self,
        input: &'a UserPromptInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<UserPromptVerdict>> {
        Box::pin(self.run_user_prompt(input, cancel))
    }

    fn pre_tool<'a>(
        &'a self,
        input: &'a PreToolInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreToolVerdict>> {
        Box::pin(self.run_pre_tool(input, cancel))
    }

    fn post_tool<'a>(
        &'a self,
        input: &'a PostToolInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PostToolVerdict>> {
        Box::pin(self.run_post_tool(input, cancel))
    }

    fn stop<'a>(
        &'a self,
        input: &'a StopInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<StopVerdict>> {
        Box::pin(self.run_stop(input, cancel))
    }

    fn pre_compact<'a>(
        &'a self,
        input: &'a PreCompactInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreCompactVerdict>> {
        Box::pin(self.run_pre_compact(input, cancel))
    }

    fn session_end<'a>(
        &'a self,
        input: &'a SessionEndInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionEndVerdict>> {
        Box::pin(self.run_session_end(input, cancel))
    }

    fn notify<'a>(
        &'a self,
        input: &'a NotifyInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<NotifyVerdict>> {
        Box::pin(self.run_notify(input, cancel))
    }
}
