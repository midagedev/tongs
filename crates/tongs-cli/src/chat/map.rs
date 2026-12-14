//! The core's events in the UI's words: the one place a [`tongs_core::events::Event`] becomes [`tongs_tui::UiEvent`]s
//! (design §11.4: the UI is a pure function of the core's events, and the CLI maps them in one place).
//!
//! The mapping is pure but for one read: an event and the two clocks' readings in, UI events out. The one read is the
//! file a `write` or `edit` call would change, when its approval is asked (the core waits for the decision, so it is the
//! file the call would change), for the card's diff; the reader is a field, so a test gives its own. It keeps only what
//! the events themselves name later by reference: the calls of the run, so a `CallFinished` can name the row its
//! `CallStarted` opened, the size of an approved file change for that row, and the arguments an answer's MCP calls
//! streamed in, until the call is planned: an MCP call's row shows them (as [`ShownArguments`] writes them), so a call
//! that runs after an "always" still has its arguments on the screen. Of those it holds only what the row can show, never
//! the arguments, and nothing for a built-in tool except `read`'s line range: in the chat ([`TodoCalls::Listed`]), a
//! `todo` call that set the list carries its validated [`tongs_core::todo::TodoList`] on `CallFinished` (from the call's
//! final arguments, matching the journal) and is drawn as `UiEvent::Todo` with a `TodoChange::Written` in place of a
//! tool row.
//!
//! A core turn is one request; a UI turn is the run that answers one message. So each request's end is a `Usage` (the
//! UI counts them and draws one meter a run), and the run's end is the one `TurnEnded` (or the refusal row that ends
//! it instead).
//!
//! | core | UI |
//! |---|---|
//! | `TurnStarted` | `TurnStarted` |
//! | `Waiting` | `Wait` (request sent: first token, or the engine re-reading the estimate; the summary of a compaction; retry; tool); an approval's wait is the card's, which the UI times itself |
//! | `FirstToken`, `ApprovalDecided` | `WaitEnded` |
//! | `TextDelta`, `ThoughtDelta` | `TextDelta`, `ReasoningDelta` |
//! | `TurnEnded` | `Usage`, its counts and verdict each absent when the core has none; a refusal row for an answer the engine could not read (the run asks once more); a note row for an answer that held nothing, which ends no turn (the `empty` note that follows it draws nothing: one row for the answer); the request's speed is held for the run's end |
//! | `ApprovalRequested` | `ApprovalRequested`: the command and its folder; for `write` and `edit`, the file's diff (or why there is none); else what the effects would do; what "always" covers; for a protected write, `protected: .git` (or the config or the state) as the first row |
//! | `CallStarted` | `ToolStarted`; nothing for a `todo` call in the chat, whose end says what it did |
//! | `CallFinished` | `ToolFinished` with the outcome and the measured time; a call that never started gets its row first. In the chat a `todo` call that set the list is `Todo`/`Written` instead |
//! | `Noted` | a note row; `Todo`/`Nudged` for the nudge, nothing for the other todo notes (the screen says a carried list at the run's start and an edit at the edit, on its own) or the `empty` note |
//! | `Compacted` | `Compacted`: the turns summarized, the summary's tokens and the prompt it read, each absent when the engine reported none, and whether the kept turn has its answer |
//! | `RunEnded` | `Speed` (the run's requests added up, when any was measured), then `TurnEnded`: done (a compaction is done too), cancelled, or cut (the length or the turn limit); a refusal row for the slip and repeat limits; a compaction the person stopped is the row that says nothing was changed |
//! | `RunFailed`, `Lagged` | a refusal row naming the error (after `Lagged` the run goes on; the controller shows its turn again) |
//! | `RunStarted` | nothing seen: that the run is a compaction is the controller's fact ([`Running`], from its `Doing`), given with each event, so an event lost to `Lagged` cannot lose it |
//! | `CallStart`, `CallArgs`, `CallPlanned`, `Slip`, `RepeatBlocked`, `JournalRepaired`, `Branched`, `HeadSwitched` | nothing seen: each is shown by the event that follows it, by the restored transcript, or by the tree read after a move |

use std::fmt;
use std::mem;

use serde_json::Value;
use tongs_core::compaction::{Again, Kept, Relief};
use tongs_core::engine::{CallId, ServerError};
use tongs_core::entry::{NoteKind, Reask, note_said};
use tongs_core::events::{CallOutcome, Event, HookOutcome, Refusal, RetryCause, TurnEnd, Wait};
use tongs_core::image::{ImageRef, SizeText};
use tongs_core::inbox::Sender;
use tongs_core::mcp::{ShowingArguments, ShownArguments, is_mcp_tool};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::Stop as CoreStop;
use tongs_core::speed::Totals;
use tongs_core::tools::{
    AlwaysKey, AppliedChange, ApprovalMode, ApprovalRequest, Bar, Effect, KeyPart, ModeError,
    Reopened, Said,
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

/// Reads a file as it is, for a file tool's card: [`change::current`], or a test's own.
pub(crate) type Reader = fn(&WorkPath) -> Result<Option<String>, NoDiff>;

/// The two clocks at the instant an event is mapped: the UI's monotonic one and the wall clock the core stamps its
/// waits with, so a wait's start lands on the UI's clock where it really began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Now {
    /// The UI's clock.
    pub(crate) mono: Mono,
    /// Milliseconds since the Unix epoch, as the core's clock seat counts them.
    pub(crate) unix: u64,
}

impl Now {
    /// The UI instant of the wall-clock instant `unix`: as far before `self.mono` as it is before `self.unix`.
    fn mono_of(self, unix: u64) -> Mono {
        Mono(self.mono.0.saturating_sub(self.unix.saturating_sub(unix)))
    }
}

/// A call of the run, as its events named it.
#[derive(Debug)]
struct Call {
    /// The id the server gave it; ids repeat across turns, so a finished call leaves the table.
    core: CallId,
    /// The id the UI's rows know it by, unique in the chat.
    ui: u64,
    /// The tool's name.
    tool: String,
    /// What its row shows beside the tool: the command, the first path it names, or an MCP call's arguments.
    detail: Option<String>,
    /// Name of the `pre_tool` hook that rewrote this call's arguments, if any.
    rewritten_by: Option<String>,
    /// Its row is open (`ToolStarted` was sent).
    started: bool,
}

/// An MCP call of the answer that is streaming in: what its row will show of the arguments its pieces made so far, kept
/// until the call is planned. Only what the row can show is held (the head of the line and the count of the rest), never
/// the arguments: the core already holds those.
#[derive(Debug)]
struct Streaming {
    /// The call's index in the answer, which its pieces name.
    index: u32,
    /// The id the server gave it.
    id: CallId,
    /// The arguments as the row shows them, so far.
    arguments: ShowingArguments,
}

/// What the run whose events are being mapped is. The controller holds the fact (what it asked the runtime to start,
/// `Doing`) and gives it with each event: the mapper keeps no copy to be set by an event, which a lagged channel can lose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Running {
    /// Model turns: a prompt, or the last request sent again; also when no run is on.
    #[default]
    Turns,
    /// The compaction of the conversation: no model turn runs, so a stop is the person's of the summary request.
    Compaction,
}

/// The mapping and the little it remembers.
#[derive(Debug)]
pub(crate) struct Mapper {
    /// The calls planned and not yet finished, in order.
    calls: Vec<Call>,
    /// The MCP calls of the answer being streamed, with their arguments so far (a built-in tool's row shows no arguments,
    /// so none are kept); emptied when the next turn starts and when the run ends, so a call that was never planned (a
    /// slip) leaves nothing behind.
    streaming: Vec<Streaming>,
    /// The speed of the run's requests so far, added up: what the run's end line says. Emptied when the run ends.
    speed: Totals,
    /// The UI id the next call gets.
    next: u64,
    /// The person's home folder, which a folder on an approval card is written under as `~`.
    home: Option<String>,
    /// How a file tool's card reads the file.
    read: Reader,
    /// Whether a `todo` call is drawn as the list it set or as any tool call.
    todo: TodoCalls,
    /// The `read` calls of the answer being streamed, with their arguments so far: bounded at [`READ_ARGS_MAX`] bytes
    /// so `Mapper::plan` can append a requested line range (`path:start–end`) to the row target.
    read_args: Vec<ReadArgs>,
}

/// The most bytes of a `read` call's arguments kept: path plus `start_line` and `end_line` fit well inside 4 KiB.
// PIN(2026-12-13): `read` takes `{path, start_line, end_line}`; paths past 4 KiB fall back to showing the path alone.
const READ_ARGS_MAX: usize = 4_096;

/// A `read` call of the answer that is streaming in, with its arguments so far.
#[derive(Debug)]
struct ReadArgs {
    /// The call's index in the answer, which its pieces name.
    index: u32,
    /// The id the server gave it.
    id: CallId,
    /// The arguments so far; `None` once they passed [`READ_ARGS_MAX`].
    text: Option<String>,
}

impl Mapper {
    /// A mapper that has seen nothing; `home` is the person's home folder, when known.
    pub(crate) fn new(home: Option<String>) -> Self {
        Self::reading(home, change::current)
    }

    /// [`Mapper::new`] whose file tools' cards read a file with `read`.
    pub(crate) fn reading(home: Option<String>, read: Reader) -> Self {
        Self {
            calls: Vec::new(),
            streaming: Vec::new(),
            speed: Totals::default(),
            next: 0,
            home,
            read,
            todo: TodoCalls::AsCalls,
            read_args: Vec::new(),
        }
    }

    /// This mapper, drawing a `todo` call as `calls` says.
    pub(crate) fn with_todo(self, calls: TodoCalls) -> Self {
        Self {
            todo: calls,
            ..self
        }
    }

    /// Whether the call of tool `tool` is drawn as the list it sets.
    fn lists(&self, tool: &str) -> bool {
        self.todo == TodoCalls::Listed && todo::is_todo(tool)
    }

    /// The parsed arguments the `read` call `id` streamed; the entry leaves the table either way.
    fn read_args_json(&mut self, id: &CallId) -> Option<Value> {
        let at = self.read_args.iter().rposition(|args| &args.id == id)?;
        self.read_args
            .remove(at)
            .text
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
    }

    /// The open call the server named `id`.
    fn call(&self, id: &CallId) -> Option<&Call> {
        self.calls.iter().rev().find(|call| &call.core == id)
    }

    /// The row a run's end is: a compaction the person stopped says so, any other end is as the stop says.
    fn run_ended(running: Running, stop: CoreStop, turns: u32) -> UiEvent {
        match (running, stop) {
            (Running::Compaction, CoreStop::Cancelled) => compaction_stopped(),
            (Running::Turns | Running::Compaction, _) => run_end(stop, turns),
        }
    }

    /// The call `id` has finished: its open entry leaves the table (one that never started, a call no event planned, is
    /// made now).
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

    /// The UI id for a row no planned call names.
    const fn fresh(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The person is asked about `call`: its card. Size and diff on the finished row come from `CallFinished.change`.
    fn approval_requested(
        &mut self,
        call: &CallId,
        request: &ApprovalRequest,
        out: &mut Vec<UiEvent>,
    ) {
        let preview = preview(request, self.read);
        let id = match self.calls.iter().rev().find(|open| &open.core == call) {
            Some(open) => open.ui,
            // A request for a call no `CallPlanned` named: shown from the request itself.
            None => self.fresh(),
        };
        out.push(approval(id, request, preview, self.home.as_deref()));
    }

    /// A turn of the model's answer began: the calls that streamed in the one before are not shown.
    fn turn_began(&mut self) {
        self.streaming.clear();
        self.read_args.clear();
    }

    /// The run is over: no call of it is open or streaming.
    fn run_gone(&mut self) {
        self.calls.clear();
        self.streaming.clear();
        self.read_args.clear();
    }

    /// The server began the call `id` (the answer's `index`, the tool `name`): an MCP call's arguments are kept as
    /// they stream for its row, and `read`'s for its line range.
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

    /// A piece of the call `index`'s arguments as the server streamed it.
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

    /// The call `id` of the tool `tool` ended with `outcome`. In the chat a `todo` call that set the list is the list
    /// it set ([`TodoChange::Written`]), read from the call's final validated list rather than streamed `CallArgs`
    /// pieces; every other end of a call is its tool row, opened first when it never started.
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

    /// The planned call `call` has started: its row. A start no plan named shows nothing, and neither does a `todo` call
    /// in the chat: its end says what it did, as the list it set or, when it failed, as a tool row.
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

    /// Maps one [`Event::Hooked`] onto an inline rewrite/filter tag or a standalone transcript row.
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

    /// Appends the UI events `event` means to `out`; `running` is what the run it belongs to is.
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
                if let Some(kind) = self.wait_kind(wait) {
                    out.push(UiEvent::Wait {
                        kind,
                        since: now.mono_of(since.get()),
                    });
                }
            }
            Event::FirstToken { .. } | Event::ApprovalDecided { .. } => out.push(UiEvent::WaitEnded),
            Event::TextDelta { text } => out.push(UiEvent::TextDelta {
                text: text.to_string(),
            }),
            Event::ThoughtDelta { text } => out.push(UiEvent::ReasoningDelta {
                text: text.to_string(),
            }),
            Event::TurnEnded {
                usage,
                verdict,
                end,
                speed,
                ..
            } => {
                if let Some(speed) = speed {
                    self.speed = self.speed.with(speed);
                }
                out.push(usage_event(usage, verdict));
                match end {
                    TurnEnd::Refused { error } => {
                        out.push(unreadable(error, "tongs asks the model once more"));
                    }
                    TurnEnd::Empty { reask } => out.push(empty_row(*reask)),
                    TurnEnd::Answered { .. } | TurnEnd::Partial { .. } => {}
                }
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
            // The `empty` note is not drawn: the answer it follows has its row, `empty_row` at its turn's end, which says
            // what the run does next in the person's words, and the note's own words are the model's.
            Event::Noted { note, text, .. } => out.extend(note_rows(*note, text)),
            Event::Received { from, text, .. } => out.push(message_row(from, text)),
            // The check's own lines, one a page, in place of its note's words, which are the model's. A line is its own
            // kind of row: its verdict is at its end, and the screen wraps it where a note is cut.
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
                // What the run's requests measured goes before its end, which draws the line that says it.
                let figures = speed::totals_figures(&mem::take(&mut self.speed));
                if speed::is_measured(&figures) {
                    out.push(UiEvent::Speed { figures });
                }
                out.push(Self::run_ended(running, *stop, *turns));
            }
            // The run goes on: the refusal row says why it compacts no more, as the chat's own policy's would.
            Event::CompactionStopped { refusal } => out.push(refusal_of(refusal)),
            Event::RunFailed { refusal } => {
                self.run_gone();
                self.speed = Totals::default();
                out.push(refusal_of(refusal));
            }
            Event::Lagged { dropped } => out.push(UiEvent::Refusal {
                reason: format!("lagged: {dropped} events came faster than the screen and were not shown"),
                next_step: "the journal holds every entry: reopen the session with --session ID to read it whole"
                    .to_owned(),
            }),
            // A branch or a switch changes the tree, which the mapper does not hold.
            Event::RunStarted { .. }
            | Event::Slip { .. }
            // The call's own row says it ran; the line it wrote is the launcher's.
            | Event::Posted { .. }
            | Event::RepeatBlocked { .. }
            | Event::JournalRepaired { .. }
            | Event::Branched { .. }
            | Event::HeadSwitched { .. } => {}
        }
    }

    /// Remembers a planned call: its row's id, its tool, and what it would do.
    fn plan(&mut self, call: &CallId, tool: &str, effects: &[Effect]) {
        let command = effects.iter().find_map(|effect| match effect {
            Effect::Process { command, .. } => Some(command.clone()),
            Effect::Read(_)
            | Effect::Write(_)
            | Effect::Move { .. }
            | Effect::Network { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => None,
        });
        // A note's row shows the line, the one thing about the call the row has no other word for.
        let note = effects.iter().find_map(|effect| match effect {
            Effect::Memory { text, .. } => Some(text.clone()),
            Effect::Read(_)
            | Effect::Write(_)
            | Effect::Move { .. }
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Skill { .. } => None,
        });
        let skill = effects.iter().find_map(|effect| match effect {
            Effect::Skill { name } => Some(name.clone()),
            Effect::Read(_)
            | Effect::Write(_)
            | Effect::Move { .. }
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. } => None,
        });
        let mut path = effects.iter().find_map(|effect| match effect {
            Effect::Read(path) | Effect::Write(path) | Effect::Move { from: path, .. } => {
                Some(path.requested().to_owned())
            }
            Effect::Browser { page } => Some(page.clone()),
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
        // An MCP call's row shows the arguments the model sent, the one thing about the call the row has no other word for,
        // bounded as the approval card bounds them. A call that streamed none shows none.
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

    /// What the UI waits for, in its words; `None` for a call the mapper never saw planned.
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
            // The card says what the call would do, and the UI times the wait from the card: one form, `approval (15s)`.
            Wait::Approval { .. } => return None,
            Wait::Tool { call } => WaitKind::Tool {
                name: self.call(call)?.tool.clone(),
            },
        })
    }
}

/// What refused an attempt, in the UI's words: a server limiting its clients, one that failed, or none that answered.
pub(crate) const fn retry_why(cause: RetryCause) -> RetryWhy {
    match cause {
        RetryCause::Connect => RetryWhy::NoAnswer,
        RetryCause::Stream => RetryWhy::StreamFailed,
        RetryCause::Status(_) if cause.limits() => RetryWhy::RateLimited,
        RetryCause::Status(_) => RetryWhy::Unavailable,
    }
}

/// Each effect described, `; `-joined.
fn described(effects: &[Effect]) -> String {
    effects
        .iter()
        .map(Effect::describe)
        .collect::<Vec<_>>()
        .join("; ")
}

/// A folder as a person reads it: under the home folder, written from `~`.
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

/// The folder a process starts in, whole: its root, and the path inside it.
fn folder(cwd: &WorkPath, home: Option<&str>) -> String {
    let root = under_home(cwd.root_path(), home);
    match cwd.shown() {
        "." => root,
        inside if inside.starts_with('/') => under_home(inside, home),
        inside => format!("{}/{inside}", root.trim_end_matches('/')),
    }
}

/// What an "always" answer covers, in words: the exact command, or the tool and the folder or host it may use without
/// asking again.
fn always_words(key: &AlwaysKey, home: Option<&str>) -> String {
    key.parts()
        .map(|part| match part {
            KeyPart::Process { .. } => "this exact command".to_owned(),
            KeyPart::Read { tool, root } => format!("{tool} reading in {}", under_home(root, home)),
            KeyPart::Write { tool, root } => {
                format!("{tool} writing in {}", under_home(root, home))
            }
            KeyPart::Network { tool, host } => format!("{tool} reaching {host}"),
            KeyPart::Host { tool, class } => format!("{tool} doing {class}"),
            // Any arguments: the key names the tool and the server and nothing of what the tool is given.
            KeyPart::Mcp { server, tool } => {
                format!("any call of {tool} on the MCP server {server}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The diff a file tool's card shows: the file the call writes, and its change or why there is none. `None` for any
/// other call.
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

/// The UI's card for an approval request: the command and the folder it starts in for a process, the diff for a file
/// tool (or what it would do and why no diff), else what the effects would do; and what an "always" would cover, in
/// words, when the request offers one.
fn approval(
    id: u64,
    request: &ApprovalRequest,
    preview: Option<(&WorkPath, Result<Change, NoDiff>)>,
    home: Option<&str>,
) -> UiEvent {
    let process = request.effects().iter().find_map(|effect| match effect {
        Effect::Process { command, cwd } => Some(Ask::Command {
            command: command.clone(),
            folder: Some(folder(cwd, home)),
        }),
        // What the server will be sent, where a shell card shows its command; the card names the server, and keeps what
        // "always" covers in view where it must cut the arguments.
        Effect::Mcp { server, .. } => Some(Ask::Mcp {
            server: server.to_string(),
            arguments: ShownArguments::new(request.arguments()).to_string(),
        }),
        Effect::Read(_)
        | Effect::Write(_)
        | Effect::Move { .. }
        | Effect::Network { .. }
        | Effect::Browser { .. }
        | Effect::Host { .. }
        | Effect::Memory { .. }
        | Effect::Skill { .. } => None,
    });
    let ask = match (process, preview) {
        (Some(ask), _) => ask,
        (None, Some((path, Ok(change)))) => Ask::Diff {
            path: path.shown().to_owned(),
            diff: change.diff,
        },
        // The effect's own word would be `write`, a tool's name too: the card names the tool once, in its title.
        (None, Some((path, Err(why)))) => Ask::Other {
            summary: format!("change {} · no diff: {}", path.shown(), why.words()),
        },
        (None, None) => Ask::Other {
            summary: described(request.effects()),
        },
    };
    let key = request.always_key();
    let mut guard_parts = Vec::new();
    if let Some(hook) = request.hook_rewrite() {
        guard_parts.push(format!("rewritten by hook {hook}"));
    }
    if let Some((hook, why)) = request.hook_ask() {
        match why {
            Some(why) => guard_parts.push(format!("hook {hook} asks: {why}")),
            None => guard_parts.push(format!("hook {hook} asks")),
        }
    }
    if let Some(guard) = request.guard() {
        guard_parts.push(guard.words().to_owned());
    }
    let guard = (!guard_parts.is_empty()).then(|| guard_parts.join(" · "));
    UiEvent::ApprovalRequested {
        id,
        tool: request.tool().as_str().to_owned(),
        ask,
        always: (!key.is_empty()).then(|| always_words(key, home)),
        guard,
    }
}

/// One request's counts and verdict, each `None` where the core has none: an absent count is never a zero, and a
/// verdict with nothing to judge against (no floor, nothing reported) has no word.
pub(crate) fn usage_event(usage: &Usage, verdict: &Verdict) -> UiEvent {
    let reused = match usage.reused {
        Reused::Reported { cached, .. } => Some(Tokens(cached.get())),
        Reused::NotReported => None,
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

/// The compaction rule's facts from the summary request's counts: the turns it covers, the summary's tokens as the engine
/// counted the answer, the prompt it read, and whether the turn it kept has its answer. A count the engine did not
/// report is `None`, never a zero. The one owner of the words, for the live event and for a journal's compaction header
/// alike.
pub(crate) fn compacted_event(turns: u32, kept: Kept, usage: &Usage) -> UiEvent {
    UiEvent::Compacted {
        turns,
        kept: match kept {
            Kept::Answered => KeptTurn::Answered,
            // A run that compacted its own tool loop keeps its turn's opening and open round: the turn goes on unfinished,
            // which is what the row says of it.
            Kept::Unfinished | Kept::Round => KeptTurn::Unfinished,
        },
        summary: usage.completion.map(|tokens| Tokens(tokens.get())),
        read: match usage.reused {
            Reused::Reported { prompt, .. } => Some(Tokens(prompt.get())),
            Reused::NotReported => None,
        },
    }
}

/// The row a compaction's event draws: the written summary's, or, for a summary request asked once more, one dim note
/// in tongs's own words (that it was asked again, without tools unless the first answer was cut, and what the first
/// answer was), since the wait is longer.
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

/// What the first request after a move re-read, from its own counts (`prompt − cached` as the engine reported them),
/// beside the bound the screen quoted for the move; `None` for a request that came without counts (cancelled before
/// them, refused, or an engine that does not report), which says nothing.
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

/// The refusal row of a model turn whose call the engine could not read (the core asks once more, then stops).
pub(crate) fn unreadable(error: &ServerError, next_step: &str) -> UiEvent {
    UiEvent::Refusal {
        reason: format!(
            "unreadable_call: the engine could not read the model's call ({})",
            error.kind.as_deref().unwrap_or("no type")
        ),
        next_step: next_step.to_owned(),
    }
}

/// The row of a message the run's inbox delivered: who sent it and what they wrote, drawn as a note's dim row and never as
/// something the person typed. Live and when a session is shown again it is this one function (design §7.8).
pub(crate) fn message_row(from: &Sender, text: &str) -> UiEvent {
    UiEvent::Noted {
        text: format!("message from {from}: {text}"),
    }
}

/// The row of an answer the model ended with nothing in it (finish reason `stop`, no text, no call), by what the run does
/// next: a note beside the run, which ends no turn (the request after it is the same turn's). The one owner of the words,
/// for the live event, a journal's `empty` entry and `tongs run`'s standard error alike.
pub(crate) fn empty_row(reask: Reask) -> UiEvent {
    let (reason, next_step) = match reask {
        Reask::Asked => (
            "empty_answer: the model answered with no text and no call",
            "tongs asks it once more",
        ),
        Reask::Twice => (
            "empty_answer: the model answered with no text and no call, twice",
            "say it another way, or try another model",
        ),
        Reask::Barred => (
            "empty_answer: the model answered with no text and no call",
            "this run does not ask again",
        ),
    };
    UiEvent::Note {
        reason: reason.to_owned(),
        next_step: next_step.to_owned(),
    }
}

/// A refusal row from an error's text `<name>: <what> — <next step>`.
///
/// The chat has commands the core's words (they serve `tongs run` and hosts too) cannot name, so two kinds of refusal get
/// the chat's own next step, each chosen by a typed fact and never by reading the text: a refusal as too long by its
/// [`Relief`] (what the path allows, so the advice always names a way that can succeed), and a request that did not
/// finish by its name, which is one of a fixed few ([`UNFINISHED`]).
pub(crate) fn refusal_of(refusal: &Refusal) -> UiEvent {
    let (reason, next_step) = refusal_texts(refusal);
    UiEvent::Refusal { reason, next_step }
}

/// The two texts of [`refusal_of`]'s row: the reason, and the next step as the chat chooses it there.
pub(crate) fn refusal_texts(refusal: &Refusal) -> (String, String) {
    let next_step = match (refusal.relief(), refusal.name(), refusal.next_step()) {
        (Some(Relief::Compact), _, _) => COMPACT_NEXT.to_owned(),
        (Some(Relief::Alone), _, _) => ALONE_NEXT.to_owned(),
        (None, Some(name), _) if UNFINISHED.contains(&name) => ASK_AGAIN_NEXT.to_owned(),
        (None, _, Some(next)) => next.to_owned(),
        (None, _, None) => "the journal holds what happened".to_owned(),
    };
    (said_of(refusal), next_step)
}

/// What the chat says after a refusal as too long when a compaction has turns to summarize: `/compact` for what it does
/// (the turns before this one), with the others beside it.
const COMPACT_NEXT: &str =
    "/compact summarizes the turns before this one; or branch earlier (/tree), or start /new";

/// What the chat says when a compaction has nothing to summarize: `/compact` is not among the ways, since it would be
/// refused by name.
const ALONE_NEXT: &str = "this turn does not fit with anything before it: branch earlier (/tree), start /new, or serve the model with a larger context";

/// The names of the core's refusals of a request that did not finish: the stream broke, no first token came, or the run
/// was cancelled.
const UNFINISHED: [&str; 5] = [
    "stream_error",
    "stream_cut",
    "stream_stalled",
    "first_token_timeout",
    "cancelled",
];

/// What the chat says to ask again after one of them: the core's words name `resume_run` and a script's `resume`, which
/// the chat has neither of. A message sent goes with the one that was not answered: sent as one message with it after a
/// stream that broke or waited too long, and after a stop with `Esc` that left text, listed after that text with the line
/// that it was stopped (design §3.4, the `cut` entry).
const ASK_AGAIN_NEXT: &str =
    "send a message to ask again (the unanswered one goes with it), or start /new";

/// A row of the refusal grammar that is not a turn's, from an error's text `<name>: <what> — <next step>`; `otherwise`
/// is what the person can do when the text names no step.
pub(crate) fn note_of(refusal: &Refusal, otherwise: &str) -> UiEvent {
    UiEvent::Note {
        reason: said_of(refusal),
        next_step: refusal.next_step().unwrap_or(otherwise).to_owned(),
    }
}

/// The UI's mode for the core's: the two enums have the same four words, and each match is exhaustive, so a mode added
/// to one stops the build until the other has it.
pub(crate) const fn ui_mode(mode: ApprovalMode) -> UiMode {
    match mode {
        ApprovalMode::Ask => UiMode::Ask,
        ApprovalMode::Edits => UiMode::Edits,
        ApprovalMode::Plan => UiMode::Plan,
        ApprovalMode::All => UiMode::All,
    }
}

/// The core's mode for the UI's, as [`ui_mode`] is the other way.
pub(crate) const fn core_mode(mode: UiMode) -> ApprovalMode {
    match mode {
        UiMode::Ask => ApprovalMode::Ask,
        UiMode::Edits => ApprovalMode::Edits,
        UiMode::Plan => ApprovalMode::Plan,
        UiMode::All => ApprovalMode::All,
    }
}

/// The row for a switch the seat refused: what was asked for and how to get it. The UI draws it as a refusal and
/// ends nothing.
pub(crate) fn mode_refused(error: ModeError) -> UiEvent {
    match error {
        ModeError::AllWithheld => UiEvent::ModeRefused {
            reason: "mode_all_withheld: mode all is not allowed in this chat".to_owned(),
            next_step: "start the chat with --allow-all to be able to choose it".to_owned(),
        },
    }
}

/// The row for the session a chat starts with when it is not in `ask` as a new session is: `Kept` is the mode its journal
/// says it was left in, said once so a person who reopens a session finds the gate where they left it and not where
/// they remember the chat starting; `all` is chosen at the start of a chat and never comes back by itself, so a chat that
/// does not allow it puts the session in `ask` and says so.
pub(crate) fn mode_reopened(reopened: Reopened) -> Option<UiEvent> {
    match reopened {
        Reopened::Kept(ApprovalMode::Ask) => None,
        Reopened::Kept(mode) => Some(refusal_of(&Refusal::of(&format!(
            "mode_restored: this session was left in mode {} and is in it again — Shift-Tab or /mode changes it",
            mode.word()
        )))),
        Reopened::Downgraded { from } => Some(UiEvent::ModeRefused {
            reason: format!(
                "mode_downgraded: this session was left in mode {}, which this chat does not allow, so it is in mode ask",
                from.word()
            ),
            next_step: "start the chat with --allow-all to go on in it".to_owned(),
        }),
    }
}

/// Whether the chat a row is about goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chat {
    /// It goes on, and the switch holds for it.
    GoesOn,
    /// It is ending: the row is the last thing said of the switch.
    Ends,
}

/// The row for a switch the session's journal could not take, for `why` (the journal's refusal, or why none was asked):
/// while the chat goes on the switch holds for it, and a session reopened from the journal may start in the mode it had
/// before; at the chat's end only the second is left to say.
pub(crate) fn mode_not_recorded(mode: ApprovalMode, why: &dyn fmt::Display, chat: Chat) -> UiEvent {
    UiEvent::ModeRefused {
        reason: format!(
            "mode_not_recorded: the switch to mode {} could not be written to this session's journal: {why}",
            mode.word()
        ),
        next_step: match chat {
            Chat::GoesOn => "the switch holds for this chat; a reopen of this session may start in the mode it had before",
            Chat::Ends => "the chat ended without it; a reopen of this session may start in the mode it had before",
        }
        .to_owned(),
    }
}

/// The milliseconds the UI shows for a measured time.
const fn ms(took: Millis) -> u64 {
    took.get()
}

/// The row's end for a call that failed with the error named `name`: a call the config's rules, a `pre_tool` hook, or
/// plan mode refused never ran and asked nobody, and its row says which; every other failure is shown by its name.
/// One owner for the live chat and a reopened session's transcript.
pub(crate) fn failed_with_detail(name: &str, detail: &str) -> ToolOutcome {
    match name {
        Bar::DENIED_BY_RULE => ToolOutcome::DeniedByRule,
        Bar::DENIED_BY_HOOK => {
            let (hook, reason) = Bar::parse_denied_by_hook(detail).unwrap_or_default();
            ToolOutcome::DeniedByHook { hook, reason }
        }
        Bar::PLAN_MODE => ToolOutcome::PlanMode,
        other => ToolOutcome::Failed {
            name: other.to_owned(),
        },
    }
}

/// The rows a note of kind `note` saying `text` is, live and restored alike: a dim row of its words; the nudge its own
/// row; for the `check` note, one check row a line ([`check_rows`]; 2026-12-13: before, it was one dim row cut to the
/// width, and a reopened session showed no wrapped check line); none for the carried and the edited todo notes (the
/// screen says a carried list at the run's start, and an edit at the edit, from the list it holds) or the `empty` note
/// (its answer's row says what the run did next, and the note's words are the model's).
pub(crate) fn note_rows(note: NoteKind, text: &str) -> Vec<UiEvent> {
    match note {
        NoteKind::Empty | NoteKind::TodoEdited | NoteKind::TodoCarried => Vec::new(),
        NoteKind::TodoNudge => vec![UiEvent::Todo {
            change: TodoChange::Nudged,
        }],
        NoteKind::Check => check_rows(text),
        NoteKind::Place
        | NoteKind::Memory
        | NoteKind::Unattended
        | NoteKind::Attended
        | NoteKind::Limit
        | NoteKind::Message
        | NoteKind::Length
        | NoteKind::Deadline => vec![UiEvent::Noted {
            text: note_said(text).to_owned(),
        }],
    }
}

/// The rows a `check` note is: one check row a line of what it says, without the lead every note starts with. A check
/// row is wrapped onto up to three rows and never cut before its end, as a live check's lines are ([`Event::Checked`]);
/// the note is the only record a reopened session has of what the check showed, and its lines are the model's words.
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

/// A finished call: its row's end, the row opened first when the call never started (rejected, not run, failed
/// before it ran), so every call has its one row.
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
    // A call the engine could not be shown an image for is a failure with its text: the row names it, the refusal under
    // it says what the file is and what to do.
    if let CallOutcome::Failed { error, refusal, .. } = outcome
        && image_refusal(error.as_str())
    {
        out.push(note_of(refusal, IMAGE_REFUSAL_NEXT));
    }
}

/// Formats a `read` row target from `path` and the call's JSON `arguments`: appends `:start–end` (en dash U+2013,
/// 1-based inclusive) when `start_line` or `end_line` is present, or returns `path` alone for an open read.
/// Shared by live mapping (`Mapper::plan`) and session restore (`restore::Shows::Read`).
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

/// Parses the header line emitted by `read` (`path (412 lines)` or `path (lines 120-180 of 412)`) into a [`ReadSpan`].
/// Returns `None` for empty files, images, truncated previews, or any unexpected format — never guesses a count.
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

/// What a screen says under the row of a command that failed: the core's [`Said`] as the UI's [`Reason`]. The words are
/// the core's (the last line the command wrote, the sandbox's hint in both of its forms for a screen); nothing is worded
/// here.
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
    }
}

/// What a screen says under the row of a call that failed by name: the refusal's first sentence, `<name>: <what>`,
/// without its next step (`no_match: the text to replace is not in src/a.rs`). The plan mode's row says all there is, so
/// it has none; a deny rule's names the rule, which the row does not.
pub(crate) fn reason_of_refusal(refusal: &Refusal) -> Reason {
    if refusal.name() == Some(Bar::PLAN_MODE) || refusal.name() == Some(Bar::DENIED_BY_HOOK) {
        return Reason::Unsaid;
    }
    Reason::Said {
        line: said_of(refusal)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
    }
}

/// `<name>: <what>` of a refusal, or its `what` when it has no name: the one way a refusal's words are cut from its
/// next step for a row.
fn said_of(refusal: &Refusal) -> String {
    match refusal.name() {
        Some(name) => format!("{name}: {}", refusal.what()),
        None => refusal.what().to_owned(),
    }
}

/// The names of the refusals of a tool call that has to do with an image: the failure row names the call's failure, and
/// the text under it says what the file is and what to do. A name the core's `ToolError` gives (a test names each).
pub(crate) const IMAGE_REFUSALS: [&str; 7] = [
    "cannot_see",
    "unsupported_image_format",
    "image_too_large",
    "image_header_damaged",
    "image_not_whole",
    "no_blob_store",
    "too_many_images",
];

/// What a refusal's row says to do when its text names no step.
pub(crate) const IMAGE_REFUSAL_NEXT: &str =
    "work from the file's name and size, or ask for another file";

/// Whether `name` is one of [`IMAGE_REFUSALS`].
pub(crate) fn image_refusal(name: &str) -> bool {
    IMAGE_REFUSALS.contains(&name)
}

/// What a row says of an image a call returned: the format, the size in pixels, the size of the file in the core's words.
pub(crate) fn ui_image(image: &ImageRef) -> UiImage {
    UiImage {
        media: image.media.name().to_owned(),
        width: image.width,
        height: image.height,
        size: SizeText(image.bytes).to_string(),
    }
}

/// The row for a compaction the person stopped: nothing was written, and the conversation is as it was.
fn compaction_stopped() -> UiEvent {
    UiEvent::Refusal {
        reason: "compaction_stopped: the summary request was stopped".to_owned(),
        next_step: "nothing was changed; /compact asks again".to_owned(),
    }
}

/// The end of a run: done, cancelled, or cut short by the length or the turn limit (the answer above is partial, and a
/// message queued behind it goes on from there); the slip and repeat limits, where the model misbehaved, are refusal
/// rows naming what to do differently.
pub(crate) fn run_end(stop: CoreStop, turns: u32) -> UiEvent {
    let (reason, next_step) = match stop {
        // A compaction is done when its header is written: the UI's turn for it ends as a turn's does.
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
            "slip_limit: twice in a row the model's calls could not be used",
            "say what to do differently, or try another model",
        ),
        CoreStop::RepeatLimit => (
            "repeat_limit: the model repeated a call whose result it already had",
            "say what to do differently",
        ),
    };
    UiEvent::Refusal {
        reason: reason.to_owned(),
        next_step: next_step.to_owned(),
    }
}

#[cfg(test)]
mod tests;
