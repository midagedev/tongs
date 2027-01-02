use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::deadline::Stamp;
use super::error::RunError;
use super::repeats::{Check, Repeats};
use super::turn::{Run, VerifyError};
use crate::engine::{Call, CancellationToken, ToolName};
use crate::entry::{
    Entry, EntryBody, ErrorName, HookEffect, HookEffectEntry, NameError, PolicyEntry, PolicyEvent,
    StartedEntry, ToolEntry, ToolResult,
};
use crate::events::{ApprovalAnswer, CallOutcome, Event, HookOutcome, Refusal, Wait, preview};
use crate::hooks::{
    FILTER_OUTPUT_MAX_BYTES, HookEvent, HookFailureKind, HookOrigin, HookText, NotifyInput,
    NotifyKind, PostToolInput, PreToolInput, PreToolVerdict, RESULT_HEAD_MAX_BYTES, head_line,
    hook_label, truncate_utf8,
};
use crate::ids::EntryId;
use crate::image::{CheckedImage, ImagesFull, LabeledImage, ToolImage};
use crate::journal::{JournalError, Lost};
use crate::store::Durability;
use crate::todo;
use crate::tools::{
    Admission, Admitted, Allowance, Answer, ApprovalError, ApprovalRequest, Bar, Effect,
    FROZEN_ERROR_NAME, FROZEN_RESTORE_FAILED_NAME, FrozenRestoreError, FrozenVerdict,
    FrozenViolation, FrozenWatchError, Judgment, Plan, Prepared, ToolError, ToolOutput, Toolbox,
    does_nothing, said_of,
};
use crate::units::{Bytes, Millis};
use crate::workfolder::{WorkFolder, WorkFolderError, WorkPath};

pub(super) enum Halt {
    Rejected,
    Cancelled,
    RepeatLimit,
    Fail(RunError),
}

enum Outcome {
    Usable,
    Slip,
    Halt(Halt),
}

struct Answered {
    entry: Arc<Entry>,
    outcome: Outcome,
}

impl Answered {
    const fn usable(entry: Arc<Entry>) -> Self {
        Self {
            entry,
            outcome: Outcome::Usable,
        }
    }

    const fn halt(entry: Arc<Entry>, halt: Halt) -> Self {
        Self {
            entry,
            outcome: Outcome::Halt(halt),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Open {
    Slipping,
    Usable,
}

pub(super) enum Answering {
    Open(Open),
    Halted(Halt),
}

impl Open {
    fn after(self, outcome: Outcome) -> Answering {
        match outcome {
            Outcome::Usable => Answering::Open(Self::Usable),
            Outcome::Slip => Answering::Open(self),
            Outcome::Halt(halt) => Answering::Halted(halt),
        }
    }
}

pub(super) struct TurnCalls {
    first: Call,
    rest: std::vec::IntoIter<Call>,
}

impl TurnCalls {
    pub(super) fn of(calls: Vec<Call>) -> Option<Self> {
        let mut rest = calls.into_iter();
        let first = rest.next()?;
        Some(Self { first, rest })
    }
}

pub(super) struct Called {
    pub(super) last: Arc<Entry>,
    pub(super) came: Answering,
}

struct Named {
    name: ErrorName,
    for_model: String,
    refusal: Refusal,
}

impl Named {
    fn of(error: &ToolError) -> Result<Self, NameError> {
        let name = ErrorName::new(error.name())?;
        let text = error.for_model();
        let for_model = text
            .strip_prefix(error.name())
            .and_then(|rest| rest.strip_prefix(": "))
            .unwrap_or(&text)
            .to_owned();
        Ok(Self {
            name,
            for_model,
            refusal: Refusal::of(error),
        })
    }

    fn repeat(limit: u32, call: &Call) -> Result<Self, NameError> {
        let way_on = if does_nothing(call.name.as_str(), &call.arguments) {
            "it does nothing, so act on the plan you already have instead of calling again"
        } else {
            "use the result you have or change the call"
        };
        Ok(Self {
            name: ErrorName::new(REPEAT_BLOCKED)?,
            for_model: format!(
                "this call, with these arguments, gave the same result {limit} times in a row, so it was not run \
                 again; {way_on}. The same call once more ends the run."
            ),
            refusal: Refusal::of(&format!(
                "repeat_blocked: the model made the same call with the same result {limit} times in a row, so it \
                 was not run again — the same call once more ends the run"
            )),
        })
    }

    fn cut_call() -> Result<Self, NameError> {
        Ok(Self {
            name: ErrorName::new(CUT_CALL)?,
            for_model: "your answer was cut at the server's length limit, so this call was not run: its arguments may be \
                        cut too; make the call again, whole"
                .to_owned(),
            refusal: Refusal::of(&"cut_call: the answer was cut at the server's length limit, so this call was not run \
                                  — the model can make it again, whole"),
        })
    }

    fn turn_limit(turns: u32) -> Result<Self, NameError> {
        Ok(Self {
            name: ErrorName::new(TURN_LIMIT)?,
            for_model: format!(
                "this run has reached its limit of {turns} turns, so this call was not run; do not call a tool, say \
                 what is done, what is not, and the next step."
            ),
            refusal: Refusal::of(&format!(
                "turn_limit: the run reached its limit of {turns} turns, so this call was not run — send a message \
                 to go on"
            )),
        })
    }

    fn frozen(violation: &FrozenViolation) -> Result<Self, NameError> {
        Ok(Self {
            name: ErrorName::new(FROZEN_ERROR_NAME)?,
            for_model: violation.model_message(),
            refusal: violation.refusal(),
        })
    }

    fn frozen_baseline_failed(error: &FrozenWatchError) -> Result<Self, NameError> {
        let refusal = Refusal::of(error);
        let raw_name = refusal.name().unwrap_or("frozen_baseline_failed");
        Ok(Self {
            name: ErrorName::new(raw_name)?,
            for_model: refusal.what().to_owned(),
            refusal,
        })
    }

    fn frozen_restore_failed(error: &FrozenRestoreError) -> Result<Self, NameError> {
        let text = error.to_string();
        let for_model = text
            .strip_prefix(FROZEN_RESTORE_FAILED_NAME)
            .and_then(|rest| rest.strip_prefix(": "))
            .unwrap_or(&text)
            .to_owned();
        Ok(Self {
            name: ErrorName::new(FROZEN_RESTORE_FAILED_NAME)?,
            for_model,
            refusal: Refusal::of(error),
        })
    }
}

fn rewrite(toolbox: &Toolbox, original: &Prepared, arguments: &str) -> Result<Prepared, ToolError> {
    let rewritten = toolbox.prepare(original.plan().tool().as_str(), arguments)?;
    stays_where_the_model_asked(toolbox.cx().work(), original.plan(), rewritten.plan())?;
    Ok(rewritten)
}

fn stays_where_the_model_asked(
    work: &WorkFolder,
    original: &Plan,
    rewritten: &Plan,
) -> Result<(), WorkFolderError> {
    for effect in rewritten.effects() {
        let path = match effect {
            Effect::ReadOutside(path) => path,
            Effect::Write(path) if path.is_shared_temp() => path,
            Effect::Read(_)
            | Effect::Write(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => continue,
        };
        if !original.effects().contains(effect) {
            return match work.resolve(path.requested()) {
                Err(outside) => Err(outside),
                Ok(_) => Err(WorkFolderError::Changed {
                    requested: path.requested().to_owned(),
                }),
            };
        }
    }
    Ok(())
}

fn planned_file_mutation_targets(effects: &[Effect]) -> Option<Vec<WorkPath>> {
    if effects.is_empty() {
        return None;
    }
    let mut targets = Vec::new();
    for effect in effects {
        match effect {
            Effect::Read(_) | Effect::ReadOutside(_) => {}
            Effect::Write(path) => targets.push(path.clone()),
            Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => return None,
        }
    }
    (!targets.is_empty()).then_some(targets)
}

const REPEAT_BLOCKED: &str = "repeat_blocked";
const TURN_LIMIT: &str = "turn_limit";
const CUT_CALL: &str = "cut_call";

enum Kept {
    Images(Vec<ToolImage>),
    NoBlobStore,
    Full(ImagesFull),
}

enum Asked {
    Allowed(Allowance),
    Rejected(String),
    Withdrawn,
    Failed(String),
}

impl Run<'_, '_> {
    pub(super) async fn calls(
        &mut self,
        assistant: &Arc<Entry>,
        calls: TurnCalls,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
    ) -> Result<Called, RunError> {
        let TurnCalls { first, mut rest } = calls;
        repeats.model_turn();
        let start = Answering::Open(Open::Slipping);
        let mut post_additions: Vec<(ToolName, HookText)> = Vec::new();
        self.time_stamp = Stamp::of_turn(rest.len() == 0);
        let (mut last, mut came) = self
            .next(
                assistant.id,
                &first,
                start,
                cancel,
                repeats,
                &mut post_additions,
            )
            .await?;
        while let Some(call) = rest.next() {
            self.time_stamp = self.time_stamp.at_call(rest.len() == 0);
            (last, came) = self
                .next(
                    assistant.id,
                    &call,
                    came,
                    cancel,
                    repeats,
                    &mut post_additions,
                )
                .await?;
        }
        self.time_stamp = Stamp::Settled;
        if matches!(came, Answering::Open(_) | Answering::Halted(Halt::Rejected))
            && !cancel.is_cancelled()
        {
            for (tool, addition) in post_additions {
                last = self
                    .append_hook_addition(HookEvent::PostTool, Some(tool), addition)
                    .await?;
            }
        }
        Ok(Called { last, came })
    }

    pub(super) async fn limited(
        &mut self,
        calls: TurnCalls,
        turns: u32,
    ) -> Result<Arc<Entry>, RunError> {
        self.not_run(calls, || Named::turn_limit(turns)).await
    }

    pub(super) async fn cut(&mut self, calls: TurnCalls) -> Result<Arc<Entry>, RunError> {
        self.not_run(calls, Named::cut_call).await
    }

    async fn not_run(
        &mut self,
        calls: TurnCalls,
        named: impl Fn() -> Result<Named, NameError>,
    ) -> Result<Arc<Entry>, RunError> {
        let TurnCalls { first, mut rest } = calls;
        self.time_stamp = Stamp::of_turn(rest.len() == 0);
        let mut last = self.failed(&first, named()?, None, false).await?;
        while let Some(call) = rest.next() {
            self.time_stamp = self.time_stamp.at_call(rest.len() == 0);
            last = self.failed(&call, named()?, None, false).await?;
        }
        self.time_stamp = Stamp::Settled;
        Ok(last)
    }

    async fn next(
        &mut self,
        assistant: EntryId,
        call: &Call,
        answering: Answering,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
        post_additions: &mut Vec<(ToolName, HookText)>,
    ) -> Result<(Arc<Entry>, Answering), RunError> {
        match answering {
            Answering::Open(open) => {
                let answered = self
                    .call(assistant, call, cancel, repeats, post_additions)
                    .await?;
                Ok((answered.entry, open.after(answered.outcome)))
            }
            Answering::Halted(halt) => {
                let entry = self.halted(call, &halt).await?;
                Ok((entry, Answering::Halted(halt)))
            }
        }
    }

    async fn halted(&mut self, call: &Call, halt: &Halt) -> Result<Arc<Entry>, RunError> {
        let (result, outcome) = match halt {
            Halt::Cancelled => (ToolResult::Cancelled, CallOutcome::Cancelled { took: None }),
            Halt::Rejected | Halt::RepeatLimit | Halt::Fail(_) => {
                (ToolResult::NotRun, CallOutcome::NotRun)
            }
        };
        self.finish(call, result, outcome, FinishExtras::NONE, false)
            .await
    }

    async fn cancelled_before_run(&mut self, call: &Call) -> Result<Answered, RunError> {
        let outcome = CallOutcome::Cancelled { took: None };
        let entry = self
            .finish(
                call,
                ToolResult::Cancelled,
                outcome,
                FinishExtras::NONE,
                false,
            )
            .await?;
        Ok(Answered::halt(entry, Halt::Cancelled))
    }

    async fn call(
        &mut self,
        assistant: EntryId,
        call: &Call,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
        post_additions: &mut Vec<(ToolName, HookText)>,
    ) -> Result<Answered, RunError> {
        if cancel.is_cancelled() {
            return self.cancelled_before_run(call).await;
        }
        match repeats.check(call) {
            Check::Run => {}
            Check::Block => {
                self.ctx.events.send(Event::RepeatBlocked {
                    call: call.id.clone(),
                    tool: call.name.clone(),
                });
                let limit = repeats.limit();
                let entry = self
                    .failed(call, Named::repeat(limit, call)?, None, false)
                    .await?;
                return Ok(Answered::usable(entry));
            }
            Check::Stop => {
                let entry = self
                    .finish(
                        call,
                        ToolResult::NotRun,
                        CallOutcome::NotRun,
                        FinishExtras::NONE,
                        false,
                    )
                    .await?;
                return Ok(Answered::halt(entry, Halt::RepeatLimit));
            }
        }
        let Some(toolbox) = self.state.tools.toolbox() else {
            let unknown = ToolError::UnknownTool {
                name: call.name.as_str().to_owned(),
                known: Vec::new(),
            };
            return self.not_planned(call, &unknown, repeats).await;
        };
        let mut prepared = match toolbox.prepare(call.name.as_str(), &call.arguments) {
            Ok(prepared) => prepared,
            Err(error) => return self.not_planned(call, &error, repeats).await,
        };
        self.ctx.events.send(Event::CallPlanned {
            call: call.id.clone(),
            tool: call.name.clone(),
            effects: prepared.plan().effects().to_vec(),
        });
        let mode = toolbox.gate().mode();
        self.state.record_mode(self.ctx.seats, mode).await?;
        let pre_verdict = Box::pin(self.run_pre_tool_hooks(call, prepared.plan(), cancel)).await;
        if cancel.is_cancelled() {
            return self.cancelled_before_run(call).await;
        }
        if let PreToolVerdict::Rewrite {
            hook,
            origin,
            arguments,
            ..
        } = &pre_verdict
        {
            let rewritten = rewrite(&toolbox, &prepared, arguments);
            match Box::pin(
                self.apply_pre_tool_rewrite(call, hook, *origin, arguments, rewritten, repeats),
            )
            .await?
            {
                Ok(rewritten) => prepared = rewritten,
                Err(denied) => return Ok(denied),
            }
        }
        let allowance = match toolbox
            .gate()
            .judge_with_hook(prepared.plan(), mode, &pre_verdict)
        {
            Judgment::Settled(Admission::Allowed(allowance)) => allowance,
            Judgment::Settled(Admission::Rejected { why, remembered }) => {
                return self.rejected(call, why, remembered, repeats).await;
            }
            Judgment::Settled(Admission::Barred(bar)) => {
                return self
                    .not_planned(call, &ToolError::Barred(bar), repeats)
                    .await;
            }
            Judgment::Ask(request) => match self.ask(&toolbox, call, request, cancel).await {
                Asked::Allowed(allowance) => allowance,
                Asked::Rejected(why) => return self.rejected(call, why, false, repeats).await,
                Asked::Withdrawn => return self.cancelled_before_run(call).await,
                Asked::Failed(detail) => {
                    let entry = self
                        .finish(
                            call,
                            ToolResult::NotRun,
                            CallOutcome::NotRun,
                            FinishExtras::NONE,
                            false,
                        )
                        .await?;
                    let failed = RunError::ApprovalTransport { detail };
                    return Ok(Answered::halt(entry, Halt::Fail(failed)));
                }
            },
        };
        let post_plan = self
            .ctx
            .seats
            .hooks
            .has_hooks(HookEvent::PostTool)
            .then(|| prepared.plan().clone());
        let admitted = Admitted::by(prepared, allowance);
        Box::pin(self.execute(
            assistant,
            call,
            &toolbox,
            admitted,
            post_plan,
            cancel,
            repeats,
            post_additions,
        ))
        .await
    }

    async fn run_pre_tool_hooks(
        &self,
        call: &Call,
        plan: &Plan,
        cancel: &CancellationToken,
    ) -> PreToolVerdict {
        if !self.ctx.seats.hooks.has_hooks(HookEvent::PreTool) {
            return PreToolVerdict::Pass;
        }
        let tool_input = parse_tool_input(&call.arguments);
        let input = PreToolInput {
            ctx: self.hook_context(),
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            tool_input,
            plan: plan.clone(),
        };
        let report = self.ctx.seats.hooks.pre_tool(&input, cancel).await;
        self.emit_hook_failures(HookEvent::PreTool, Some(&call.name), report.failures);
        if cancel.is_cancelled() {
            return PreToolVerdict::Pass;
        }
        match &report.verdict {
            PreToolVerdict::Pass | PreToolVerdict::Rewrite { ask: None, .. } => {}
            PreToolVerdict::Ask {
                hook,
                origin,
                reason,
            } => {
                self.ctx.events.send(Event::Hooked {
                    event: HookEvent::PreTool,
                    hook: hook.clone(),
                    origin: *origin,
                    tool: Some(call.name.clone()),
                    entry: None,
                    outcome: HookOutcome::Asked {
                        head: reason.as_deref().map(head_line),
                    },
                });
            }
            PreToolVerdict::Deny {
                hook,
                origin,
                reason,
            } => {
                self.ctx.events.send(Event::Hooked {
                    event: HookEvent::PreTool,
                    hook: hook.clone(),
                    origin: *origin,
                    tool: Some(call.name.clone()),
                    entry: None,
                    outcome: HookOutcome::Denied {
                        head: head_line(reason),
                    },
                });
            }
            PreToolVerdict::Rewrite {
                ask: Some((ask_hook, ask_origin, reason)),
                ..
            } => {
                self.ctx.events.send(Event::Hooked {
                    event: HookEvent::PreTool,
                    hook: ask_hook.clone(),
                    origin: *ask_origin,
                    tool: Some(call.name.clone()),
                    entry: None,
                    outcome: HookOutcome::Asked {
                        head: reason.as_deref().map(head_line),
                    },
                });
            }
        }
        report.verdict
    }

    async fn apply_pre_tool_rewrite(
        &mut self,
        call: &Call,
        hook: &str,
        origin: HookOrigin,
        arguments: &str,
        rewritten: Result<Prepared, ToolError>,
        repeats: &mut Repeats,
    ) -> Result<Result<Prepared, Answered>, RunError> {
        match rewritten {
            Ok(rewritten) => {
                self.append_side(EntryBody::HookEffect(HookEffectEntry {
                    effect: HookEffect::ToolRewritten {
                        call: call.id.clone(),
                        hook: hook.to_owned(),
                        origin,
                        original_arguments: call.arguments.clone(),
                        rewritten_arguments: arguments.to_owned(),
                    },
                }))
                .await?;
                self.ctx.events.send(Event::CallPlanned {
                    call: call.id.clone(),
                    tool: call.name.clone(),
                    effects: rewritten.plan().effects().to_vec(),
                });
                self.ctx.events.send(Event::Hooked {
                    event: HookEvent::PreTool,
                    hook: hook.to_owned(),
                    origin,
                    tool: Some(call.name.clone()),
                    entry: None,
                    outcome: HookOutcome::Rewritten {
                        call: call.id.clone(),
                        rewritten_arguments: arguments.to_owned(),
                    },
                });
                Ok(Ok(rewritten))
            }
            Err(error) => {
                self.ctx.events.send(Event::Hooked {
                    event: HookEvent::PreTool,
                    hook: hook.to_owned(),
                    origin,
                    tool: Some(call.name.clone()),
                    entry: None,
                    outcome: HookOutcome::Failed {
                        error: HookFailureKind::BadRewrite,
                        detail: error.to_string(),
                    },
                });
                let bar = Bar::DeniedByHook {
                    hook: hook_label(hook, origin),
                    reason: format!("rewritten arguments rejected ({}): {error}", error.name()),
                };
                let denied = self
                    .not_planned(call, &ToolError::Barred(bar), repeats)
                    .await?;
                Ok(Err(denied))
            }
        }
    }

    async fn apply_post_tool_output_hooks(
        &self,
        call: &Call,
        plan: Option<Plan>,
        text: &mut String,
        exit: Option<i32>,
        cancel: &CancellationToken,
        post_additions: &mut Vec<(ToolName, HookText)>,
    ) -> Option<(String, HookOrigin, String)> {
        let plan = plan?;
        if cancel.is_cancelled() || !self.ctx.seats.hooks.has_hooks(HookEvent::PostTool) {
            return None;
        }
        let (result_head, result_truncated) = truncate_utf8(text, RESULT_HEAD_MAX_BYTES);
        let (result_text, _) = truncate_utf8(text, FILTER_OUTPUT_MAX_BYTES);
        let input = PostToolInput {
            ctx: self.hook_context(),
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            tool_input: parse_tool_input(plan.arguments()),
            plan,
            result_head,
            result_bytes: text.len(),
            result_text,
            result_truncated,
            exit,
            is_error: false,
            error_name: None,
        };
        let report = self.ctx.seats.hooks.post_tool(&input, cancel).await;
        self.emit_hook_failures(HookEvent::PostTool, Some(&call.name), report.failures);
        if cancel.is_cancelled() {
            return None;
        }
        let mut filtered_record = None;
        if let Some(HookText {
            hook,
            origin,
            text: replacement,
        }) = report.verdict.filtered
        {
            if replacement.len() > text.len() {
                self.ctx.events.send(Event::Hooked {
                    event: HookEvent::PostTool,
                    hook,
                    origin,
                    tool: Some(call.name.clone()),
                    entry: None,
                    outcome: HookOutcome::Failed {
                        error: HookFailureKind::FilterTooLong,
                        detail: format!(
                            "returned {} bytes, longer than the {} byte result",
                            replacement.len(),
                            text.len()
                        ),
                    },
                });
            } else {
                let original_bytes = text.len();
                let filtered_bytes = replacement.len();
                let original = std::mem::replace(text, replacement);
                self.ctx.events.send(Event::Hooked {
                    event: HookEvent::PostTool,
                    hook: hook.clone(),
                    origin,
                    tool: Some(call.name.clone()),
                    entry: None,
                    outcome: HookOutcome::Filtered {
                        call: call.id.clone(),
                        original_bytes,
                        filtered_bytes,
                    },
                });
                filtered_record = Some((hook, origin, original));
            }
        }
        for addition in report.verdict.additions {
            post_additions.push((call.name.clone(), addition));
        }
        filtered_record
    }

    async fn run_post_tool_error_hooks(
        &self,
        call: &Call,
        plan: Option<Plan>,
        result: &ToolResult,
        cancel: &CancellationToken,
        post_additions: &mut Vec<(ToolName, HookText)>,
    ) {
        let Some(plan) = plan else {
            return;
        };
        if cancel.is_cancelled() || !self.ctx.seats.hooks.has_hooks(HookEvent::PostTool) {
            return;
        }
        let (result_head, result_text, result_bytes, result_truncated, error_name) = match result {
            ToolResult::Error { name, message } => {
                let (head, truncated) = truncate_utf8(message, RESULT_HEAD_MAX_BYTES);
                let (bounded, _) = truncate_utf8(message, FILTER_OUTPUT_MAX_BYTES);
                (
                    head,
                    bounded,
                    message.len(),
                    truncated,
                    Some(name.as_str().to_owned()),
                )
            }
            ToolResult::Rejected { why } => {
                let text = why.as_deref().unwrap_or("");
                let (head, truncated) = truncate_utf8(text, RESULT_HEAD_MAX_BYTES);
                let (bounded, _) = truncate_utf8(text, FILTER_OUTPUT_MAX_BYTES);
                (
                    head,
                    bounded,
                    text.len(),
                    truncated,
                    Some("rejected".to_owned()),
                )
            }
            ToolResult::Output { .. }
            | ToolResult::Cancelled
            | ToolResult::NotRun
            | ToolResult::Interrupted => return,
        };
        let input = PostToolInput {
            ctx: self.hook_context(),
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            tool_input: parse_tool_input(plan.arguments()),
            plan,
            result_head,
            result_bytes,
            result_text,
            result_truncated,
            exit: None,
            is_error: true,
            error_name,
        };
        let report = self.ctx.seats.hooks.post_tool(&input, cancel).await;
        self.emit_hook_failures(HookEvent::PostTool, Some(&call.name), report.failures);
        if cancel.is_cancelled() {
            return;
        }
        for addition in report.verdict.additions {
            post_additions.push((call.name.clone(), addition));
        }
    }

    async fn ask(
        &self,
        toolbox: &Toolbox,
        call: &Call,
        request: ApprovalRequest,
        cancel: &CancellationToken,
    ) -> Asked {
        let request = Arc::new(request);
        self.ctx.events.send(Event::ApprovalRequested {
            call: call.id.clone(),
            request: Arc::clone(&request),
        });
        if self.ctx.seats.hooks.has_hooks(HookEvent::Notify) {
            let reason = match request.hook_ask() {
                Some((hook, Some(why))) => format!("hook {hook} asks: {why}"),
                Some((hook, None)) => format!("hook {hook} asks for {}", call.name.as_str()),
                None => match request.effects().first() {
                    Some(effect) => format!("{}: {}", call.name.as_str(), effect.describe()),
                    None => format!("approval needed for {}", call.name.as_str()),
                },
            };
            let input = NotifyInput {
                ctx: self.hook_context(),
                kind: NotifyKind::Approval,
                session_name: self.state.journal.session().to_string(),
                reason: head_line(&reason),
            };
            self.ctx
                .events
                .spawn_notify(Arc::clone(&self.ctx.seats.hooks), input);
        }
        self.ctx.events.send(Event::Waiting {
            wait: Wait::Approval {
                call: call.id.clone(),
            },
            since: self.ctx.seats.clock.now(),
        });
        let (asked, answer) = match toolbox.gate().ask(&request, cancel).await {
            Ok(Answer::Allowed(allowance)) => (
                Asked::Allowed(allowance.clone()),
                ApprovalAnswer::Allowed(allowance),
            ),
            Ok(Answer::Rejected { why }) => (
                Asked::Rejected(why.clone()),
                ApprovalAnswer::Rejected { why },
            ),
            Err(ApprovalError::Cancelled) => (Asked::Withdrawn, ApprovalAnswer::Withdrawn),
            Err(ApprovalError::Transport { detail }) => {
                let refusal = Refusal::of(&ApprovalError::Transport {
                    detail: detail.clone(),
                });
                (Asked::Failed(detail), ApprovalAnswer::Failed { refusal })
            }
        };
        self.ctx.events.send(Event::ApprovalDecided {
            call: call.id.clone(),
            answer,
        });
        asked
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "call execution threads plan, cancellation, repeats, and turn post-hook additions without boxing"
    )]
    async fn execute(
        &mut self,
        assistant: EntryId,
        call: &Call,
        toolbox: &Toolbox,
        admitted: Admitted,
        post_plan: Option<Plan>,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
        post_additions: &mut Vec<(ToolName, HookText)>,
    ) -> Result<Answered, RunError> {
        if let Allowance::Always(key) = admitted.allowance() {
            for part in key.parts() {
                self.append_side(EntryBody::Policy(PolicyEntry {
                    event: PolicyEvent::Always {
                        tool: call.name.clone(),
                        key: part.to_string(),
                    },
                }))
                .await?;
            }
        }
        let effectful = admitted
            .plan()
            .effects()
            .iter()
            .any(Effect::is_beyond_reading);
        if effectful {
            self.append_side(EntryBody::Started(StartedEntry {
                entry: assistant,
                call: call.id.clone(),
            }))
            .await?;
        }
        let since = self.ctx.seats.clock.now();
        self.ctx.events.send(Event::CallStarted {
            call: call.id.clone(),
            tool: call.name.clone(),
            allowance: admitted.allowance().clone(),
        });
        self.ctx.events.send(Event::Waiting {
            wait: Wait::Tool {
                call: call.id.clone(),
            },
            since,
        });
        let approved_targets = planned_file_mutation_targets(admitted.plan().effects());
        let site = self.made.site(
            self.state.journal.session(),
            self.ctx.seats.clock.now(),
            call.name.as_str(),
        );
        let ran = toolbox.run_at(admitted, site, cancel).await;
        self.made.answered(call.name.as_str());
        let took = Millis::new(self.ctx.seats.clock.now().get().saturating_sub(since.get()));
        let refresh = ran.is_ok().then_some(approved_targets).flatten();
        match self.verify_frozen(refresh).await {
            Ok(FrozenVerdict::Clean) => {}
            Ok(FrozenVerdict::Violated(violation)) => {
                let named = Named::frozen(&violation)?;
                if matches!(ran, Err(ToolError::Cancelled { .. })) {
                    let entry = self.failed(call, named, Some(took), effectful).await?;
                    return Ok(Answered::halt(entry, Halt::Cancelled));
                }
                let result = error_result(&named);
                repeats.record(call, &result);
                let entry = self.failed(call, named, Some(took), effectful).await?;
                self.run_post_tool_error_hooks(call, post_plan, &result, cancel, post_additions)
                    .await;
                if cancel.is_cancelled() {
                    return Ok(Answered::halt(entry, Halt::Cancelled));
                }
                return Ok(Answered::usable(entry));
            }
            Err(VerifyError::Restore(restore_err)) => {
                let named = Named::frozen_restore_failed(&restore_err)?;
                let entry = self.failed(call, named, Some(took), effectful).await?;
                return Ok(Answered::halt(
                    entry,
                    Halt::Fail(RunError::FrozenRestore(restore_err)),
                ));
            }
            Err(VerifyError::Baseline(baseline_err)) => {
                let named = Named::frozen_baseline_failed(&baseline_err)?;
                let entry = self.failed(call, named, Some(took), effectful).await?;
                return Ok(Answered::halt(
                    entry,
                    Halt::Fail(RunError::FrozenBaseline(baseline_err)),
                ));
            }
        }
        match ran {
            Ok(output) => {
                self.finish_output(
                    call,
                    output,
                    took,
                    effectful,
                    post_plan,
                    cancel,
                    repeats,
                    post_additions,
                )
                .await
            }
            Err(ToolError::Cancelled { .. }) => {
                let outcome = CallOutcome::Cancelled { took: Some(took) };
                let entry = self
                    .finish(
                        call,
                        ToolResult::Cancelled,
                        outcome,
                        FinishExtras::NONE,
                        effectful,
                    )
                    .await?;
                Ok(Answered::halt(entry, Halt::Cancelled))
            }
            Err(error) => {
                let named = Named::of(&error)?;
                let result = error_result(&named);
                repeats.record(call, &result);
                let entry = self.failed(call, named, Some(took), effectful).await?;
                self.run_post_tool_error_hooks(call, post_plan, &result, cancel, post_additions)
                    .await;
                Ok(Answered::usable(entry))
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "output finalisation threads post-hook plan, cancellation, repeats, and turn feedback without boxing"
    )]
    async fn finish_output(
        &mut self,
        call: &Call,
        output: ToolOutput,
        took: Millis,
        effectful: bool,
        post_plan: Option<Plan>,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
        post_additions: &mut Vec<(ToolName, HookText)>,
    ) -> Result<Answered, RunError> {
        let mut output = self.todo_answered(output);
        if let Some(named) = self.grant_of(&output).await? {
            let result = error_result(&named);
            repeats.record(call, &result);
            let entry = self.failed(call, named, Some(took), effectful).await?;
            self.run_post_tool_error_hooks(call, post_plan, &result, cancel, post_additions)
                .await;
            return Ok(Answered::usable(entry));
        }
        let exit = output.exit();
        if let Some(post) = output.post() {
            self.ctx.events.send(Event::Posted {
                call: call.id.clone(),
                turn: post.turn,
                text: Arc::from(post.text.as_str()),
            });
        }
        let check = output.check().cloned();
        let said = output.said().clone();
        let change = output.take_change();
        let todo = output.todo().cloned();
        let (mut text, shown) = output.into_parts();
        let kept = self.keep_images(shown).await?;
        let (result, outcome, filtered_record) = match kept {
            Kept::Images(images) => {
                let filtered_record = self
                    .apply_post_tool_output_hooks(
                        call,
                        post_plan,
                        &mut text,
                        exit,
                        cancel,
                        post_additions,
                    )
                    .await;
                // WHY: the person reads what the hook left, as the model does and as a reopened session shows it.
                let said = if filtered_record.is_some() && call.name.as_str() == "shell" {
                    said_of(&text, exit)
                } else {
                    said
                };
                let outcome = CallOutcome::Output {
                    exit,
                    bytes: Bytes::of_len(text.len()),
                    preview: preview(&text),
                    took,
                    images: images.iter().map(ToolImage::image).collect(),
                    said,
                };
                (
                    ToolResult::Output {
                        text,
                        exit,
                        images,
                        check,
                    },
                    outcome,
                    filtered_record,
                )
            }
            Kept::NoBlobStore => {
                let named = Named::of(&ToolError::NoBlobStore)?;
                let result = error_result(&named);
                repeats.record(call, &result);
                let entry = self.failed(call, named, Some(took), effectful).await?;
                self.run_post_tool_error_hooks(call, post_plan, &result, cancel, post_additions)
                    .await;
                return Ok(Answered::usable(entry));
            }
            Kept::Full(room) => {
                let named = Named::of(&ToolError::TooManyImages { room })?;
                let result = error_result(&named);
                repeats.record(call, &result);
                let entry = self.failed(call, named, Some(took), effectful).await?;
                self.run_post_tool_error_hooks(call, post_plan, &result, cancel, post_additions)
                    .await;
                return Ok(Answered::usable(entry));
            }
        };
        repeats.record(call, &result);
        if let Some((hook, origin, original)) = filtered_record {
            self.append_side(EntryBody::HookEffect(HookEffectEntry {
                effect: HookEffect::ToolFiltered {
                    call: call.id.clone(),
                    hook,
                    origin,
                    original,
                },
            }))
            .await?;
        }
        let extras = FinishExtras { change, todo };
        let entry = self
            .finish(call, result, outcome, extras, effectful)
            .await?;
        if cancel.is_cancelled() {
            return Ok(Answered::halt(entry, Halt::Cancelled));
        }
        Ok(Answered::usable(entry))
    }

    fn todo_answered(&self, output: ToolOutput) -> ToolOutput {
        let Some(list) = output.todo().map(Arc::clone) else {
            return output;
        };
        let before = self.state.todo.standing();
        output.with_text(todo::answer(&list, before.list()))
    }

    async fn grant_of(&mut self, output: &ToolOutput) -> Result<Option<Named>, RunError> {
        self.apply_grant_dir(output.grant_dir().map(Path::to_path_buf))
            .await
    }

    async fn apply_grant_dir(&mut self, dir: Option<PathBuf>) -> Result<Option<Named>, RunError> {
        let Some(dir) = dir else {
            return Ok(None);
        };
        match self.state.tools.grant_read_only(&dir) {
            Ok(Some(added)) => {
                self.append_side(EntryBody::Policy(PolicyEntry {
                    event: PolicyEvent::GrantDir { added },
                }))
                .await?;
                Ok(None)
            }
            Ok(None) => Ok(None),
            Err(error) => Ok(Some(Named::of(&ToolError::WorkFolder(error))?)),
        }
    }

    async fn keep_images(&mut self, shown: Vec<LabeledImage>) -> Result<Kept, RunError> {
        let all: Vec<&CheckedImage> = shown.iter().map(|shown| &shown.image).collect();
        if !all.is_empty()
            && let Err(room) = self.state.journal.check_room(&all)
        {
            return Ok(Kept::Full(room));
        }
        let mut images = Vec::with_capacity(shown.len());
        for LabeledImage { label, image } in shown {
            match self.state.journal.put_image(&image).await {
                Ok(()) => images.push(ToolImage::new(label, image.image_ref())),
                Err(JournalError::NoBlobStore { .. }) => return Ok(Kept::NoBlobStore),
                Err(JournalError::ImagesFull(room)) => return Ok(Kept::Full(room)),
                Err(JournalError::Store(error)) => {
                    return Err(RunError::Journal(JournalError::NotWritten {
                        lost: Some(Lost::Result),
                        error: Box::new(error),
                    }));
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Kept::Images(images))
    }

    async fn not_planned(
        &mut self,
        call: &Call,
        error: &ToolError,
        repeats: &mut Repeats,
    ) -> Result<Answered, RunError> {
        let named = Named::of(error)?;
        let outcome = if error.is_slip() {
            Outcome::Slip
        } else {
            Outcome::Usable
        };
        if let Outcome::Slip = outcome {
            self.ctx.events.send(Event::Slip {
                call: call.id.clone(),
                tool: call.name.clone(),
                error: named.name.clone(),
            });
        }
        repeats.record(call, &error_result(&named));
        let entry = self.failed(call, named, None, false).await?;
        Ok(Answered { entry, outcome })
    }

    async fn rejected(
        &mut self,
        call: &Call,
        why: String,
        remembered: bool,
        repeats: &mut Repeats,
    ) -> Result<Answered, RunError> {
        let result = ToolResult::Rejected {
            why: Some(why.clone()),
        };
        repeats.record(call, &result);
        let outcome = CallOutcome::Rejected { why, remembered };
        let entry = self
            .finish(call, result, outcome, FinishExtras::NONE, false)
            .await?;
        Ok(Answered::halt(entry, Halt::Rejected))
    }

    async fn failed(
        &mut self,
        call: &Call,
        named: Named,
        took: Option<Millis>,
        synced: bool,
    ) -> Result<Arc<Entry>, RunError> {
        let result = error_result(&named);
        let outcome = CallOutcome::Failed {
            error: named.name,
            refusal: named.refusal,
            took,
        };
        self.finish(call, result, outcome, FinishExtras::NONE, synced)
            .await
    }

    async fn finish(
        &mut self,
        call: &Call,
        result: ToolResult,
        outcome: CallOutcome,
        extras: FinishExtras,
        synced: bool,
    ) -> Result<Arc<Entry>, RunError> {
        let durability = if synced {
            Durability::Synced
        } else {
            Durability::Written
        };
        let result = if self.time_stamp.falls_on(&result) {
            self.time_stamp = Stamp::Settled;
            let now = self.ctx.seats.clock.now();
            self.state.timing.stamped(result, now)
        } else {
            result
        };
        let entry = self
            .append_path_as(
                EntryBody::Tool(ToolEntry {
                    call: call.id.clone(),
                    result,
                }),
                durability,
            )
            .await?;
        self.ctx.events.send(Event::CallFinished {
            call: call.id.clone(),
            tool: call.name.clone(),
            entry: entry.id,
            outcome,
            change: extras.change,
            todo: extras.todo,
        });
        Ok(entry)
    }
}

struct FinishExtras {
    change: Option<Box<crate::tools::AppliedChange>>,
    todo: Option<Arc<crate::todo::TodoList>>,
}

impl FinishExtras {
    const NONE: Self = Self {
        change: None,
        todo: None,
    };
}

impl ToolError {
    const fn is_slip(&self) -> bool {
        match self {
            Self::UnknownTool { .. } | Self::BadArguments { .. } => true,
            Self::DuplicateTool { .. }
            | Self::BadToolName { .. }
            | Self::BadSchema { .. }
            | Self::WorkFolder(_)
            | Self::Approval(_)
            | Self::Exec(_)
            | Self::Mcp(_)
            | Self::Memory(_)
            | Self::Outbox(_)
            | Self::Todo(_)
            | Self::Skill(_)
            | Self::Rejected { .. }
            | Self::Barred(_)
            | Self::NotFound { .. }
            | Self::NotAFile { .. }
            | Self::SpecialFile { .. }
            | Self::NotADirectory { .. }
            | Self::AlreadyExists { .. }
            | Self::NotText { .. }
            | Self::FileTooLarge { .. }
            | Self::ContentTooLarge { .. }
            | Self::NoMatch { .. }
            | Self::AmbiguousMatch { .. }
            | Self::NoChange { .. }
            | Self::BadPattern { .. }
            | Self::IsRoot { .. }
            | Self::CrossDevice { .. }
            | Self::Io { .. }
            | Self::Cancelled { .. }
            | Self::Unsupported { .. }
            | Self::Image { .. }
            | Self::CannotSee { .. }
            | Self::NoBlobStore
            | Self::TooManyImages { .. }
            | Self::WorkerLost
            | Self::TooManyJobs { .. }
            | Self::NoJobLog
            | Self::JobOutsideRun => false,
        }
    }
}

fn parse_tool_input(arguments: &str) -> serde_json::Value {
    serde_json::from_str(arguments)
        .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()))
}

fn error_result(named: &Named) -> ToolResult {
    ToolResult::Error {
        name: named.name.clone(),
        message: named.for_model.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::CallId;

    fn call_of(tool: &str, arguments: &str) -> Call {
        Call {
            id: CallId::new("c1"),
            name: ToolName::new(tool),
            arguments: arguments.to_owned(),
        }
    }

    fn usable(stands: &Answering) -> bool {
        matches!(stands, Answering::Open(Open::Usable))
    }

    fn after_two(first: Outcome, second: Outcome) -> Answering {
        match Open::Slipping.after(first) {
            Answering::Open(open) => open.after(second),
            Answering::Halted(halt) => Answering::Halted(halt),
        }
    }

    #[test]
    fn a_usable_call_and_a_slip_leave_the_turn_usable_in_either_order() {
        assert!(usable(&after_two(Outcome::Slip, Outcome::Usable)));
        assert!(usable(&after_two(Outcome::Usable, Outcome::Slip)));
        assert!(usable(&after_two(Outcome::Usable, Outcome::Usable)));
        assert!(matches!(
            after_two(Outcome::Slip, Outcome::Slip),
            Answering::Open(Open::Slipping)
        ));
    }

    #[test]
    fn a_halt_stops_the_turn_after_a_slip_or_a_usable_call() {
        for first in [Outcome::Slip, Outcome::Usable] {
            assert!(matches!(
                after_two(first, Outcome::Halt(Halt::Rejected)),
                Answering::Halted(Halt::Rejected)
            ));
        }
        assert!(matches!(
            Open::Slipping.after(Outcome::Halt(Halt::Cancelled)),
            Answering::Halted(Halt::Cancelled)
        ));
    }

    #[test]
    fn the_repeat_message_says_how_many_results_in_a_row_reached_the_limit() {
        for limit in [1, 2, 3] {
            let read = call_of("read", r#"{"path":"a.txt"}"#);
            let named = Named::repeat(limit, &read)
                .expect("`repeat_blocked` is a name a tool entry carries");
            assert_eq!(
                named.for_model,
                format!(
                    "this call, with these arguments, gave the same result {limit} times in a row, so it was not \
                     run again; use the result you have or change the call. The same call once more ends the run."
                ),
                "the model is told how many results in a row the limit of {limit} counts"
            );
            assert_eq!(
                named.refusal.text(),
                format!(
                    "repeat_blocked: the model made the same call with the same result {limit} times in a row, so \
                     it was not run again — the same call once more ends the run"
                ),
                "a person reads how many results in a row the limit of {limit} counts"
            );
            assert_eq!(
                named.name.as_str(),
                "repeat_blocked",
                "the entry's error name"
            );
        }
    }

    #[test]
    fn the_repeat_message_of_a_command_that_does_nothing_says_to_act_on_the_plan_instead() {
        let idle = call_of("shell", r#"{"command":"true"}"#);
        let named =
            Named::repeat(2, &idle).expect("`repeat_blocked` is a name a tool entry carries");
        assert_eq!(
            named.for_model,
            "this call, with these arguments, gave the same result 2 times in a row, so it was not run again; it \
             does nothing, so act on the plan you already have instead of calling again. The same call once more \
             ends the run.",
            "a call that does nothing is told what to do instead of calling it again"
        );
        let other = call_of("shell", r#"{"command":"echo true"}"#);
        let named =
            Named::repeat(2, &other).expect("`repeat_blocked` is a name a tool entry carries");
        assert!(
            named
                .for_model
                .contains("use the result you have or change the call"),
            "a command that does something keeps the text it had: {}",
            named.for_model
        );
    }
}
