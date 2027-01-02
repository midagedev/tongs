use std::fmt;
use std::mem;

use serde_json::Value;
use tongs_core::compaction::{Again, Kept, Relief};
use tongs_core::engine::{CallId, ServerError};
use tongs_core::entry::{NoteKind, Reask, note_said};
use tongs_core::events::{
    CallOutcome, Event, HookOutcome, Refusal, RetryCause, TurnEnd, Wait, counted_text, let_go_text,
};
use tongs_core::image::{ImageRef, SizeText};
use tongs_core::inbox::Sender;
use tongs_core::journal::Lost;
use tongs_core::mcp::{ShowingArguments, ShownArguments, is_mcp_tool};
use tongs_core::outcome::{CacheBreak, Reused, Usage, Verdict};
use tongs_core::run::Stop as CoreStop;
use tongs_core::speed::{Speed, Totals};
use tongs_core::tools::{
    AlwaysKey, AppliedChange, ApprovalMode, ApprovalRequest, Bar, Effect, FROZEN_ERROR_NAME,
    KeyPart, ModeError, Reopened, Runs, Said,
};
use tongs_core::units::Millis;
use tongs_core::workfolder::WorkPath;
use tongs_tui::{
    ApprovalMode as UiMode, Ask, KeptTurn, Mono, MoveKind, ReadSpan, Reason, RetryWhy, Stop,
    TodoChange, Tokens, ToolOutcome, UiEvent, UiImage, UiVerdict, WaitKind,
};

use super::change::{self, Change, NoDiff};
use super::todo::{self, TodoCalls};
use crate::speed;

pub(crate) type Reader = fn(&WorkPath) -> Result<Option<String>, NoDiff>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Now {
    pub(crate) mono: Mono,
    pub(crate) unix: u64,
}

impl Now {
    fn mono_of(self, unix: u64) -> Mono {
        Mono(self.mono.0.saturating_sub(self.unix.saturating_sub(unix)))
    }
}

#[derive(Debug)]
struct Call {
    core: CallId,
    ui: u64,
    tool: String,
    detail: Option<String>,
    rewritten_by: Option<String>,
    started: bool,
}

#[derive(Debug)]
struct Streaming {
    index: u32,
    id: CallId,
    arguments: ShowingArguments,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Running {
    #[default]
    Turns,
    Compaction,
}

#[derive(Debug)]
pub(crate) struct Mapper {
    calls: Vec<Call>,
    streaming: Vec<Streaming>,
    streamed: usize,
    speed: Totals,
    next: u64,
    home: Option<String>,
    read: Reader,
    todo: TodoCalls,
    read_args: Vec<ReadArgs>,
    jobs: Vec<StopOf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StopOf {
    pub(crate) number: u64,
    pub(crate) nothing_because: Option<&'static str>,
}

// PIN(2026-12-13): `read` takes `{path, start_line, end_line}`; paths past 4 KiB fall back to showing the path alone.
const READ_ARGS_MAX: usize = 4_096;

#[derive(Debug)]
struct ReadArgs {
    index: u32,
    id: CallId,
    text: Option<String>,
}

impl Mapper {
    pub(crate) fn new(home: Option<String>) -> Self {
        Self::reading(home, change::current)
    }

    pub(crate) fn reading(home: Option<String>, read: Reader) -> Self {
        Self {
            calls: Vec::new(),
            streaming: Vec::new(),
            streamed: 0,
            speed: Totals::default(),
            next: 0,
            home,
            read,
            todo: TodoCalls::AsCalls,
            read_args: Vec::new(),
            jobs: Vec::new(),
        }
    }

    pub(crate) fn jobs_to_stop(&mut self, jobs: Vec<StopOf>) {
        self.jobs = jobs;
    }

    pub(crate) fn with_todo(self, calls: TodoCalls) -> Self {
        Self {
            todo: calls,
            ..self
        }
    }

    fn lists(&self, tool: &str) -> bool {
        self.todo == TodoCalls::Listed && todo::is_todo(tool)
    }

    fn read_args_json(&mut self, id: &CallId) -> Option<Value> {
        let at = self.read_args.iter().rposition(|args| &args.id == id)?;
        self.read_args
            .remove(at)
            .text
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
    }

    fn call(&self, id: &CallId) -> Option<&Call> {
        self.calls.iter().rev().find(|call| &call.core == id)
    }

    fn run_ended(running: Running, stop: CoreStop, turns: u32) -> UiEvent {
        match (running, stop) {
            (Running::Compaction, CoreStop::Cancelled) => compaction_stopped(),
            (Running::Turns | Running::Compaction, _) => run_end(stop, turns),
        }
    }

    fn close_call(&mut self, id: &CallId, tool: &str) -> Call {
        match self.calls.iter().rposition(|call| &call.core == id) {
            Some(at) => self.calls.remove(at),
            None => Call {
                core: id.clone(),
                ui: self.fresh(),
                tool: tool.to_owned(),
                detail: None,
                rewritten_by: None,
                started: false,
            },
        }
    }

    const fn fresh(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn approval_requested(
        &mut self,
        call: &CallId,
        request: &ApprovalRequest,
        out: &mut Vec<UiEvent>,
    ) {
        let preview = preview(request, self.read);
        let id = match self.calls.iter().rev().find(|open| &open.core == call) {
            Some(open) => open.ui,
            None => self.fresh(),
        };
        out.push(approval(
            id,
            request,
            preview,
            self.home.as_deref(),
            &self.jobs,
        ));
    }

    fn turn_began(&mut self) {
        self.streamed = 0;
        self.streaming.clear();
        self.read_args.clear();
    }

    fn run_gone(&mut self) {
        self.calls.clear();
        self.streaming.clear();
        self.read_args.clear();
    }

    fn call_streams(&mut self, index: u32, id: &CallId, name: &str) {
        if is_mcp_tool(name) {
            self.streaming.push(Streaming {
                index,
                id: id.clone(),
                arguments: ShowingArguments::default(),
            });
        }
        if name == "read" {
            self.read_args.push(ReadArgs {
                index,
                id: id.clone(),
                text: Some(String::new()),
            });
        }
    }

    fn call_args(&mut self, index: u32, piece: &str) {
        if let Some(call) = self
            .streaming
            .iter_mut()
            .rev()
            .find(|call| call.index == index)
        {
            call.arguments.push(piece);
        }
        if let Some(args) = self
            .read_args
            .iter_mut()
            .rev()
            .find(|args| args.index == index)
            && let Some(text) = args.text.as_mut()
        {
            text.push_str(piece);
            if text.len() > READ_ARGS_MAX {
                args.text = None;
            }
        }
    }

    fn call_finished(
        &mut self,
        id: &CallId,
        tool: &str,
        outcome: &CallOutcome,
        change: Option<&AppliedChange>,
        written: Option<&tongs_core::todo::TodoList>,
        out: &mut Vec<UiEvent>,
    ) {
        let call = self.close_call(id, tool);
        if self.lists(tool)
            && let (Some(list), CallOutcome::Output { .. }) =
                (written.and_then(todo::ui_list), outcome)
        {
            out.push(UiEvent::Todo {
                change: TodoChange::Written { list },
            });
            return;
        }
        finished(&call, outcome, change, out);
    }

    fn call_started(&mut self, call: &CallId, out: &mut Vec<UiEvent>) {
        let todo = self.todo;
        if let Some(call) = self.calls.iter_mut().rev().find(|open| &open.core == call) {
            if todo == TodoCalls::Listed && todo::is_todo(&call.tool) {
                return;
            }
            call.started = true;
            out.push(UiEvent::ToolStarted {
                id: call.ui,
                name: call.tool.clone(),
                command: call.detail.clone(),
            });
            if let Some(hook) = &call.rewritten_by {
                out.push(UiEvent::ToolRewritten {
                    id: call.ui,
                    hook: hook.clone(),
                    command: None,
                });
            }
        }
    }

    fn hooked(
        &mut self,
        event: tongs_core::hooks::HookEvent,
        hook: &str,
        origin: tongs_core::hooks::HookOrigin,
        tool: Option<&tongs_core::engine::ToolName>,
        outcome: &HookOutcome,
        out: &mut Vec<UiEvent>,
    ) {
        if let HookOutcome::Rewritten {
            call,
            rewritten_arguments,
        } = outcome
        {
            if let Some(open) = self.calls.iter_mut().rev().find(|open| &open.core == call) {
                open.rewritten_by = Some(tongs_core::hooks::hook_label(hook, origin));
                if open.tool == "read"
                    && let Ok(args) = serde_json::from_str::<Value>(rewritten_arguments)
                    && let Some(path) = args.get("path").and_then(Value::as_str)
                {
                    open.detail = Some(read_target(path, &args));
                }
            }
        } else if let HookOutcome::Filtered {
            call,
            original_bytes,
            filtered_bytes,
        } = outcome
        {
            if let Some(open) = self.call(call) {
                out.push(UiEvent::ToolFiltered {
                    id: open.ui,
                    filter: tongs_tui::ToolFilter {
                        hook: tongs_core::hooks::hook_label(hook, origin),
                        original_bytes: *original_bytes,
                        filtered_bytes: *filtered_bytes,
                    },
                });
            }
        } else if let Some((line, kind)) =
            crate::hooks::format_hooked(event, hook, origin, tool, outcome)
        {
            out.push(UiEvent::Hooked { line, kind });
        }
    }

    pub(crate) fn map(
        &mut self,
        event: &Event,
        running: Running,
        now: Now,
        out: &mut Vec<UiEvent>,
    ) {
        match event {
            Event::TurnStarted { .. } => {
                self.turn_began();
                out.push(UiEvent::TurnStarted);
            }
            Event::CallStart { index, id, name } => self.call_streams(*index, id, name.as_str()),
            Event::CallArgs { index, piece } => self.call_args(*index, piece),
            Event::Waiting { wait, since } => {
                out.extend(self.dropped_by(wait));
                if let Some(kind) = self.wait_kind(wait) {
                    out.push(UiEvent::Wait {
                        kind,
                        since: now.mono_of(since.get()),
                    });
                }
            }
            Event::FirstToken { .. } | Event::ApprovalDecided { .. } => out.push(UiEvent::WaitEnded),
            Event::TextDelta { text } => {
                self.streamed = self.streamed.saturating_add(text.len());
                out.push(UiEvent::TextDelta {
                    text: text.to_string(),
                });
            }
            Event::ThoughtDelta { text } => out.push(UiEvent::ReasoningDelta {
                text: text.to_string(),
            }),
            Event::TurnEnded {
                usage,
                verdict,
                cache_break,
                end,
                speed,
                ..
            } => {
                self.streamed = 0;
                self.turn_ended(usage, verdict, cache_break.as_deref(), end, speed.as_ref(), out);
            }
            Event::CallPlanned {
                call,
                tool,
                effects,
            } => self.plan(call, tool.as_str(), effects),
            Event::ApprovalRequested { call, request } => self.approval_requested(call, request, out),
            Event::CallStarted { call, .. } => self.call_started(call, out),
            Event::CallFinished {
                call: id,
                tool,
                outcome,
                change,
                todo,
                ..
            } => self.call_finished(
                id,
                tool.as_str(),
                outcome,
                change.as_deref(),
                todo.as_deref(),
                out,
            ),
            Event::Compacted { .. } | Event::SummaryAgain { .. } => out.extend(compaction_row(event)),
            Event::Noted { note, text, .. } => out.extend(note_rows(*note, text)),
            Event::Received { from, text, .. } => out.push(message_row(from, text)),
            Event::Checked { check, .. } => {
                for line in check.lines() {
                    out.push(UiEvent::Checked { line });
                }
            }
            Event::Hooked {
                event,
                hook,
                origin,
                tool,
                outcome,
                ..
            } => self.hooked(*event, hook, *origin, tool.as_ref(), outcome, out),
            Event::InboxRefused { refusal, .. } => {
                out.push(note_of(refusal, "write each line as one JSON object, or use `tongs send`"));
            }
            Event::RunEnded { stop, turns } => {
                self.run_gone();
                let figures = speed::totals_figures(&mem::take(&mut self.speed));
                if speed::is_measured(&figures) {
                    out.push(UiEvent::Speed { figures });
                }
                out.push(Self::run_ended(running, *stop, *turns));
            }
            Event::CompactionStopped { refusal } => out.push(refusal_of(refusal)),
            Event::ImagesLetGo { count, carried } => out.push(UiEvent::Noted {
                text: let_go_text(*count, *carried),
            }),
            Event::ContextOverflow { overflow } => {
                out.push(refusal_of(&Refusal::of(&overflow.text())));
            }
            Event::ContextCounted { counted } => {
                out.extend(counted_text(counted).map(|text| refusal_of(&Refusal::of(&text))));
            }
            Event::RunFailed { refusal } => {
                self.run_gone();
                self.speed = Totals::default();
                out.push(refusal_of(refusal));
            }
            Event::Lagged { dropped } => out.push(UiEvent::Refusal {
                reason: named_last(
                    &format!("{dropped} events came faster than the screen and were not shown"),
                    "lagged",
                ),
                next_step: "the journal holds every entry: reopen the session with --session ID to read it whole"
                    .to_owned(),
            }),
            Event::RunStarted { .. }
            | Event::BudgetLifted { .. }
            | Event::Slip { .. }
            | Event::Posted { .. }
            | Event::RepeatBlocked { .. }
            | Event::JournalRepaired { .. }
            | Event::Branched { .. }
            | Event::HeadSwitched { .. } => {}
        }
    }

    fn turn_ended(
        &mut self,
        usage: &Usage,
        verdict: &Verdict,
        cache_break: Option<&CacheBreak>,
        end: &TurnEnd,
        speed: Option<&Speed>,
        out: &mut Vec<UiEvent>,
    ) {
        if let Some(speed) = speed {
            self.speed = self.speed.with(speed);
        }
        out.push(usage_event(usage, verdict));
        if let Some(cache_break) = cache_break {
            out.push(UiEvent::CacheBreak {
                line: cache_break.line(verdict),
            });
        }
        match end {
            TurnEnd::Refused { error } => {
                out.push(unreadable(error, "tongs asks the model once more"));
            }
            TurnEnd::Empty { reask, .. } => out.push(empty_row(*reask)),
            TurnEnd::Answered { .. } | TurnEnd::Partial { .. } => {}
        }
    }

    fn plan(&mut self, call: &CallId, tool: &str, effects: &[Effect]) {
        let command = effects.iter().find_map(|effect| match effect {
            Effect::Process { command, .. } => Some(command.clone()),
            Effect::Read(_)
            | Effect::ReadOutside(_)
            | Effect::Write(_)
            | Effect::Network { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => None,
        });
        let note = effects.iter().find_map(|effect| match effect {
            Effect::Memory { text, .. } => Some(text.clone()),
            Effect::Read(_)
            | Effect::ReadOutside(_)
            | Effect::Write(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Skill { .. } => None,
        });
        let skill = effects.iter().find_map(|effect| match effect {
            Effect::Skill { name } => Some(name.clone()),
            Effect::Read(_)
            | Effect::ReadOutside(_)
            | Effect::Write(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. } => None,
        });
        let mut path = effects.iter().find_map(|effect| match effect {
            Effect::Read(path) | Effect::ReadOutside(path) | Effect::Write(path) => {
                Some(shown_path(path))
            }
            Effect::Process { .. }
            | Effect::Network { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => None,
        });
        if tool == "read"
            && let Some(args) = self.read_args_json(call)
            && let Some(p) = path.as_deref()
        {
            path = Some(read_target(p, &args));
        }
        let arguments = effects
            .iter()
            .any(|effect| matches!(effect, Effect::Mcp { .. }))
            .then(|| {
                self.streaming
                    .iter()
                    .find(|streamed| &streamed.id == call)
                    .map(|streamed| streamed.arguments.shown().to_string())
            })
            .flatten()
            .filter(|shown| !shown.is_empty());
        let detail = command.or(path).or(note).or(skill).or(arguments);
        if let Some(open) = self.calls.iter_mut().rev().find(|open| &open.core == call) {
            open.detail = detail;
            return;
        }
        let ui = self.fresh();
        self.calls.push(Call {
            core: call.clone(),
            ui,
            tool: tool.to_owned(),
            detail,
            rewritten_by: None,
            started: false,
        });
    }

    fn dropped_by(&mut self, wait: &Wait) -> Option<UiEvent> {
        match wait {
            Wait::Retry { cause, .. } if cause.discards() && self.streamed > 0 => {
                Some(UiEvent::TextDropped {
                    bytes: std::mem::take(&mut self.streamed),
                })
            }
            Wait::RequestSent { .. }
            | Wait::Summary
            | Wait::Retry { .. }
            | Wait::Approval { .. }
            | Wait::Tool { .. } => None,
        }
    }

    fn wait_kind(&self, wait: &Wait) -> Option<WaitKind> {
        Some(match wait {
            Wait::RequestSent {
                reread_estimate, ..
            } => match reread_estimate {
                Some(tokens) => WaitKind::Engine {
                    reread: Tokens(tokens.get()),
                },
                None => WaitKind::FirstToken,
            },
            Wait::Summary => WaitKind::Summary,
            Wait::Retry {
                attempt,
                of,
                after,
                cause,
                ..
            } => WaitKind::Retry {
                attempt: *attempt,
                of: *of,
                after_ms: after.get(),
                why: retry_why(*cause),
            },
            Wait::Approval { .. } => return None,
            Wait::Tool { call } => WaitKind::Tool {
                name: self.call(call)?.tool.clone(),
            },
        })
    }
}

pub(crate) const fn retry_why(cause: RetryCause) -> RetryWhy {
    match cause {
        RetryCause::Connect => RetryWhy::NoAnswer,
        RetryCause::Stream => RetryWhy::StreamFailed,
        RetryCause::Status(_) if cause.limits() => RetryWhy::RateLimited,
        RetryCause::Status(_) => RetryWhy::Unavailable,
    }
}

fn described(effects: &[Effect]) -> String {
    effects
        .iter()
        .map(Effect::describe)
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn under_home(path: &str, home: Option<&str>) -> String {
    let trimmed = home.map(|home| {
        let stripped = home.trim_end_matches(['/', '\\']);
        if stripped.is_empty() { home } else { stripped }
    });
    match trimmed.and_then(|home| path.strip_prefix(home)) {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => format!("~{rest}"),
        Some(_) | None => path.to_owned(),
    }
}

fn folder(cwd: &WorkPath, home: Option<&str>) -> String {
    let root = under_home(cwd.root_path(), home);
    match cwd.shown() {
        "." => root,
        inside if inside.starts_with('/') => under_home(inside, home),
        inside => format!("{}/{inside}", root.trim_end_matches('/')),
    }
}

fn always_words(key: &AlwaysKey, home: Option<&str>) -> String {
    key.parts()
        .map(|part| match part {
            KeyPart::Process { runs, .. } => match runs {
                Runs::Foreground => "this exact command",
                Runs::Background => "this exact command as a background job",
                Runs::Kept => "this exact command as a job kept after tongs ends",
            }
            .to_owned(),
            KeyPart::Read { tool, root } => format!("{tool} reading in {}", under_home(root, home)),
            KeyPart::ReadOutside { tool, path } => {
                format!("{tool} of the file {}", under_home(path, home))
            }
            KeyPart::Write { tool, root } => {
                format!("{tool} writing in {}", under_home(root, home))
            }
            KeyPart::Network { tool, host } => format!("{tool} reaching {host}"),
            KeyPart::Host { tool, class } => format!("{tool} doing {class}"),
            KeyPart::Mcp { .. } => tongs_tui::ANY_CALL.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn preview(request: &ApprovalRequest, read: Reader) -> Option<(&WorkPath, Result<Change, NoDiff>)> {
    let tool = request.tool().as_str();
    let [Effect::Write(path)] = request.effects() else {
        return None;
    };
    if !change::previews(tool) {
        return None;
    }
    let change =
        read(path).and_then(|before| change::change(tool, request.arguments(), before.as_deref()));
    Some((path, change))
}

fn approval(
    id: u64,
    request: &ApprovalRequest,
    preview: Option<(&WorkPath, Result<Change, NoDiff>)>,
    home: Option<&str>,
    jobs: &[StopOf],
) -> UiEvent {
    let process = request.effects().iter().find_map(|effect| match effect {
        Effect::Process { command, cwd, .. } => Some(Ask::Command {
            command: command.clone(),
            folder: Some(folder(cwd, home)),
        }),
        Effect::Mcp { server, .. } => Some(Ask::Mcp {
            server: server.to_string(),
            arguments: ShownArguments::new(request.arguments()).to_string(),
        }),
        Effect::Read(_)
        | Effect::ReadOutside(_)
        | Effect::Write(_)
        | Effect::Network { .. }
        | Effect::Host { .. }
        | Effect::Memory { .. }
        | Effect::Skill { .. } => None,
    });
    let mut no_diff = None;
    let ask = match (process, preview) {
        (Some(ask), _) => ask,
        (None, Some((path, Ok(change)))) => Ask::Diff {
            path: path.shown().to_owned(),
            diff: change.diff,
        },
        (None, Some((path, Err(why)))) => {
            no_diff = Some(format!("no diff: {}", why.words()));
            Ask::Diff {
                path: path.shown().to_owned(),
                diff: String::new(),
            }
        }
        (None, None) => Ask::Other {
            summary: described(request.effects()),
        },
    };
    let key = request.always_key();
    let mut hooks = Vec::new();
    if let Some(hook) = request.hook_rewrite() {
        hooks.push(format!("rewritten by hook {hook}"));
    }
    if let Some((hook, why)) = request.hook_ask() {
        match why {
            Some(why) => hooks.push(format!("hook {hook} asks: {why}")),
            None => hooks.push(format!("hook {hook} asks")),
        }
    }
    if let Some(guard) = request.guard() {
        hooks.push(guard.words().to_owned());
    }
    // WHY: what else the call does comes first: a hook's reason may be long, and a small card shows the start.
    let mut guard_parts = Vec::new();
    let asked: serde_json::Value = serde_json::from_str(request.arguments()).unwrap_or_default();
    let set = |key: &str| asked.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    if request.tool().as_str() == "shell" {
        if let Some(which) = asked.get("stop").and_then(serde_json::Value::as_str) {
            let number = which.trim_start_matches('%');
            let known = jobs.iter().find(|job| Ok(job.number) == number.parse());
            guard_parts.push(match known {
                Some(job) => match job.nothing_because {
                    Some(why) => format!("stops nothing first: {why}"),
                    None => format!("stops job {number} first"),
                },
                None if number == "all" => {
                    "stops the model's jobs first, except kept ones".to_owned()
                }
                None => format!("stops job {number} first, if it runs"),
            });
        }
        if set("run_in_background") {
            guard_parts.push(if set("keep") {
                "runs on as a job that keeps running after the chat ends".to_owned()
            } else {
                "runs on as a job past this call, stopped when the session ends".to_owned()
            });
        }
    }
    guard_parts.extend(hooks);
    guard_parts.extend(no_diff);
    let guard = (!guard_parts.is_empty()).then(|| guard_parts.join(" · "));
    UiEvent::ApprovalRequested {
        id,
        tool: request.tool().as_str().to_owned(),
        ask,
        always: (!key.is_empty()).then(|| always_words(key, home)),
        guard,
    }
}

pub(crate) fn usage_event(usage: &Usage, verdict: &Verdict) -> UiEvent {
    let reused = match usage.reused {
        Reused::Reported { cached, .. } => Some(Tokens(cached.get())),
        Reused::PromptOnly { .. } | Reused::NotReported => None,
    };
    UiEvent::Usage {
        reused,
        reread: usage.reused.reread().map(|tokens| Tokens(tokens.get())),
        verdict: match verdict {
            Verdict::Met { .. } => Some(UiVerdict::Met),
            Verdict::Missed { .. } => Some(UiVerdict::Missed),
            Verdict::Displaced { why, .. } => Some(UiVerdict::Displaced { why: why.clone() }),
            Verdict::Unknown { .. } => Some(UiVerdict::Unknown),
            Verdict::NoFloor | Verdict::NotReported => None,
        },
    }
}

pub(crate) fn compacted_event(turns: u32, kept: Kept, usage: &Usage) -> UiEvent {
    UiEvent::Compacted {
        turns,
        kept: match kept {
            Kept::Answered => KeptTurn::Answered,
            Kept::Unfinished | Kept::Round => KeptTurn::Unfinished,
        },
        summary: usage.completion.map(|tokens| Tokens(tokens.get())),
        read: usage.reused.prompt().map(|prompt| Tokens(prompt.get())),
    }
}

fn compaction_row(event: &Event) -> Option<UiEvent> {
    if let Event::Compacted {
        summarized,
        kept,
        usage,
        ..
    } = event
    {
        return Some(compacted_event(*summarized, *kept, usage));
    }
    let Event::SummaryAgain { why, .. } = event else {
        return None;
    };
    let text = match why {
        Again::Called => {
            "the summary was asked again without tools: the first answer was a tool call"
        }
        Again::Marked => {
            "the summary was asked again without tools: the first answer was a tool call written as text"
        }
        Again::Short => {
            "the summary was asked again without tools: the first answer was too short to be a summary"
        }
        Again::Cut => {
            "the summary hit the length limit before it ended: asking once more for a shorter one"
        }
    };
    Some(UiEvent::Noted {
        text: text.to_owned(),
    })
}

pub(crate) fn move_read_event(
    what: MoveKind,
    quoted: Option<Tokens>,
    usage: &Usage,
) -> Option<UiEvent> {
    let reread = usage.reused.reread()?;
    Some(UiEvent::MoveRead {
        what,
        reread: Tokens(reread.get()),
        quoted,
    })
}

pub(crate) fn unreadable(error: &ServerError, next_step: &str) -> UiEvent {
    let words = match error.kind.as_deref() {
        Some(kind) => format!("the engine could not read the model's call: {kind}"),
        None => "the engine could not read the model's call".to_owned(),
    };
    UiEvent::Refusal {
        reason: named_last(&words, "unreadable_call"),
        next_step: next_step.to_owned(),
    }
}

pub(crate) fn message_row(from: &Sender, text: &str) -> UiEvent {
    UiEvent::Noted {
        text: format!("message from {from}: {text}"),
    }
}

pub(crate) fn empty_row(reask: Reask) -> UiEvent {
    let (reason, next_step) = match reask {
        Reask::Asked => (
            "the model answered with no text and no call",
            "tongs asks it once more",
        ),
        Reask::Twice => (
            "the model was asked once more, and again answered with no text and no call",
            "say it another way, or try another model",
        ),
        Reask::Barred => (
            "the model answered with no text and no call",
            "this run does not ask again",
        ),
    };
    UiEvent::Note {
        id: Some("empty_answer".to_owned()),
        reason: reason.to_owned(),
        next_step: next_step.to_owned(),
    }
}

// WHY: a start note says what the person should know as the chat opens; nothing was asked, so nothing was refused. Its
// name, when the row has one, ends it, and a row with no next step gets none made up.
pub(crate) fn start_note(row: &str) -> UiEvent {
    let said = Refusal::of(&row);
    UiEvent::Note {
        id: said.name().map(str::to_owned),
        reason: said.what().to_owned(),
        next_step: said.next_step().unwrap_or_default().to_owned(),
    }
}

pub(crate) fn refusal_of(refusal: &Refusal) -> UiEvent {
    let (reason, next_step) = refusal_texts(refusal);
    UiEvent::Refusal { reason, next_step }
}

pub(crate) fn refusal_texts(refusal: &Refusal) -> (String, String) {
    if let Some(lost) = refusal.lost() {
        return (words_of(refusal), lost_next(lost).to_owned());
    }
    let next_step = match (refusal.relief(), refusal.name(), refusal.next_step()) {
        (Some(Relief::Compact), _, _) => COMPACT_NEXT.to_owned(),
        (Some(Relief::Alone), _, _) => ALONE_NEXT.to_owned(),
        (None, Some(name), _) if UNFINISHED.contains(&name) => ASK_AGAIN_NEXT.to_owned(),
        (None, _, Some(next)) => next.to_owned(),
        (None, _, None) => "the journal holds what happened".to_owned(),
    };
    (words_of(refusal), next_step)
}

// WHY: the name leads the machine's line (journal, `--json`, `tongs run`); a person's row leads with the words and ends
// with `(name)`, which the chat draws dim.
pub(crate) fn named_last(words: &str, name: &str) -> String {
    if words.is_empty() {
        name.to_owned()
    } else {
        format!("{words} ({name})")
    }
}

fn words_of(refusal: &Refusal) -> String {
    match refusal.name() {
        Some(name) => named_last(&in_words(name, refusal.what()), name),
        None => refusal.what().to_owned(),
    }
}

fn in_words(name: &str, what: &str) -> String {
    match name {
        "nothing_to_compact" => nothing_to_compact_words(what),
        "busy" | "nothing_to_resume" => this_chat(what),
        _ => what.to_owned(),
    }
}

fn nothing_to_compact_words(what: &str) -> String {
    let words = this_chat(what);
    match words.strip_prefix("this chat sends ") {
        Some(rest) if rest.starts_with("fewer than two turns") => {
            format!("nothing to compact yet: this chat has {rest}")
        }
        Some(rest) => format!("nothing to compact: this chat has {rest}"),
        None => words,
    }
}

const SESSION_ID_DIGITS: usize = 32;

// WHY: the chat's own session needs no id: `session ` and its 32 hex digits read `this chat`.
fn this_chat(what: &str) -> String {
    let mut out = String::with_capacity(what.len());
    let mut rest = what;
    while let Some(at) = rest.find("session ") {
        let after = &rest[at + "session ".len()..];
        out.push_str(&rest[..at]);
        let digits = after.bytes().take_while(u8::is_ascii_hexdigit).count();
        if digits == SESSION_ID_DIGITS {
            out.push_str("this chat");
            rest = &after[SESSION_ID_DIGITS..];
        } else {
            out.push_str("session ");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

const COMPACT_NEXT: &str =
    "/compact summarizes what came before the last step; or branch earlier (/tree), or start /new";

const ALONE_NEXT: &str = "this turn does not fit with anything before it: branch earlier (/tree), start /new, or serve the model with a larger context";

const fn lost_next(lost: Lost) -> &'static str {
    match lost {
        Lost::Message => {
            "your message is not in the session, and the model does not read it: once the disk can be written, send it again"
        }
        Lost::Answer => {
            "the model's last answer may not be in the session, and then the model does not read it: say in your next message what matters of it"
        }
        Lost::Result => {
            "the last call's result may not be in the session, and then the model does not read it: see what the call did before you ask for it again"
        }
    }
}

const UNFINISHED: [&str; 5] = [
    "stream_error",
    "stream_cut",
    "stream_stalled",
    "first_token_timeout",
    "cancelled",
];

const ASK_AGAIN_NEXT: &str =
    "send a message to ask again (the unanswered one goes with it), or start /new";

pub(crate) fn note_of(refusal: &Refusal, otherwise: &str) -> UiEvent {
    UiEvent::Note {
        id: refusal.name().map(str::to_owned),
        reason: refusal.what().to_owned(),
        next_step: refusal.next_step().unwrap_or(otherwise).to_owned(),
    }
}

pub(crate) const fn ui_mode(mode: ApprovalMode) -> UiMode {
    match mode {
        ApprovalMode::Ask => UiMode::Ask,
        ApprovalMode::Edits => UiMode::Edits,
        ApprovalMode::Plan => UiMode::Plan,
        ApprovalMode::All => UiMode::All,
    }
}

pub(crate) const fn core_mode(mode: UiMode) -> ApprovalMode {
    match mode {
        UiMode::Ask => ApprovalMode::Ask,
        UiMode::Edits => ApprovalMode::Edits,
        UiMode::Plan => ApprovalMode::Plan,
        UiMode::All => ApprovalMode::All,
    }
}

pub(crate) fn mode_refused(error: ModeError) -> UiEvent {
    match error {
        ModeError::AllWithheld => UiEvent::ModeRefused {
            reason: "mode all is not allowed in this chat".to_owned(),
            next_step: "start the chat with --allow-all to choose it".to_owned(),
        },
    }
}

pub(crate) fn mode_reopened(reopened: Reopened) -> Option<UiEvent> {
    match reopened {
        Reopened::Kept(ApprovalMode::Ask) => None,
        Reopened::Kept(mode) => Some(UiEvent::Info {
            text: format!(
                "this session was left in mode {} and is in it again — shift+tab or /mode changes it",
                mode.word()
            ),
        }),
        Reopened::Downgraded { from } => Some(UiEvent::ModeRefused {
            reason: named_last(
                &format!(
                    "this session was left in mode {}, which this chat does not allow, so it is in mode ask",
                    from.word()
                ),
                "mode_downgraded",
            ),
            next_step: "start the chat with --allow-all to go on in it".to_owned(),
        }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chat {
    GoesOn,
    Ends,
}

pub(crate) fn mode_not_recorded(mode: ApprovalMode, why: &dyn fmt::Display, chat: Chat) -> UiEvent {
    UiEvent::ModeRefused {
        reason: named_last(
            &format!(
                "the switch to mode {} could not be written to this session's journal: {why}",
                mode.word()
            ),
            "mode_not_recorded",
        ),
        next_step: match chat {
            Chat::GoesOn => "the switch holds for this chat; a reopen of this session may start in the mode it had before",
            Chat::Ends => "the chat ended without it; a reopen of this session may start in the mode it had before",
        }
        .to_owned(),
    }
}

const fn ms(took: Millis) -> u64 {
    took.get()
}

pub(crate) fn failed_with_detail(name: &str, detail: &str) -> ToolOutcome {
    match name {
        Bar::DENIED_BY_RULE => ToolOutcome::DeniedByRule,
        Bar::DENIED_BY_HOOK => {
            let (hook, reason) = Bar::parse_denied_by_hook(detail).unwrap_or_default();
            ToolOutcome::DeniedByHook { hook, reason }
        }
        Bar::PLAN_MODE => ToolOutcome::PlanMode,
        FROZEN_ERROR_NAME => ToolOutcome::Frozen,
        other => ToolOutcome::Failed {
            name: other.to_owned(),
        },
    }
}

pub(crate) fn note_rows(note: NoteKind, text: &str) -> Vec<UiEvent> {
    match note {
        NoteKind::Empty | NoteKind::TodoEdited | NoteKind::TodoCarried => Vec::new(),
        NoteKind::TodoNudge => vec![UiEvent::Todo {
            change: TodoChange::Nudged,
        }],
        NoteKind::Check => check_rows(text),
        NoteKind::Job => job_said(text)
            .into_iter()
            .map(|text| UiEvent::Noted { text })
            .collect(),
        NoteKind::Place => vec![UiEvent::Told {
            title: crate::situation::said(note, text).to_owned(),
            text: note_said(text).to_owned(),
        }],
        NoteKind::Memory
        | NoteKind::Unattended
        | NoteKind::Attended
        | NoteKind::Limit
        | NoteKind::Message
        | NoteKind::Length
        | NoteKind::Deadline => vec![UiEvent::Noted {
            text: crate::situation::said(note, text).to_owned(),
        }],
    }
}

// WHY: the end row said how a job ended; this says the model was told, a row each job a note names (its `[N]` line, the
// log as the start row names it). The log's last lines under each, and the full path, are the journal's.
fn job_said(text: &str) -> Vec<String> {
    let said = note_said(text);
    let jobs: Vec<String> = said.lines().filter_map(job_line).collect();
    if jobs.is_empty() {
        let first = said.lines().next().unwrap_or_default();
        return vec![format!("told the model {first}")];
    }
    jobs.into_iter()
        .map(|line| format!("told the model {line}"))
        .collect()
}

fn job_line(line: &str) -> Option<String> {
    let (number, _) = line.strip_prefix('[')?.split_once("] ")?;
    if number.is_empty()
        || !number.bytes().all(|b| b.is_ascii_digit())
        || !line.ends_with(" lines)")
    {
        return None;
    }
    let at = line.rfind(LOG_LEAD)?;
    let (head, rest) = line.split_at(at);
    let (path, count) = rest.get(LOG_LEAD.len()..)?.rsplit_once(", ")?;
    Some(format!("{head}{LOG_LEAD}{}, {count}", near(path)))
}

const LOG_LEAD: &str = " (log: ";

// WHY: a screen row names the log by its folder and file (`logs/shell-3.log`); `/jobs N` keeps the whole path.
pub(crate) fn near(path: &str) -> &str {
    path.rmatch_indices(['/', '\\'])
        .nth(1)
        .map_or(path, |(at, _)| &path[at + 1..])
}

pub(crate) fn check_rows(text: &str) -> Vec<UiEvent> {
    note_said(text)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| UiEvent::Checked {
            line: line.to_owned(),
        })
        .collect()
}

fn finished(
    call: &Call,
    outcome: &CallOutcome,
    change: Option<&AppliedChange>,
    out: &mut Vec<UiEvent>,
) {
    if !call.started {
        out.push(UiEvent::ToolStarted {
            id: call.ui,
            name: call.tool.clone(),
            command: call.detail.clone(),
        });
        if let Some(hook) = &call.rewritten_by {
            out.push(UiEvent::ToolRewritten {
                id: call.ui,
                hook: hook.clone(),
                command: None,
            });
        }
    }
    let (ended, took_ms, images, reason) = match outcome {
        CallOutcome::Output {
            exit,
            took,
            images,
            said,
            ..
        } => (
            ToolOutcome::Done { exit: *exit },
            Some(ms(*took)),
            images.iter().map(ui_image).collect(),
            reason_of_said(said),
        ),
        CallOutcome::Failed {
            error,
            refusal,
            took,
        } => (
            failed_with_detail(error.as_str(), refusal.text()),
            took.map(ms),
            Vec::new(),
            reason_of_refusal(refusal),
        ),
        CallOutcome::Rejected { .. } => (ToolOutcome::Rejected, None, Vec::new(), Reason::Unsaid),
        CallOutcome::Cancelled { took } => (
            ToolOutcome::Cancelled,
            took.map(ms),
            Vec::new(),
            Reason::Unsaid,
        ),
        CallOutcome::NotRun => (ToolOutcome::NotRun, None, Vec::new(), Reason::Unsaid),
    };
    let ui_change = (matches!(
        ended,
        ToolOutcome::Done {
            exit: None | Some(0)
        }
    ) && change::previews(&call.tool))
    .then(|| change.map(AppliedChange::wire_string))
    .flatten();
    let read = match outcome {
        CallOutcome::Output {
            preview,
            images,
            exit: None | Some(0),
            ..
        } if call.tool == "read" && images.is_empty() => read_span(preview),
        CallOutcome::Output { .. }
        | CallOutcome::Failed { .. }
        | CallOutcome::Rejected { .. }
        | CallOutcome::Cancelled { .. }
        | CallOutcome::NotRun => None,
    };
    out.push(UiEvent::ToolFinished {
        id: call.ui,
        outcome: ended,
        took_ms,
        images,
        reason,
        change: ui_change,
        read,
    });
    if let CallOutcome::Failed { error, refusal, .. } = outcome {
        if image_refusal(error.as_str()) {
            out.push(note_of(refusal, IMAGE_REFUSAL_NEXT));
        } else if folder_refusal(error.as_str()) {
            out.push(note_of(refusal, folder_refusal_next(error.as_str())));
        }
    }
}

fn shown_path(path: &WorkPath) -> String {
    if path.root_index() == 0 {
        if path.is_root() {
            ".".to_owned()
        } else {
            path.below().join("/")
        }
    } else {
        path.shown().to_owned()
    }
}

pub(crate) fn read_target(path: &str, arguments: &Value) -> String {
    let line_num = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
    };
    match (line_num("start_line"), line_num("end_line")) {
        (Some(start), Some(end)) if start > 0 && end >= start => {
            format!("{path}:{start}\u{2013}{end}")
        }
        (None, Some(end)) if end > 0 => format!("{path}:1\u{2013}{end}"),
        (Some(start), None) if start > 0 => format!("{path}:{start}\u{2013}"),
        _ => path.to_owned(),
    }
}

pub(crate) fn read_span(text: &str) -> Option<ReadSpan> {
    let first_line = text.lines().next()?;
    let (_, inside) = first_line.rsplit_once(" (")?;
    let inside = inside.strip_suffix(')')?;
    if let Some(rest) = inside.strip_prefix("lines ") {
        let (span, total) = rest.split_once(" of ")?;
        let _total: usize = total.parse().ok()?;
        let (first, last) = span.split_once('-')?;
        let first: usize = first.parse().ok()?;
        let last: usize = last.parse().ok()?;
        (first > 0 && last >= first).then_some(ReadSpan::Range { first, last })
    } else if let Some(count) = inside.strip_suffix(" lines") {
        let lines: usize = count.parse().ok()?;
        (lines > 0).then_some(ReadSpan::Lines { lines })
    } else {
        None
    }
}

pub(crate) fn reason_of_said(said: &Said) -> Reason {
    match said {
        Said::Nothing => Reason::Unsaid,
        Said::Line(line) => Reason::Said {
            line: line.to_string(),
        },
        Said::Sandbox([short, shorter]) => Reason::Sandbox {
            short: (*short).to_owned(),
            shorter: (*shorter).to_owned(),
        },
        Said::Job(line) => Reason::Job {
            line: line.to_string(),
        },
    }
}

fn todo_reason(name: &str) -> Option<&'static str> {
    match name {
        "todo_text_too_long" => Some("a todo item was too long, the model was told to shorten it"),
        "todo_too_many_items" => Some("too many todo items, the model was told to send fewer"),
        "todo_text_empty" => Some("a todo item was empty, the model was told to fill it in"),
        "todo_text_not_one_line" => {
            Some("a todo item had a line break, the model was told to keep it to one line")
        }
        "todo_two_doing" => {
            Some("two todo items were marked doing, the model was told to keep one")
        }
        "todo_no_such_item" => Some("that todo item does not exist"),
        _ => None,
    }
}

pub(crate) fn reason_of_refusal(refusal: &Refusal) -> Reason {
    if refusal.name() == Some(Bar::PLAN_MODE) || refusal.name() == Some(Bar::DENIED_BY_HOOK) {
        return Reason::Unsaid;
    }
    let first = refusal.what().lines().next().unwrap_or_default();
    let line = match refusal.name() {
        Some(FROZEN_ERROR_NAME) | None => first.to_owned(),
        Some(name) => todo_reason(name).map_or_else(|| named_last(first, name), str::to_owned),
    };
    Reason::Said { line }
}

pub(crate) const IMAGE_REFUSALS: [&str; 7] = [
    "cannot_see",
    "unsupported_image_format",
    "image_too_large",
    "image_header_damaged",
    "image_not_whole",
    "no_blob_store",
    "too_many_images",
];

pub(crate) const IMAGE_REFUSAL_NEXT: &str =
    "work from the file's name and size, or ask for another file";

pub(crate) fn image_refusal(name: &str) -> bool {
    IMAGE_REFUSALS.contains(&name)
}

pub(crate) const FOLDER_REFUSALS: [&str; 2] = ["outside_work_folder", "read_only_folder"];

pub(crate) const FOLDER_REFUSAL_NEXT: &str = "use a path inside a granted folder, or grant that folder with `--add-dir PATH` (`--add-dir PATH:ro` to read it only) or `add_dirs` in the config file";

pub(crate) fn folder_refusal(name: &str) -> bool {
    FOLDER_REFUSALS.contains(&name)
}

pub(crate) fn folder_note_replayed(name: &str, message: &str) -> UiEvent {
    let next = folder_refusal_next(name);
    let refusal = Refusal::of(&message);
    if refusal.next_step().is_some() {
        return note_of(&refusal, next);
    }
    let what = message
        .rsplit_once("; ")
        .map_or(message, |(before, _)| before);
    let reason = what
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(what);
    UiEvent::Note {
        id: Some(name.to_owned()),
        reason: reason.to_owned(),
        next_step: next.to_owned(),
    }
}

fn folder_refusal_next(name: &str) -> &'static str {
    if name == "read_only_folder" {
        READ_ONLY_REFUSAL_NEXT
    } else {
        FOLDER_REFUSAL_NEXT
    }
}

const READ_ONLY_REFUSAL_NEXT: &str = "write inside a read-write folder, or grant it without `:ro` (`--add-dir PATH` or `add_dirs` in the config file)";

pub(crate) fn ui_image(image: &ImageRef) -> UiImage {
    UiImage {
        media: image.media.name().to_owned(),
        width: image.width,
        height: image.height,
        size: SizeText(image.bytes).to_string(),
    }
}

fn compaction_stopped() -> UiEvent {
    UiEvent::Refusal {
        reason: named_last("the summary request was stopped", "compaction_stopped"),
        next_step: "nothing was changed; /compact asks again".to_owned(),
    }
}

pub(crate) fn run_end(stop: CoreStop, turns: u32) -> UiEvent {
    let (reason, next_step) = match stop {
        CoreStop::EndTurn | CoreStop::Compacted => return UiEvent::TurnEnded { stop: Stop::Done },
        CoreStop::Cancelled => {
            return UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            };
        }
        CoreStop::Length => {
            return UiEvent::TurnEnded {
                stop: Stop::Cut {
                    why: "length limit".to_owned(),
                },
            };
        }
        CoreStop::TurnLimit => {
            return UiEvent::TurnEnded {
                stop: Stop::Cut {
                    why: format!("turn limit, {turns} model turns"),
                },
            };
        }
        CoreStop::SlipLimit => (
            named_last(
                "twice in a row the model's calls could not be used",
                "slip_limit",
            ),
            "say what to do differently, or try another model",
        ),
        CoreStop::RepeatLimit => (
            named_last(
                "the model repeated a call whose result it already had",
                "repeat_limit",
            ),
            "say what to do differently",
        ),
    };
    UiEvent::Refusal {
        reason,
        next_step: next_step.to_owned(),
    }
}

#[cfg(test)]
mod tests;
