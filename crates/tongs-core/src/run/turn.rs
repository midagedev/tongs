//! The turns of one run (design §6.2): render, send with retries, decide, answer the calls, and again.
//!
//! The loop's state between two requests is explicit, and each part moves by a named transition from its state and
//! the one input that arrived: what the next request is ([`Ask`]: a fresh one, the one retry of an unreadable answer,
//! or the one re-ask of an empty one; [`Ask::after_readable`], [`Ask::after_unreadable`], [`Ask::after_empty`]), how
//! many turns in a row slipped ([`Slips::after`]),
//! the repeat rule's streak ([`Repeats`]) and the run's last entry. The run's closing sync is one step after the loop,
//! on every way out of it ([`Run::end`], [`closing`]), and the journal knows whether a line waits for it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::attempts::{Attempt, Phase};
use super::calls::{Answering, Halt, Open, TurnCalls};
use super::compact::Summarized;
use super::error::RunError;
use super::idle::{Pulse, idle_within};
use super::input::{RunEnd, Stop, TurnMode, UserInput};
use super::price;
use super::repeats::Repeats;
use super::requests::{ThisRequest, reported};
use super::retry::{Earlier, GaveUp};
use super::session::{Seats, State};
use super::site::Made;
use super::timer::Timer;
use crate::BoxFuture;
use crate::clock::Clock;
use crate::compaction::{self, Line, Relief, Upkeep};
use crate::engine::image_words::refuses_images;
use crate::engine::{
    Answer, CallId, CancellationToken, Completion, Delta, EngineError, EngineId, ServerError, Sink,
    ToolName,
};
use crate::entry::{
    AssistantEntry, CutEntry, EmptyEntry, Ended, Entry, EntryBody, FactSource, HookEntry,
    NOTE_LEAD, NoteEntry, NoteKind, Origin, PartialEntry, PolicyEntry, Reask, RefusedEntry, Sent,
    UserEntry,
};
use crate::events::{Channel, Event, HookOutcome, Refusal, TurnEnd, Wait};
use crate::facts::EngineFacts;
use crate::hooks::{
    CompactTrigger, HookContext, HookEvent, HookFailureRecord, HookText, SessionStartInput,
    SessionStartSource, UserPromptInput, UserPromptVerdict, format_hook_entry_text, head_line,
};
use crate::ids::EntryId;
use crate::journal::JournalError;
use crate::outcome::{Prior, Reused, Usage, Verdict};
use crate::projection::ProjectionError;
use crate::speed::{Arrival, Observed, Speed, Timing};
use crate::store::Durability;
use crate::todo::{self, Nudged};
use crate::units::{Millis, Tokens};
use crate::wire::{ChatRequest, RequestFields, ToolChoice};

/// What a run reads besides its state.
pub(crate) struct Ctx<'a> {
    /// The harness's seats.
    pub(crate) seats: &'a Seats,
    /// The session's events.
    pub(crate) events: &'a Channel,
}

/// The finish reason of an answer cut at its length limit.
const LENGTH: &str = "length";

/// The `limit` note's text: the run made its `turns` and is asked once more (design §6.2). Not a function of the
/// journal's bytes but of the limit the run went under, so it is stored as sent.
fn limit_note(turns: u32) -> String {
    format!(
        "{NOTE_LEAD}this run has reached its limit of {turns} turns. Do not call a tool. Say what is done, what is \
         not, and the next step."
    )
}

/// The `empty` note's text: the model's last answer held neither text nor a call, and it is asked once more (design
/// §6.3). Stored as sent, so a reopened session sends the same bytes.
// PIN(2026-12-12): design value, design §7.6 (the `empty` row of the notes' table).
fn empty_note() -> String {
    format!(
        "{NOTE_LEAD}your last answer held neither text nor a tool call. Call a tool, or answer in text."
    )
}

/// The `length` note's text: the model's last answer was cut at the server's length limit, and it is asked to go on
/// (design §6.3). Stored as sent.
// PIN(2026-12-13): design value, design §6.3 (a cut answer).
fn length_note() -> String {
    format!(
        "{NOTE_LEAD}your answer was cut at the server's length limit; continue from where it stopped, and prefer \
         smaller steps."
    )
}

/// The context note a run adds when the engine could not read the model's call and not every tool can be forced
/// (design §6.3): one user message, which the next request ends with.
// PIN(2026-12-09): design value, design §6.3 ("else with one context note").
const UNREADABLE_NOTE: &str = "Your last answer held a tool call the server could not read. Call the tool again, \
     with its arguments as one JSON object that matches its schema.";

/// Runs `input` (or the path's end, for a resume) to the run's end, then syncs the journal: however the run ends, its
/// last entry is durable (design §3.3).
pub(crate) async fn drive(
    state: &mut State,
    ctx: &Ctx<'_>,
    input: Option<UserInput>,
    cancel: &CancellationToken,
) -> Result<RunEnd, RunError> {
    let mut run = Run::new(state, ctx);
    let ended = run.turns(input, cancel).await;
    run.end(ended).await
}

/// What the next request is (design §6.3): the loop's one state between two requests that decides what it sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// The run's first request, or one after a readable answer.
    Fresh,
    /// The one retry of an unreadable answer.
    Retry(Retry),
    /// The one re-ask of an empty answer: the path as it was, ended with the `empty` note.
    Reasked,
    /// The last request of a run that made its limit of turns and whose last turn still called tools: it goes after
    /// the `limit` note, in the shape of every other (the tool list does not change, so the prefix holds), and no
    /// call it makes is run.
    Limit,
}

/// How the one retry of an unreadable answer goes (design §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retry {
    /// With `tool_choice: "required"`: every tool can be forced (§7.2).
    Forced,
    /// After the context note, which the path ends with: not every tool can be forced.
    Noted,
}

/// Whether the run's turns leave a request to ask once more with: the re-ask is a request, so it counts toward
/// [`super::Limits::turns`] as the retry of an unreadable answer does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Room {
    /// A turn is left and the token has not fired.
    Left,
    /// The turns are spent, or the token fired: no request follows.
    Spent,
}

impl Room {
    /// The room a run has after `turns` requests under `limit`, with the token fired or not (`cancelled`).
    const fn after(turns: u32, limit: u32, cancelled: bool) -> Self {
        if turns < limit && !cancelled {
            Self::Left
        } else {
            Self::Spent
        }
    }
}

/// What reading an answer needs besides the answer: which request it answered and the room after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Asked {
    /// The request the answer is to.
    ask: Ask,
    /// What the run has left to ask with.
    room: Room,
}

impl Ask {
    /// The fields the request goes with: the session's `fields`, with a call required for the forced retry.
    fn fields(self, fields: RequestFields) -> RequestFields {
        match self {
            Self::Fresh | Self::Retry(Retry::Noted) | Self::Reasked | Self::Limit => fields,
            Self::Retry(Retry::Forced) => {
                let mut fields = fields;
                fields.tool_choice = Some(ToolChoice::Required);
                fields
            }
        }
    }

    /// The context note a request of this kind ends with as a `user` entry: the noted retry's, and no other's (the
    /// re-ask's is a `note` entry, [`Run::reask`]).
    const fn note(self) -> Option<&'static str> {
        match self {
            Self::Retry(Retry::Noted) => Some(UNREADABLE_NOTE),
            Self::Fresh | Self::Retry(Retry::Forced) | Self::Reasked | Self::Limit => None,
        }
    }

    /// The request after a readable answer to this one, retry or re-ask or not: a fresh one.
    const fn after_readable(self) -> Self {
        match self {
            Self::Fresh
            | Self::Retry(Retry::Forced | Retry::Noted)
            | Self::Reasked
            | Self::Limit => Self::Fresh,
        }
    }

    /// The request after an unreadable answer to this one: the retry, forced when every tool can be constrained
    /// (`all_constrainable`), else noted; `None` when this request was the retry or the re-ask, whose unreadable answer
    /// ends the run, or the last turn's, which asks for no call and so has nothing to force.
    const fn after_unreadable(self, all_constrainable: bool) -> Option<Self> {
        match self {
            Self::Fresh if all_constrainable => Some(Self::Retry(Retry::Forced)),
            Self::Fresh => Some(Self::Retry(Retry::Noted)),
            Self::Retry(Retry::Forced | Retry::Noted) | Self::Reasked | Self::Limit => None,
        }
    }

    /// What the run does after an empty answer to this request, with `room` left: it asks once more after a fresh
    /// request, and only then. The re-ask's own empty answer is the second in the turn and ends the run; the retry of
    /// an unreadable answer spent the turn's one extra request; the last turn asks for no call, so nothing is asked of
    /// it again. Every state but a fresh request ends on an empty answer, so no loop runs without a usable answer in it.
    const fn after_empty(self, room: Room) -> Reask {
        match self {
            Self::Fresh => match room {
                Room::Left => Reask::Asked,
                Room::Spent => Reask::Barred,
            },
            Self::Reasked => Reask::Twice,
            Self::Retry(Retry::Forced | Retry::Noted) | Self::Limit => Reask::Barred,
        }
    }

    /// The request that follows `reask`: the re-ask when the run asks again, none when it ends.
    const fn after_reask(reask: Reask) -> Option<Self> {
        match reask {
            Reask::Asked => Some(Self::Reasked),
            Reask::Twice | Reask::Barred => None,
        }
    }
}

/// Whether this run compacts its own tool loop, and where that stands (design §8, "Inside a run"): the session's
/// [`Upkeep`] when the run starts, moved once a round by [`Rounds::after`] and by what the compaction came to.
///
/// ```text
///   Armed ── the last prompt reached the line, a round to summarize ─▶ compaction ─ written ─▶ Compacted
///     ▲                                                                    └ no summary ─▶ Off (CompactionStopped)
///     └──────────── Compacted ── the next prompt under the line ─┘   Compacted ── still at the line ─▶ Off (CompactionStopped)
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rounds {
    /// It does not, or no more in this run.
    Off,
    /// It compacts once the last request's prompt reaches the line.
    Armed(Line),
    /// It compacted after the last round: the prompt of the request that followed says whether that was enough.
    Compacted(Line),
}

/// What a round's end asks of the run's own compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Due {
    /// Nothing: the run goes on in this state.
    Nothing(Rounds),
    /// A compaction, at this line.
    Compact(Line),
    /// The compaction made after the last round left the request that followed at the line, `prompt` tokens: the run
    /// stops compacting, since another would summarize little more.
    Short(Line, Tokens),
}

impl Rounds {
    /// The state a run starts in, from the session's `upkeep`.
    const fn of(upkeep: Upkeep) -> Self {
        match upkeep {
            Upkeep::Off => Self::Off,
            Upkeep::Armed(line) => Self::Armed(line),
        }
    }

    /// What is due once a round is answered whose request the engine counted as `prompt` (`None`: it reported none,
    /// which reaches no line).
    fn after(self, prompt: Option<Tokens>) -> Due {
        match (self, prompt) {
            (Self::Off, _) => Due::Nothing(Self::Off),
            (Self::Armed(line), Some(prompt)) if line.due(prompt) => Due::Compact(line),
            (Self::Compacted(line), Some(prompt)) if line.due(prompt) => Due::Short(line, prompt),
            (Self::Armed(line) | Self::Compacted(line), _) => Due::Nothing(Self::Armed(line)),
        }
    }
}

/// The text of [`Event::CompactionStopped`] for a compaction that did not bring the next request under `line`.
fn short_refusal(line: Line, prompt: Tokens) -> Refusal {
    Refusal::of(&format!(
        "compaction_short: the run compacted its tool loop, and the request after it still read {prompt}, at or \
         over {}% of the {}-token window — the run goes on without compacting again; a request too long for the \
         context is refused by the engine",
        line.share(),
        line.window().get()
    ))
}

/// The text of [`Event::CompactionStopped`] for a window that leaves a summary no room after a list of `prompt` tokens.
fn no_room_refusal(line: Line, prompt: Tokens) -> Refusal {
    Refusal::of(&format!(
        "summary_no_room: the {}-token window leaves a summary no room after the {prompt} of the request — the run \
         goes on without compacting; a larger context, or a lower `compact_at`, leaves it room",
        line.window().get()
    ))
}

/// Turns in a row with no usable call where one was due (design §6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slips(u32);

impl Slips {
    /// The count the run starts with.
    const NONE: Self = Self(0);

    /// The count after a turn whose calls left it `open`: a turn with a usable call starts the count again, and one
    /// whose every call was a slip adds one.
    const fn after(self, open: Open) -> Self {
        match open {
            Open::Usable => Self::NONE,
            Open::Slipping => Self(self.0.saturating_add(1)),
        }
    }

    /// Whether the count reached `limit`, which ends the run [`Stop::SlipLimit`].
    const fn reached(self, limit: u32) -> bool {
        self.0 >= limit
    }
}

/// Answers in a row cut at the server's length limit (design §6.3): the run asks to go on after each, up to
/// [`super::Limits::cuts`] in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cuts(u32);

impl Cuts {
    /// The count the run starts with.
    const NONE: Self = Self(0);

    /// The count after an answer that leaves `then`: one more for a cut answer, none after any other, since an answer
    /// that was not cut is the model working within the limit again.
    const fn after(self, then: &Then) -> Self {
        match then {
            Then::Cut(_) => Self(self.0.saturating_add(1)),
            Then::Stop(_) | Then::Calls(_) | Then::Empty(_) => Self::NONE,
        }
    }

    /// Whether the count is past `limit`, the go-ons a run grants in a row: the cut answer ends the run [`Stop::Length`].
    const fn spent(self, limit: u32) -> bool {
        self.0 > limit
    }
}

/// What a run answers once the journal's closing sync went as `synced`, from how the run ended (design §3.3). Three
/// outcomes, each by its pair:
///
/// - ended well, synced well: the end;
/// - failed, and the sync either went well or is the unsettled journal's, which the failure itself left (a store error
///   in a write, after which the journal still synced the store, so the lines written before it are durable): the
///   failure is what the caller reads, and the session's next call settles the journal first;
/// - the sync failed: its error, the later one, is the one a caller can act on. So is the journal's `unsettled` over a
///   run that ended well, which a run does not do (a write that fails or is dropped ends the run in an error): a run
///   is never reported to have ended well over a journal that cannot vouch for it.
fn closing(
    ended: Result<RunEnd, RunError>,
    synced: Result<(), JournalError>,
) -> Result<RunEnd, RunError> {
    match (ended, synced) {
        (Ok(end), Ok(())) => Ok(end),
        (Err(error), Ok(()) | Err(JournalError::Unsettled { .. })) => Err(error),
        (Ok(_) | Err(_), Err(error)) => Err(error.into()),
    }
}

/// The one status an error to a request that carried images gets the hint of [`RunError::EngineWithImages`] on.
// PIN(2026-12-11): 400, the status of a refusal of the request itself, as bloomery words a refusal of images and as a
// server that does not know the words may; a 500 whose words are not a known server's refusal is that server's failure,
// not a guess about images, and fails the run as `Engine`, as any failure does (the known 400 and 500 are
// `engine::image_words::REFUSAL_STATUSES`).
const HINTED: u16 = 400;

/// How sending one request ended.
pub(super) enum Sending {
    /// The engine answered, and what the clock saw of the request.
    Answered(Box<(Completion, Observed)>),
    /// The engine refused or failed, with no retry the policy gives that failure.
    Failed(EngineError),
    /// The engine refused in a way the run retries, and the retries are over (design §6.3): the last refusal as the engine
    /// sent it, and why it was the last.
    GaveUp {
        /// The refusal of the last attempt.
        error: EngineError,
        /// Why no retry followed it.
        why: GaveUp,
    },
    /// The engine could not read the model's call (design §6.3).
    Unreadable {
        /// The engine's error, as sent.
        error: ServerError,
        /// What arrived before it.
        answer: Answer,
    },
    /// The engine refused the request as longer than its context.
    ContextFull(ServerError),
    /// The token fired before a retry's wait ended, or by the time it did ([`retry_wait`]); nothing more was sent.
    Cancelled,
}

/// What a request is for, which decides how its wait and its stream are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Asking {
    /// A model turn: the wait is [`Wait::RequestSent`] and the answer streams as events.
    Turn,
    /// A compaction's summary request (design §8): the wait is [`Wait::Summary`] and the answer does not stream, since a
    /// summary is not a turn's answer.
    Summary,
}

/// What a journaled answer leaves the loop to do.
enum Then {
    /// It made no call and was not cut: its turn ends, [`Stop::EndTurn`].
    Stop(Stop),
    /// Its calls, to answer in order.
    Calls(TurnCalls),
    /// It was cut at the server's length limit (finish `length`), with the calls it made, which none runs (design §6.3):
    /// the run asks it to go on, or ends [`Stop::Length`].
    Cut(Option<TurnCalls>),
    /// It held nothing ([`Answer::held_nothing`]): the `empty` entry says what the run does next.
    Empty(Reask),
}

impl Then {
    /// What `answer`, to the request `asked` says, leaves to do.
    fn of(answer: &Answer, asked: Asked) -> Self {
        match TurnCalls::of(answer.calls.clone()) {
            // A cut answer's calls never run, whether they read as whole or not: a server that builds the arguments from
            // its own markup can close a cut call's JSON (design §6.3).
            calls if answer.finish.as_deref() == Some(LENGTH) => Self::Cut(calls),
            Some(calls) => Self::Calls(calls),
            None if answer.held_nothing() => Self::Empty(asked.ask.after_empty(asked.room)),
            None => Self::Stop(Stop::EndTurn),
        }
    }
}

/// What the loop does after an answer, as [`Run::after_answer`] says.
enum Next {
    /// Runs the answer's calls; the next request is a fresh one.
    Calls(TurnCalls),
    /// Sends this request next, after what the path now ends with.
    Ask(Ask),
    /// Ends the run.
    Stop(Stop),
}

/// What the run's own compaction left between two rounds.
enum Upkept {
    /// The run goes on in this state; with the compaction header, the path's new last entry, when one was written.
    Goes(Rounds, Option<Arc<Entry>>),
    /// The token fired during the summary request: nothing was written.
    Cancelled,
}

/// The prompt count the engine reported for the request `entry`, an answer, was made by; `None` for one it did not.
fn prompt_of(entry: &Entry) -> Option<Tokens> {
    match &entry.body {
        EntryBody::Assistant(assistant) => reported(assistant.usage.reused),
        EntryBody::Header(_)
        | EntryBody::User(_)
        | EntryBody::Command(_)
        | EntryBody::Note(_)
        | EntryBody::Hook(_)
        | EntryBody::Cut(_)
        | EntryBody::Tool(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_)
        | EntryBody::Policy(_) => None,
    }
}

/// An answer journaled, as the loop reads it on.
struct Decided {
    /// Its `assistant` entry.
    entry: Arc<Entry>,
    /// What it leaves to do.
    then: Then,
}

/// One run over a session's state.
pub(super) struct Run<'s, 'c> {
    /// The session's state.
    pub(super) state: &'s mut State,
    /// What the run reads besides.
    pub(super) ctx: &'c Ctx<'c>,
    /// Whether the engine has answered a request of this run yet: a connection lost after that is a server that went away,
    /// and before it a server that was never there (design §6.3). Every way a turn's request ended feeds it
    /// ([`Earlier::after`]), inside the retry loop and out of it.
    pub(super) earlier: Earlier,
    /// The turn it is in and the calls it answered.
    pub(super) made: Made,
    /// Whether the run has asked the model once more about the todo items left ([`crate::todo::Nudge::Once`]).
    pub(super) nudged: Nudged,
    /// Number of times `stop` hooks have sent the model back to work in this run.
    pub(super) stop_hook_returns: u32,
}

impl<'s, 'c> Run<'s, 'c> {
    /// A run over `state` that the engine has not answered yet.
    pub(super) fn new(state: &'s mut State, ctx: &'c Ctx<'c>) -> Self {
        Self {
            state,
            ctx,
            earlier: Earlier::NoAnswer,
            made: Made::default(),
            nudged: Nudged::NotNudged,
            stop_hook_returns: 0,
        }
    }

    /// Builds the wire request for one turn, stripping tool calls when `mode` is [`TurnMode::AnswerOnly`].
    fn turn_request(&self, ask: Ask, mode: TurnMode) -> Result<ChatRequest, JournalError> {
        let request = self
            .state
            .projection
            .request(ask.fields(self.state.fields.clone()))
            .map_err(JournalError::from)?;
        Ok(match mode {
            TurnMode::Normal => request,
            TurnMode::AnswerOnly => request.without_calls(),
        })
    }

    /// Common context passed to lifecycle hooks for this session.
    pub(super) fn hook_context(&self) -> HookContext {
        HookContext {
            session_id: self.state.journal.session(),
            work_folder: self.state.hook_work_folder(),
        }
    }

    /// Emits [`Event::Hooked`] failure rows for any non-fatal hook failures reported on `event`.
    pub(super) fn emit_hook_failures(
        &self,
        event: HookEvent,
        tool: Option<&ToolName>,
        failures: Vec<HookFailureRecord>,
    ) {
        for record in failures {
            self.ctx.events.send(Event::Hooked {
                event,
                hook: record.hook,
                origin: record.origin,
                tool: tool.cloned(),
                entry: None,
                outcome: HookOutcome::Failed {
                    error: record.failure.kind,
                    detail: record.failure.detail,
                },
            });
        }
    }

    /// Appends one model-facing `hook` entry to the path and emits [`Event::Hooked`] with [`HookOutcome::Added`].
    pub(super) async fn append_hook_addition(
        &mut self,
        event: HookEvent,
        tool: Option<ToolName>,
        addition: HookText,
    ) -> Result<Arc<Entry>, JournalError> {
        let head = head_line(&addition.text);
        let label = crate::hooks::hook_label(&addition.hook, addition.origin);
        let text = format_hook_entry_text(event, &label, tool.as_ref(), &addition.text);
        let entry = self
            .append_path(EntryBody::Hook(HookEntry {
                event,
                hook: addition.hook.clone(),
                origin: addition.origin,
                tool: tool.clone(),
                stop_return: None,
                text,
            }))
            .await?;
        self.ctx.events.send(Event::Hooked {
            event,
            hook: addition.hook,
            origin: addition.origin,
            tool,
            entry: Some(entry.id),
            outcome: HookOutcome::Added { head },
        });
        Ok(entry)
    }

    /// Runs `session_start` hooks for `source` when configured, appending any returned context entries.
    pub(super) async fn run_session_start_hooks(
        &mut self,
        source: SessionStartSource,
        mut last: Arc<Entry>,
        cancel: &CancellationToken,
    ) -> Result<Arc<Entry>, JournalError> {
        if !self.ctx.seats.hooks.has_hooks(HookEvent::SessionStart) {
            return Ok(last);
        }
        let input = SessionStartInput {
            ctx: self.hook_context(),
            source,
        };
        let report = self.ctx.seats.hooks.session_start(&input, cancel).await;
        self.emit_hook_failures(HookEvent::SessionStart, None, report.failures);
        if cancel.is_cancelled() {
            return Ok(last);
        }
        for addition in report.verdict.additions {
            last = self
                .append_hook_addition(HookEvent::SessionStart, None, addition)
                .await?;
        }
        Ok(last)
    }

    /// Runs `user_prompt` hooks before the prompt enters the journal; returns context additions or [`RunError::PromptBlocked`].
    async fn run_user_prompt_hooks(
        &self,
        input: &UserInput,
        cancel: &CancellationToken,
    ) -> Result<Vec<HookText>, RunError> {
        if !self.ctx.seats.hooks.has_hooks(HookEvent::UserPrompt) {
            return Ok(Vec::new());
        }
        let prompt = input
            .parts()
            .iter()
            .map(|part| part.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let hook_input = UserPromptInput {
            ctx: self.hook_context(),
            prompt,
        };
        let report = self.ctx.seats.hooks.user_prompt(&hook_input, cancel).await;
        self.emit_hook_failures(HookEvent::UserPrompt, None, report.failures);
        if cancel.is_cancelled() {
            return Ok(Vec::new());
        }
        match report.verdict {
            UserPromptVerdict::Pass { additions } => Ok(additions),
            UserPromptVerdict::Block {
                hook,
                origin,
                reason,
            } => {
                self.ctx.events.send(Event::Hooked {
                    event: HookEvent::UserPrompt,
                    hook: hook.clone(),
                    origin,
                    tool: None,
                    entry: None,
                    outcome: HookOutcome::Blocked {
                        head: head_line(&reason),
                    },
                });
                Err(RunError::PromptBlocked {
                    hook: crate::hooks::hook_label(&hook, origin),
                    reason,
                })
            }
        }
    }

    /// Checks sendability, runs `user_prompt` hooks (before any journal write), records start policy, runs
    /// `session_start` hooks, and enters the user's prompt. Returns `Ok(Err(run_end))` if cancelled while hooks ran.
    ///
    /// An [`TurnMode::AnswerOnly`] prompt (such as `--output-schema`'s Phase 2 repair turn) is a continuation of the
    /// same run with `tool_choice: "none"`, not a new user prompt, so `user_prompt` hooks run once per run (in Phase 1)
    /// and are skipped for answer-only phases.
    async fn enter_with_hooks(
        &mut self,
        input: Option<UserInput>,
        cancel: &CancellationToken,
    ) -> Result<Result<Arc<Entry>, RunEnd>, RunError> {
        let mut last = self.tip_entry()?;
        // A path whose image cannot be had, or that the engine cannot see, is not sent, and nothing is written for it:
        // not the input, not a policy.
        self.sendable_to_engine()?;
        let prompt_additions = match &input {
            Some(user_input)
                if user_input.mode() == TurnMode::Normal
                    && self.ctx.seats.hooks.has_hooks(HookEvent::UserPrompt) =>
            {
                let additions = self.run_user_prompt_hooks(user_input, cancel).await?;
                if cancel.is_cancelled() {
                    return Ok(Err(RunEnd {
                        stop: Stop::Cancelled,
                        turns: 0,
                        last,
                    }));
                }
                additions
            }
            Some(_) | None => Vec::new(),
        };
        self.policy_start().await?;
        if input.is_some()
            && let Some(source) = self.state.start_hook.take()
            && self.ctx.seats.hooks.has_hooks(HookEvent::SessionStart)
        {
            last = self.run_session_start_hooks(source, last, cancel).await?;
            if cancel.is_cancelled() {
                return Ok(Err(RunEnd {
                    stop: Stop::Cancelled,
                    turns: 0,
                    last,
                }));
            }
        }
        if let Some(input) = input {
            last = self.enter(input, prompt_additions, last).await?;
        }
        Ok(Ok(last))
    }

    /// The run from its input to its end, before the closing sync: the input appended, then turn after turn until an
    /// answer without calls, a limit, the token or a failure.
    async fn turns(
        &mut self,
        input: Option<UserInput>,
        cancel: &CancellationToken,
    ) -> Result<RunEnd, RunError> {
        let mode = input.as_ref().map_or(TurnMode::Normal, UserInput::mode);
        let mut last = match self.enter_with_hooks(input, cancel).await? {
            Ok(last) => last,
            Err(ended) => return Ok(ended),
        };
        let ctx = self.ctx;
        let limits = &ctx.seats.limits;
        let max_turns = mode.max_turns(limits.turns);
        let mut turns: u32 = 0;
        let mut slips = Slips::NONE;
        let mut cuts = Cuts::NONE;
        let mut repeats = Repeats::new(limits.repeats);
        let mut ask = Ask::Fresh;
        let mut rounds = Rounds::of(self.state.upkeep);
        let stop = loop {
            if cancel.is_cancelled() {
                break Stop::Cancelled;
            }
            // The last turn is asked for after the limit was reached: it is the one request past the limit.
            let last_turn = ask == Ask::Limit;
            if turns >= max_turns && !last_turn {
                break Stop::TurnLimit;
            }
            // A turn boundary (design §7.8): what waits in the inbox is written before the request is built. The one
            // request past the limit and the retry of an unreadable answer take none, so what arrives for them waits for
            // the next run.
            if ask == Ask::Fresh {
                last = self.receive(last).await?.0;
                last = self.tell_time(last).await?;
            }
            if last_turn {
                let note = NoteEntry::of(NoteKind::Limit, limit_note(max_turns));
                last = self.append_note(note).await?;
            }
            turns = turns.saturating_add(1);
            self.made.begin(turns);
            ctx.events.send(Event::TurnStarted { turn: turns });
            let request = self.turn_request(ask, mode)?;
            let sent = self.sent(&request);
            let sending = self.complete(&request, cancel, Asking::Turn).await;
            self.earlier = self.earlier.after(&sending);
            let decided = match sending {
                Sending::Answered(heard) => {
                    let asked = Asked {
                        ask,
                        room: Room::after(turns, max_turns, cancel.is_cancelled()),
                    };
                    self.answered(turns, &request, sent, *heard, asked).await?
                }
                Sending::GaveUp { error, why } => return self.spent(turns, sent, error, why).await,
                Sending::Failed(error) => return self.send_failed(turns, sent, error, last).await,
                Sending::Unreadable { error, answer } => {
                    let unread = self.unreadable(turns, sent, answer, error, ask, &mut last);
                    let Some(next) = unread.await? else {
                        break Stop::TurnLimit;
                    };
                    ask = next;
                    continue;
                }
                Sending::ContextFull(error) => return Err(self.context_full(error)),
                Sending::Cancelled => break Stop::Cancelled,
            };
            last = Arc::clone(&decided.entry);
            cuts = cuts.after(&decided.then);
            let calls = match self
                .after_answer(
                    decided.then,
                    ask,
                    (turns, max_turns),
                    cuts,
                    &mut last,
                    cancel,
                )
                .await?
            {
                Next::Calls(calls) => {
                    ask = ask.after_readable();
                    calls
                }
                Next::Ask(next) => {
                    ask = next;
                    continue;
                }
                Next::Stop(stop) => break stop,
            };
            if last_turn || mode == TurnMode::AnswerOnly {
                // None of its calls runs: each is answered `turn_limit`, and the run ends.
                last = self.limited(calls, max_turns).await?;
                break Stop::TurnLimit;
            }
            let prompt = prompt_of(&decided.entry);
            let answered = self
                .calls(&decided.entry, calls, cancel, &mut repeats)
                .await?;
            last = answered.last;
            // A turn whose every call was `unknown_tool` or `bad_arguments` is a slip (design §6.2).
            let open = match answered.came {
                Answering::Halted(Halt::Cancelled) => break Stop::Cancelled,
                Answering::Halted(Halt::RepeatLimit) => break Stop::RepeatLimit,
                Answering::Halted(Halt::Fail(error)) => return Err(error),
                // The host's rejection is the model's next input, not a slip (design §6.4).
                Answering::Halted(Halt::Rejected) => Open::Usable,
                Answering::Open(open) => open,
            };
            slips = slips.after(open);
            if cancel.is_cancelled() {
                break Stop::Cancelled;
            }
            if slips.reached(limits.slips) {
                break Stop::SlipLimit;
            }
            // Between two rounds: the run's own compaction, when the context fills (design §8, "Inside a run").
            match self.upkeep(rounds.after(prompt), prompt, cancel).await? {
                Upkept::Goes(next, tip) => {
                    rounds = next;
                    last = tip.unwrap_or(last);
                }
                Upkept::Cancelled => break Stop::Cancelled,
            }
            // The limit is reached with the last turn's calls answered: one more request, to say where the run stands.
            if turns >= max_turns {
                ask = Ask::Limit;
            }
        };
        Ok(RunEnd { stop, turns, last })
    }

    /// What `then`, the answer to a request `ask` made in turn `turns` (against the mode's `max_turns`) after `cuts`
    /// cut answers in a row, leaves the loop to do besides running calls (design §6.2, §6.3): the stop check of an
    /// answer that ended its turn, the re-ask of an empty one, the go-on of a cut one. `last`, the path's tip, moves
    /// with every entry written here.
    ///
    /// Using `max_turns` (which is `1` for [`TurnMode::AnswerOnly`]) keeps an answer-only phase such as
    /// `--output-schema`'s repair turn from bouncing: `left` is `false` on turn 1, so `stop` hooks run observe-only
    /// (`Bounce::Not`) and never send the model back into another turn without tools (and never exceed the stop-return
    /// bound).
    async fn after_answer(
        &mut self,
        then: Then,
        ask: Ask,
        (turns, max_turns): (u32, u32),
        cuts: Cuts,
        last: &mut Arc<Entry>,
        cancel: &CancellationToken,
    ) -> Result<Next, RunError> {
        let ctx = self.ctx;
        let limits = &ctx.seats.limits;
        let last_turn = ask == Ask::Limit;
        Ok(match then {
            // An answer that ended its turn by itself: the inbox, then the stop check, decide (`Run::ended`).
            Then::Stop(Stop::EndTurn) => {
                let left = turns < max_turns;
                match self.ended(last, last_turn, left, cancel).await? {
                    Some(stop) => Next::Stop(stop),
                    None => Next::Ask(ask.after_readable()),
                }
            }
            // The last turn's answer, whatever it is, ends the run at its limit, its text the run's last message.
            Then::Stop(_) | Then::Empty(_) if last_turn => Next::Stop(Stop::TurnLimit),
            Then::Stop(stop) => Next::Stop(stop),
            // An answer that held nothing takes none of the inbox's looks (design §7.8): the re-ask is not a turn
            // boundary, so what arrives meanwhile is read at the next boundary or at the end of the re-ask's own
            // answer, and a run that ends on its empty answers leaves the rest of the file for the next run.
            Then::Empty(reask) => match self.reask(reask).await? {
                Some((next, note)) => {
                    *last = note;
                    Next::Ask(next)
                }
                None => Next::Stop(Stop::EndTurn),
            },
            Then::Calls(calls) => Next::Calls(calls),
            // A cut answer: its calls are answered and not run, then the run asks it to go on, while go-ons in a row
            // and turns are left (design §6.3); the last turn's ends the run at its limit, as any answer of it does.
            Then::Cut(calls) => {
                if let Some(calls) = calls {
                    *last = self.cut(calls).await?;
                }
                let room = Room::after(turns, max_turns, cancel.is_cancelled());
                if last_turn {
                    Next::Stop(Stop::TurnLimit)
                } else if cuts.spent(limits.cuts) || room == Room::Spent {
                    Next::Stop(Stop::Length)
                } else {
                    *last = self
                        .append_note(NoteEntry::of(NoteKind::Length, length_note()))
                        .await?;
                    Next::Ask(ask.after_readable())
                }
            }
        })
    }

    /// Does what `due` asks between two rounds (design §8, "Inside a run"): nothing; a compaction of the tool loop, with
    /// the open round, whose request the engine counted as `prompt`, kept; or stopping. A compaction that gives no
    /// summary writes nothing and stops the run's compactions with [`Event::CompactionStopped`]; the run goes on either
    /// way. The new state, and the compaction header when one was written.
    async fn upkeep(
        &mut self,
        due: Due,
        prompt: Option<Tokens>,
        cancel: &CancellationToken,
    ) -> Result<Upkept, RunError> {
        let stopped = |run: &Self, refusal: Refusal| {
            run.ctx.events.send(Event::CompactionStopped { refusal });
            Ok(Upkept::Goes(Rounds::Off, None))
        };
        let line = match due {
            Due::Nothing(rounds) => return Ok(Upkept::Goes(rounds, None)),
            Due::Short(line, prompt) => return stopped(self, short_refusal(line, prompt)),
            Due::Compact(line) => line,
        };
        // Nothing between the opening and the open round yet: the next round's end asks again.
        let Ok(cut) = compaction::round_cut(self.state.projection.path()) else {
            return Ok(Upkept::Goes(Rounds::Armed(line), None));
        };
        let prompt = prompt.unwrap_or_else(|| line.window());
        let Some(limit) = line.room(prompt) else {
            return stopped(self, no_room_refusal(line, prompt));
        };
        match self
            .summarized(cut, Some(limit), CompactTrigger::Auto, cancel)
            .await
        {
            Ok(Summarized::Written(header)) => {
                Ok(Upkept::Goes(Rounds::Compacted(line), Some(header)))
            }
            Ok(Summarized::Cancelled) => Ok(Upkept::Cancelled),
            Err(
                error @ (RunError::SummaryFailed { .. }
                | RunError::SummaryTooLong { .. }
                | RunError::SummaryCalled { .. }
                | RunError::SummaryEmpty
                | RunError::SummaryShort { .. }
                | RunError::SummaryCut),
            ) => stopped(self, Refusal::of_run(&error)),
            Err(error) => Err(error),
        }
    }

    /// What follows an answer the engine could not read (its `error` and the `answer` that arrived) to a request `ask` made in
    /// turn `turns`: the answer is journaled off the path, and the request is made once more (design §6.3), after a note
    /// when the way of asking calls for one, which moves `last`; `None` is the last turn, which asked for no call: an
    /// answer the server could not read ends the run at its limit, as an answer that made no call does.
    async fn unreadable(
        &mut self,
        turns: u32,
        sent: Sent,
        answer: Answer,
        error: ServerError,
        ask: Ask,
        last: &mut Arc<Entry>,
    ) -> Result<Option<Ask>, RunError> {
        *last = self.refused(turns, sent, answer, &error).await?;
        let all_constrainable = self.state.tools.all_constrainable();
        let Some(next) = ask.after_unreadable(all_constrainable) else {
            if ask == Ask::Limit {
                return Ok(None);
            }
            return Err(RunError::Unreadable { error });
        };
        if let Some(note) = next.note() {
            *last = self.append_retry_note(note).await?;
        }
        Ok(Some(next))
    }

    /// The end of a run whose request `sent` was given up on after its retries: a stream that failed on its last attempt
    /// leaves what arrived as a `partial`, as a stream that failed always did, and a refusal before any stream writes none.
    async fn spent(
        &mut self,
        turns: u32,
        sent: Sent,
        error: EngineError,
        why: GaveUp,
    ) -> Result<RunEnd, RunError> {
        self.partial(turns, sent, &error).await?;
        Err(RunError::gave_up(error, why))
    }

    /// The end of a run whose request `sent` failed with `error`: a request the token cancelled keeps what arrived of its
    /// answer as a `partial` and ends the run `Cancelled`, with that entry its last (or `last` when nothing arrived); any
    /// other failure is the run's error, after the `partial` is written.
    async fn send_failed(
        &mut self,
        turns: u32,
        sent: Sent,
        error: EngineError,
        last: Arc<Entry>,
    ) -> Result<RunEnd, RunError> {
        let partial = self.partial(turns, sent, &error).await?;
        if let EngineError::Cancelled { .. } = error {
            return Ok(RunEnd {
                stop: Stop::Cancelled,
                turns,
                last: partial.unwrap_or(last),
            });
        }
        Err(self.refusal_of(error))
    }

    /// Appends the run's input after `last`: a cut answer carried first, then the notes due, then any `user_prompt`
    /// hook context entries, then the person's parts, then the todo block when one is due ([`Run::todo_note`]), at the
    /// tail of the message. The answer is the last entry written.
    async fn enter(
        &mut self,
        input: UserInput,
        prompt_additions: Vec<HookText>,
        mut last: Arc<Entry>,
    ) -> Result<Arc<Entry>, JournalError> {
        self.carry_cut().await?;
        let (notes, parts) = input.into_entries();
        // The run's time limit, when it has one, is the run's first note.
        last = self.tell_time(last).await?;
        for note in notes {
            last = self.append_note(note).await?;
        }
        for addition in prompt_additions {
            last = self
                .append_hook_addition(HookEvent::UserPrompt, None, addition)
                .await?;
        }
        for part in parts {
            last = self.append_path(EntryBody::User(part)).await?;
        }
        self.todo_note(last).await
    }

    /// The todo block due at the tail of the run's first message ([`Standing::due`]): what the person changed since the
    /// model last saw the list, or a list carried with items left that no note has shown since it changed. Each is
    /// written once for a change; nothing when the session does not list the `todo` tool (the switch is off, or the
    /// harness has no such tool). `last` stays the tip when nothing is due.
    async fn todo_note(&mut self, last: Arc<Entry>) -> Result<Arc<Entry>, JournalError> {
        if !self.state.tools.has(todo::TOOL) {
            return Ok(last);
        }
        let note = {
            let standing = self.state.todo.standing();
            standing.due().map(|due| due.note(standing.list()))
        };
        match note {
            Some(note) => self.append_note(note).await,
            None => Ok(last),
        }
    }

    /// Appends the context note the noted retry of an unreadable answer ends with: a `user` entry, which the request
    /// carries joined with the entries around it.
    async fn append_retry_note(&mut self, note: &str) -> Result<Arc<Entry>, JournalError> {
        self.append_path(EntryBody::User(UserEntry {
            text: note.to_owned(),
            origin: Origin::Note,
            image: None,
        }))
        .await
    }

    /// Ends the run `ended` with the journal synced (design §3.3: a run's last entry is synced however the run
    /// ends), and answers as [`closing`] says.
    pub(super) async fn end(
        &mut self,
        ended: Result<RunEnd, RunError>,
    ) -> Result<RunEnd, RunError> {
        let synced = self.state.journal.sync().await;
        closing(ended, synced)
    }

    /// Carries the answer the person stopped into the next request: when the journal's last entry that is not a side
    /// entry is the `partial` of an answer cancelled with text, and that `partial` hangs off the path's tip, writes the
    /// `cut` entry on the path (design §3.1, §3.4) before the prompt's own entries. Nothing else carries one: a path that
    /// has moved on (a command, a compaction, another run), a head moved elsewhere, an answer that ended any other way,
    /// and an answer with no text are each a `partial` that stays off the path, as it always was.
    async fn carry_cut(&mut self) -> Result<(), JournalError> {
        let tip = self.tip();
        let carried = self
            .state
            .journal
            .tree()
            .last_non_side()
            .filter(|entry| entry.parent == Some(tip))
            .and_then(|entry| {
                if let EntryBody::Partial(partial) = &entry.body
                    && partial.ended == Ended::Cancelled
                {
                    CutEntry::carrying(entry.id, &partial.answer)
                } else {
                    None
                }
            });
        if let Some(cut) = carried {
            self.append_path(EntryBody::Cut(cut)).await?;
        }
        Ok(())
    }

    /// The active path's last entry.
    pub(super) fn tip_entry(&self) -> Result<Arc<Entry>, JournalError> {
        // A projection's path holds at least its root header; an empty one fails to project, as here.
        self.state
            .projection
            .path()
            .last()
            .map(Arc::clone)
            .ok_or(JournalError::Path(ProjectionError::NoHeader))
    }

    /// The active path's last entry's id.
    fn tip(&self) -> EntryId {
        self.state.projection.path().last().map_or_else(
            || self.state.journal.tree().active_entry(),
            |entry| entry.id,
        )
    }

    /// Appends a `note` entry at the tip, as a path entry, and says so ([`Event::Noted`]).
    pub(super) async fn append_note(
        &mut self,
        note: NoteEntry,
    ) -> Result<Arc<Entry>, JournalError> {
        let (kind, text) = (note.note, Arc::<str>::from(note.text.as_str()));
        let entry = self.append_path(EntryBody::Note(note)).await?;
        self.ctx.events.send(Event::Noted {
            entry: entry.id,
            note: kind,
            text,
        });
        Ok(entry)
    }

    /// An entry hanging off the tip, made now.
    pub(super) fn entry(&self, body: EntryBody) -> Entry {
        Entry {
            id: self.ctx.seats.ids.entry(),
            parent: Some(self.tip()),
            at: self.ctx.seats.clock.now(),
            body,
        }
    }

    /// Appends a path entry at the tip and moves the projection and the tally over it.
    pub(super) async fn append_path(
        &mut self,
        body: EntryBody,
    ) -> Result<Arc<Entry>, JournalError> {
        self.append_path_as(body, Durability::Written).await
    }

    /// Appends a path entry as [`Run::append_path`] does, with `durability`: a synced append makes every earlier
    /// line durable too.
    pub(super) async fn append_path_as(
        &mut self,
        body: EntryBody,
        durability: Durability,
    ) -> Result<Arc<Entry>, JournalError> {
        let entry = self.entry(body);
        let entry = self.state.journal.append(entry, durability).await?;
        self.state
            .projection
            .push_with(Arc::clone(&entry), self.state.journal.tree().images())?;
        let tail_depth = match &entry.body {
            EntryBody::Header(header) => match &header.why {
                crate::entry::Why::Compaction(compaction) => self
                    .state
                    .journal
                    .tree()
                    .path_depth(entry.id, compaction.tail_start),
                crate::entry::Why::Start
                | crate::entry::Why::Tools
                | crate::entry::Why::System
                | crate::entry::Why::Settings
                | crate::entry::Why::Wire => None,
            },
            EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_) => None,
        };
        self.state.requests.advance(&entry);
        self.state.todo.observe_path(&entry, tail_depth);
        self.state.checks.observe(&entry);
        Ok(entry)
    }

    /// Appends a side entry (`started`, `policy`) off the tip, synced: it and every line before it are durable.
    pub(super) async fn append_side(
        &mut self,
        body: EntryBody,
    ) -> Result<Arc<Entry>, JournalError> {
        let entry = self.entry(body);
        self.state.journal.append(entry, Durability::Synced).await
    }

    /// Writes the `policy` entry the session's calls run under (design §3.1, §7.5), when it lists tools and its
    /// journal's last start entry says otherwise: the first run, or a harness with another approver or environment.
    async fn policy_start(&mut self) -> Result<(), JournalError> {
        let Some(seat) = &self.ctx.seats.tools else {
            return Ok(());
        };
        if self.state.tools.toolbox().is_none() {
            return Ok(());
        }
        let recorded = self.state.journal.tree().policy_start();
        if recorded == Some(&seat.start) {
            return Ok(());
        }
        self.append_side(EntryBody::Policy(PolicyEntry {
            event: seat.start.clone(),
        }))
        .await?;
        Ok(())
    }

    /// The tokens the engine is predicted to read again for the request the active path sends now: the price's
    /// upper bound (design §4.3), when counts and the reuse fact back one; `None` otherwise, never a guess.
    fn reread_estimate(&self) -> Option<Tokens> {
        let state = &self.state;
        price::projected(
            state.journal.tree(),
            &state.projection,
            state.requests.tip(),
            &state.requests.cached(state.engine.id()),
            &state.facts,
        )
        .reread()
    }

    /// Whether the active path can be sent to the session's engine: every image it holds has its bytes, and the engine
    /// takes images when it holds any (the vision design §d). This is the one place the rule is applied, before a run's
    /// input is appended and before a compaction's summary is asked, so a path whose images the engine cannot read is
    /// refused with the journal as it was.
    ///
    /// # Errors
    ///
    /// [`RunError::Journal`] for an image whose bytes cannot be had (`image_unavailable`); [`RunError::ImagesNeedSight`]
    /// for images on an engine that does not see.
    pub(super) fn sendable_to_engine(&self) -> Result<(), RunError> {
        let projection = &self.state.projection;
        projection.sendable().map_err(JournalError::from)?;
        let images = projection.images();
        match (images.first, self.state.sight.sees()) {
            (Some(first), None) => Err(RunError::ImagesNeedSight {
                count: images.count,
                engine: self.state.engine.id().clone(),
                first,
                sight: self.state.sight,
            }),
            (Some(_), Some(_)) | (None, _) => Ok(()),
        }
    }

    /// The run's error for an engine's failure. An error to a request that carried images, by an engine believed to take
    /// them, is [`RunError::ImageRefused`] when the server's words say it takes no image input on a status such a
    /// refusal comes with, 400 or 500 ([`refuses_images`]), with the message as it came; any other 400 keeps its own class
    /// and text and gains the hint line of [`RunError::EngineWithImages`]; every other failure, a 500 of other words
    /// included, is [`RunError::Engine`].
    fn refusal_of(&self, error: EngineError) -> RunError {
        let images = self.state.projection.images().count;
        if images > 0
            && self.state.sight.sees().is_some()
            && let EngineError::Http {
                status,
                error: sent,
                ..
            } = &error
        {
            if refuses_images(*status, &sent.message) {
                return RunError::ImageRefused {
                    error: sent.clone(),
                };
            }
            if *status == HINTED {
                return RunError::EngineWithImages { error, images };
            }
        }
        RunError::Engine(error)
    }

    /// The refusal of a request the engine took as too long for its context: with the relief the path allows.
    fn context_full(&self, error: ServerError) -> RunError {
        let relief = Relief::of(self.state.projection.path());
        RunError::ContextFull { error, relief }
    }

    /// What the journal records of `request`.
    pub(super) fn sent(&self, request: &ChatRequest) -> Sent {
        Sent {
            digest: request.digest(),
            messages: u32::try_from(request.messages().len()).unwrap_or(u32::MAX),
            engine: self.state.engine.id().clone(),
            fields: request.fields().clone(),
        }
    }

    /// Sends `request`, with the retries design §6.3 gives a refusal before any stream began and a stream that failed for
    /// load or went silent: attempt it, and when it is refused wait the policy's wait and attempt it again, until it is
    /// answered, the policy gives up or the token fires.
    /// The run's [`Run::earlier`] decides whether a lost connection is waited for.
    pub(super) async fn complete(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
        asking: Asking,
    ) -> Sending {
        let seats = self.ctx.seats;
        let rule = &seats.limits.retries;
        let of = u32::try_from(rule.after.len()).unwrap_or(u32::MAX);
        let reread_estimate = match asking {
            Asking::Turn => self.reread_estimate(),
            Asking::Summary => None,
        };
        let limit = first_token_limit(request, &self.state.facts);
        let mut phase = Phase::Attempting(Attempt::first(self.earlier));
        loop {
            phase = match phase {
                Phase::Attempting(attempt) => {
                    let sent = self
                        .send_once(request, cancel, asking, reread_estimate, limit)
                        .await;
                    let error = match sent {
                        Ok(heard) => return Sending::Answered(Box::new(heard)),
                        Err(error) => error,
                    };
                    let refused = Phase::refused(
                        error,
                        attempt,
                        seats.clock.now(),
                        seats.jitter.as_ref(),
                        rule,
                    );
                    match refused {
                        Ok(phase) => phase,
                        Err(over) => return *over,
                    }
                }
                Phase::Waiting(waiting) => {
                    self.ctx.events.send(Event::Waiting {
                        wait: waiting.event(of),
                        since: seats.clock.now(),
                    });
                    match retry_wait(seats.timer.as_ref(), waiting.after(), cancel).await {
                        Waited::Elapsed => waiting.elapsed(),
                        Waited::Cancelled => return Sending::Cancelled,
                    }
                }
                Phase::GaveUp { error, why } => return Sending::GaveUp { error, why },
            };
        }
    }

    /// One attempt of `request`: announced as a wait, streamed as events, and bounded by the first-token `limit`. What
    /// the clock saw of it comes with the answer, from the send of this attempt: a wait before the attempt, for a
    /// retry, is no part of it.
    async fn send_once(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
        asking: Asking,
        reread_estimate: Option<Tokens>,
        limit: Option<Millis>,
    ) -> Result<(Completion, Observed), EngineError> {
        let seats = self.ctx.seats;
        let engine = Arc::clone(&self.state.engine);
        let since = seats.clock.now();
        self.ctx.events.send(Event::Waiting {
            wait: match asking {
                Asking::Turn => Wait::RequestSent {
                    reread_estimate,
                    first_token_limit: limit,
                },
                Asking::Summary => Wait::Summary,
            },
            since,
        });
        let arrived = AtomicBool::new(false);
        let pulse = Pulse::default();
        let mut sink = Events {
            channel: self.ctx.events,
            clock: seats.clock.as_ref(),
            timing: Timing::sent(since),
            arrived: &arrived,
            pulse: &pulse,
            asking,
        };
        // The idle limit stops the engine through its own token, a child of the run's, so the answer that arrived comes back.
        let stop = cancel.child_token();
        let call = engine.complete(request, &mut sink, &stop);
        let call: BoxFuture<'_, Result<Completion, EngineError>> = match seats.limits.idle {
            None => call,
            Some(idle) => Box::pin(idle_within(
                call,
                &pulse,
                seats.timer.as_ref(),
                idle,
                &stop,
                cancel,
            )),
        };
        let completion = match limit {
            None => call.await,
            Some(limit) => {
                first_token_within(call, &arrived, seats.timer.sleep(limit), limit).await
            }
        }?;
        // The call is over, so the sink is free: its timing is consumed here, once, at the end of the answered attempt.
        let observed = sink.timing.end(seats.clock.now());
        Ok((completion, observed))
    }

    /// What follows an empty answer, as its `empty` entry says (`reask`): when the run asks again, the `note` entry the next
    /// request ends with, which says so to the model, and that request's [`Ask`]; `None` when the run ends. The note is
    /// written ahead of the request, as every entry of a run is: [`Room`] already counted the turns and the token, so a
    /// note is never written for a request the limit forbids, and a token that fires after it ends the run with the
    /// note on the path, which the next prompt carries.
    async fn reask(&mut self, reask: Reask) -> Result<Option<(Ask, Arc<Entry>)>, JournalError> {
        let Some(next) = Ask::after_reask(reask) else {
            return Ok(None);
        };
        let note = self
            .append_note(NoteEntry::of(NoteKind::Empty, empty_note()))
            .await?;
        Ok(Some((next, note)))
    }

    /// Journals a completed answer with its verdict (Deciding), and records the request for later floors: an `assistant`
    /// entry on the path, or, for an answer that held nothing, an `empty` entry off it.
    async fn answered(
        &mut self,
        turn: u32,
        request: &ChatRequest,
        sent: Sent,
        heard: (Completion, Observed),
        asked: Asked,
    ) -> Result<Decided, RunError> {
        let (completion, observed) = heard;
        let Completion {
            answer,
            usage,
            cache_refused,
            told,
            model,
        } = completion;
        let speed = Speed::of(told, observed, usage.completion);
        let state = &*self.state;
        let verdict = state.requests.verdict(
            &ThisRequest {
                projection: &state.projection,
                messages: sent.messages,
                tree: state.journal.tree(),
            },
            state.engine.id(),
            &state.facts,
            usage.reused,
            cache_refused.as_deref(),
        );
        let seen = self.seen(&sent, reported(usage.reused));
        let finish = answer.finish.clone();
        let then = Then::of(&answer, asked);
        let (entry, end, held) = match then {
            Then::Empty(reask) => {
                let entry = self
                    .state
                    .journal
                    .append(
                        self.entry(EntryBody::Empty(EmptyEntry {
                            answer,
                            request: sent,
                            usage,
                            speed: Some(speed),
                            verdict: verdict.clone(),
                            reask,
                            model: model.clone(),
                        })),
                        Durability::Written,
                    )
                    .await?;
                (entry, TurnEnd::Empty { reask }, None)
            }
            Then::Stop(_) | Then::Calls(_) | Then::Cut(_) => {
                let entry = self
                    .append_path(EntryBody::Assistant(AssistantEntry {
                        answer,
                        request: sent,
                        usage,
                        speed: Some(speed),
                        verdict: verdict.clone(),
                        model: model.clone(),
                    }))
                    .await?;
                // The list plus its answer: the chain one message past the request, now that the answer closed it.
                let held = self
                    .state
                    .projection
                    .digest_at(request.messages().len().saturating_add(1));
                (entry, TurnEnd::Answered { finish }, held)
            }
        };
        self.state
            .requests
            .record(&seen.engine, seen.prior, seen.parent, held, seen.chain);
        self.ctx.events.send(Event::TurnEnded {
            turn,
            entry: entry.id,
            end,
            usage,
            reread: usage.reused.reread(),
            verdict,
            speed: Some(speed),
            model,
        });
        Ok(Decided { entry, then })
    }

    /// Where `sent`, a request of the run, stands as the floor reads it: its `prior` (with `prompt` the count the engine
    /// reported for it, when it did) and the path entry it hangs off, read before the answer's entry is written. The one
    /// owner of the record, for an answer, a `partial`, a `refused` and an `empty` entry alike.
    fn seen(&self, sent: &Sent, prompt: Option<Tokens>) -> Seen {
        let tally = self.state.requests.tip();
        Seen {
            prior: Prior {
                digest: sent.digest,
                messages: sent.messages,
                prompt,
                reasoning_after_user: tally.reasoning_after_user,
                users: tally.users,
            },
            parent: self.tip(),
            engine: sent.engine.clone(),
            chain: self.state.projection.prefix_chain(),
        }
    }

    /// Journals what arrived of an answer that did not finish as a synced `partial` entry, and records the request;
    /// `None` for an error no stream began on, which writes nothing.
    async fn partial(
        &mut self,
        turn: u32,
        sent: Sent,
        error: &EngineError,
    ) -> Result<Option<Arc<Entry>>, RunError> {
        let ended = match error {
            EngineError::Cancelled { .. } => Ended::Cancelled,
            EngineError::StreamCut { .. } => Ended::Cut,
            EngineError::StreamError { error, .. } => Ended::StreamError {
                error: error.clone(),
            },
            EngineError::Malformed { what, .. } => Ended::Malformed { what: what.clone() },
            EngineError::FirstTokenTimeout { waited } => {
                Ended::FirstTokenTimeout { waited: *waited }
            }
            EngineError::StreamStalled { idle, .. } => Ended::Stalled { idle: *idle },
            EngineError::Connect { .. } | EngineError::Http { .. } => return Ok(None),
        };
        let answer = error.partial().cloned().unwrap_or_default();
        let seen = self.seen(&sent, None);
        let entry = self.entry(EntryBody::Partial(PartialEntry {
            request: sent,
            answer,
            ended: ended.clone(),
        }));
        let entry = self.state.journal.append(entry, Durability::Synced).await?;
        self.state
            .requests
            .record(&seen.engine, seen.prior, seen.parent, None, seen.chain);
        self.ctx.events.send(Event::TurnEnded {
            turn,
            entry: entry.id,
            end: TurnEnd::Partial { ended },
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
            reread: None,
            verdict: Verdict::NotReported,
            speed: None,
            model: None,
        });
        Ok(Some(entry))
    }
}

/// A request of the run as the floor reads it, taken before its answer's entry is written ([`Run::seen`]).
struct Seen {
    /// The request's own record.
    prior: Prior,
    /// The last path entry it sent.
    parent: EntryId,
    /// The engine that answered it.
    engine: EngineId,
    /// Prefix digests of the request's list, captured before the answer is appended.
    chain: Vec<crate::digest::PrefixDigest>,
}

impl Run<'_, '_> {
    /// Journals an answer the engine could not read as a `refused` entry, off the path (design §3.1, §6.3), and
    /// records its request; its turn ends [`TurnEnd::Refused`].
    async fn refused(
        &mut self,
        turn: u32,
        sent: Sent,
        answer: Answer,
        error: &ServerError,
    ) -> Result<Arc<Entry>, RunError> {
        let seen = self.seen(&sent, None);
        let entry = self.entry(EntryBody::Refused(RefusedEntry {
            request: sent,
            answer,
            error: error.clone(),
        }));
        let entry = self
            .state
            .journal
            .append(entry, Durability::Written)
            .await?;
        self.state
            .requests
            .record(&seen.engine, seen.prior, seen.parent, None, seen.chain);
        self.ctx.events.send(Event::TurnEnded {
            turn,
            entry: entry.id,
            end: TurnEnd::Refused {
                error: error.clone(),
            },
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
            reread: None,
            verdict: Verdict::NotReported,
            speed: None,
            model: None,
        });
        Ok(entry)
    }
}

/// How a retry's wait ended.
enum Waited {
    /// The wait elapsed and the token had not fired: the request goes again.
    Elapsed,
    /// The token fired before the wait elapsed, or by the time it did: no further request is made (design §6.2,
    /// Rendering: a fired token sends nothing).
    Cancelled,
}

/// Waits `after` on `timer` before a request goes again, and says which ended it. A token that fired before the wait
/// elapsed cuts it. A token that is fired by the time it elapsed wins the tie by this rule: it is read once more after
/// the wait, so the outcome does not depend on which of the two a poll saw first (`run_until_cancelled` prefers the
/// wait). A token that fires after that read finds the request sent: the run then writes a `partial` for it, as for
/// any request cut while it waits.
///
/// Cancel safety: dropped, nothing happened, as the timer's `sleep` is.
async fn retry_wait(timer: &dyn Timer, after: Millis, cancel: &CancellationToken) -> Waited {
    let elapsed = cancel.run_until_cancelled(timer.sleep(after)).await;
    if elapsed.is_some() && !cancel.is_cancelled() {
        Waited::Elapsed
    } else {
        Waited::Cancelled
    }
}

/// The sink a turn streams into: each delta becomes an event, the first preceded by [`Event::FirstToken`].
struct Events<'a> {
    /// The session's events.
    channel: &'a Channel,
    /// The clock seat.
    clock: &'a dyn Clock,
    /// The request's stream on the clock seat: sent, then streaming; consumed once, when the request ends.
    timing: Timing,
    /// Set by the first delta, for the first-token limit, which reads it while the engine holds this sink.
    arrived: &'a AtomicBool,
    /// Told of every delta, for the idle limit, which reads it while the engine holds this sink.
    pulse: &'a Pulse,
    /// What the request is for: a summary's deltas set `arrived` and are not sent.
    asking: Asking,
}

impl Sink for Events<'_> {
    fn heard(&mut self) {
        self.pulse.heard();
    }

    fn delta(&mut self, delta: Delta<'_>) {
        let (timing, arrival) = self.timing.arrive(self.clock.now());
        self.timing = timing;
        self.pulse.beat();
        match arrival {
            Arrival::First { waited } => {
                self.arrived.store(true, Ordering::Release);
                if self.asking == Asking::Turn {
                    self.channel.send(Event::FirstToken { waited });
                }
            }
            Arrival::Later => {}
        }
        if self.asking == Asking::Summary {
            return;
        }
        self.channel.send(match delta {
            Delta::Text(text) => Event::TextDelta { text: text.into() },
            Delta::Reasoning(text) => Event::ThoughtDelta { text: text.into() },
            Delta::CallStart { index, id, name } => Event::CallStart {
                index,
                id: CallId::new(id),
                name: ToolName::new(name),
            },
            Delta::CallArgs { index, piece } => Event::CallArgs {
                index,
                piece: piece.into(),
            },
        });
    }
}

/// The base of design §6.3's first-token limit, before the time to read the prompt is added.
// PIN(2026-12-09): design §6.3's 30 s.
const FIRST_TOKEN_BASE: Millis = Millis::new(30_000);

/// How many times longer than the rate says the limit lets the read of the request take, when the rate is one a probe
/// measured on a short prompt (`tongs doctor --save`) and not the slowest one the engine was seen to have.
// PIN(2026-12-12): 4, a design value [u], not measured here. A probe reads a few hundred tokens, and an engine reads a
// long prompt slower per token (design §6.3 recorded 77.7 s for a cold 32k prompt on an M5), so the probed rate is the
// optimistic end of the engine's rates. The limit errs long, never short (a request cut off while the engine is still
// reading is lost work, and the next attempt meets the same limit; a limit too long only waits longer on a hung
// server, and the transport's 600 s ceiling ends that); 4 lets an engine read a long prompt 3 times slower than the
// probe saw and still answer inside the limit, with a third of that to spare. A rate that was configured or declared is
// the person's or the server's own word for the slowest, so it is not multiplied.
pub const PROBED_READ_MARGIN: u64 = 4;

/// What multiplies the read time of the request in the limit for a rate that came from `source`. Every source is named,
/// so a new one has to say what it is worth here.
const fn read_margin(source: &FactSource) -> u64 {
    match source {
        FactSource::Probed { .. } => PROBED_READ_MARGIN,
        FactSource::Declared { .. } | FactSource::Configured | FactSource::Default => 1,
    }
}

/// Design §6.3's first-token limit, when the engine's slowest prefill rate is known: [`FIRST_TOKEN_BASE`] plus the time
/// to read the whole request cold at that rate, times [`PROBED_READ_MARGIN`] when the rate is a probe's. A give-up
/// limit may err long, never short, so it does not assume the engine still holds anything, and the request's bytes
/// (header and messages) stand for its tokens: a derived bound, since a byte-level vocabulary never has more tokens
/// than bytes and the template's markup is shorter than the JSON around each message.
fn first_token_limit(request: &ChatRequest, facts: &EngineFacts) -> Option<Millis> {
    let fact = facts.prefill.as_ref()?;
    let rate = fact.value;
    let bytes = request
        .messages()
        .iter()
        .fold(request.header().as_bytes().len(), |sum, message| {
            sum.saturating_add(message.as_bytes().len())
        });
    let read = rate.time(Tokens::new(u64::try_from(bytes).unwrap_or(u64::MAX)));
    Some(Millis::new(FIRST_TOKEN_BASE.get().saturating_add(
        read.get().saturating_mul(read_margin(&fact.source)),
    )))
}

/// `call`'s answer, or [`EngineError::FirstTokenTimeout`] when `timer` (`limit` long) ends before its first delta set
/// `arrived`. The limit bounds only the wait for the first delta; after it the answer streams as long as it takes.
/// Cancel safety: dropped, `call` is dropped with it, as the run drops an engine call.
async fn first_token_within(
    call: BoxFuture<'_, Result<Completion, EngineError>>,
    arrived: &AtomicBool,
    timer: BoxFuture<'_, ()>,
    limit: Millis,
) -> Result<Completion, EngineError> {
    let mut call = call;
    tokio::select! {
        biased;
        answered = &mut call => return answered,
        () = timer => {}
    }
    if arrived.load(Ordering::Acquire) {
        call.await
    } else {
        Err(EngineError::FirstTokenTimeout { waited: limit })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ServerError;
    use crate::ids::{Ids, SeqIds};
    use crate::units::UnixMillis;

    #[test]
    fn an_unreadable_answer_gets_one_retry_whichever_answer_came_before_it() {
        // A first request, or one after a readable answer: one retry, forced when every tool can be.
        assert_eq!(
            Ask::Fresh.after_unreadable(true),
            Some(Ask::Retry(Retry::Forced))
        );
        assert_eq!(
            Ask::Fresh.after_unreadable(false),
            Some(Ask::Retry(Retry::Noted))
        );
        // The retry's own unreadable answer ends the run, however the retry was made.
        for retry in [Retry::Forced, Retry::Noted] {
            for all_constrainable in [true, false] {
                assert_eq!(
                    Ask::Retry(retry).after_unreadable(all_constrainable),
                    None,
                    "the retry's own unreadable answer ends the run"
                );
            }
        }
    }

    #[test]
    fn a_readable_answer_asks_afresh_after_a_fresh_request_and_after_either_retry() {
        for ask in [
            Ask::Fresh,
            Ask::Retry(Retry::Forced),
            Ask::Retry(Retry::Noted),
        ] {
            assert_eq!(
                ask.after_readable(),
                Ask::Fresh,
                "a readable answer clears the retry"
            );
        }
        // Unreadable, readable, unreadable: the second unreadable answer is the first of its own run of misses, so it
        // gets its own retry.
        let retry = Ask::Fresh.after_unreadable(true);
        let again = retry
            .map(Ask::after_readable)
            .and_then(|ask| ask.after_unreadable(true));
        assert_eq!(again, Some(Ask::Retry(Retry::Forced)));
    }

    fn fields() -> RequestFields {
        RequestFields::model(crate::engine::ModelName::new("m"))
    }

    /// Every request the loop can be at.
    const ASKS: [Ask; 5] = [
        Ask::Fresh,
        Ask::Retry(Retry::Forced),
        Ask::Retry(Retry::Noted),
        Ask::Reasked,
        Ask::Limit,
    ];

    #[test]
    fn an_empty_answer_is_asked_again_after_a_fresh_request_with_room_and_never_otherwise() {
        // The whole table: request kind x room -> what the run does with an empty answer to it.
        for room in [Room::Left, Room::Spent] {
            for ask in ASKS {
                let want = match (ask, room) {
                    (Ask::Fresh, Room::Left) => Reask::Asked,
                    (Ask::Reasked, Room::Left | Room::Spent) => Reask::Twice,
                    (Ask::Fresh, Room::Spent)
                    | (Ask::Retry(_) | Ask::Limit, Room::Left | Room::Spent) => Reask::Barred,
                };
                assert_eq!(ask.after_empty(room), want, "{ask:?} with {room:?}");
            }
        }
    }

    #[test]
    fn only_asking_again_goes_on_and_the_re_ask_is_the_one_state_that_follows_it() {
        assert_eq!(Ask::after_reask(Reask::Asked), Some(Ask::Reasked));
        assert_eq!(Ask::after_reask(Reask::Twice), None);
        assert_eq!(Ask::after_reask(Reask::Barred), None);
    }

    #[test]
    fn no_request_kind_loops_on_empty_answers_alone() {
        // From any request, follow empty answers only: the walk ends (a `None`) within two steps, whichever it starts at.
        for start in ASKS {
            let mut ask = start;
            let mut steps = 0;
            while let Some(next) = Ask::after_reask(ask.after_empty(Room::Left)) {
                ask = next;
                steps += 1;
                assert!(steps <= 1, "{start:?}: empty answers alone loop");
            }
        }
    }

    #[test]
    fn a_re_ask_unreadable_answer_ends_the_run_and_a_usable_one_asks_afresh() {
        assert_eq!(Ask::Reasked.after_unreadable(true), None);
        assert_eq!(Ask::Reasked.after_unreadable(false), None);
        assert_eq!(Ask::Reasked.after_readable(), Ask::Fresh);
        assert_eq!(
            Ask::Reasked.note(),
            None,
            "the re-ask's note is a `note` entry the run wrote, not a user entry"
        );
        assert_eq!(
            Ask::Reasked.fields(fields()),
            fields(),
            "no call is required"
        );
    }

    #[test]
    fn the_room_is_what_the_turns_and_the_token_leave() {
        assert_eq!(Room::after(0, 1, false), Room::Left);
        assert_eq!(Room::after(1, 2, false), Room::Left);
        assert_eq!(
            Room::after(1, 1, false),
            Room::Spent,
            "the limit's own turn"
        );
        assert_eq!(Room::after(2, 1, false), Room::Spent);
        assert_eq!(Room::after(0, 5, true), Room::Spent, "a fired token");
    }

    /// What `answer` leaves the loop to do when it answered a fresh request with room.
    fn then_of(answer: &Answer) -> Then {
        Then::of(
            answer,
            Asked {
                ask: Ask::Fresh,
                room: Room::Left,
            },
        )
    }

    #[test]
    fn an_answer_leaves_to_do_what_its_calls_its_finish_and_its_text_say() {
        let nothing = Answer {
            finish: Some("stop".to_owned()),
            ..Answer::default()
        };
        assert!(matches!(then_of(&nothing), Then::Empty(Reask::Asked)));
        let text = Answer {
            text: "Fine.".to_owned(),
            ..nothing
        };
        assert!(matches!(then_of(&text), Then::Stop(Stop::EndTurn)));
        for finish in [Some("length"), Some("content_filter"), None] {
            let cut = Answer {
                finish: finish.map(str::to_owned),
                ..Answer::default()
            };
            assert!(
                !matches!(then_of(&cut), Then::Empty(_)),
                "finish {finish:?}: only a `stop` with nothing is the empty case"
            );
        }
        assert!(
            matches!(
                then_of(&Answer {
                    finish: Some("length".to_owned()),
                    ..Answer::default()
                }),
                // PIN(2026-12-13): a length finish is a cut the run asks to go on from (design §6.3), no longer the
                // length stop at once (red before this re-pin: `Then::Stop(Stop::Length)` did not match).
                Then::Cut(None)
            ),
            "a length finish is a cut, empty as it is"
        );
    }

    #[test]
    fn only_the_noted_retry_ends_with_the_note() {
        assert_eq!(Ask::Retry(Retry::Noted).note(), Some(UNREADABLE_NOTE));
        assert_eq!(Ask::Retry(Retry::Forced).note(), None);
        assert_eq!(Ask::Fresh.note(), None);
    }

    #[test]
    fn slips_reach_the_limit_only_in_a_row() {
        let one = Slips::NONE.after(Open::Slipping);
        assert!(!one.reached(2), "one slip is under a limit of two");
        assert!(
            one.after(Open::Slipping).reached(2),
            "two slips in a row reach it"
        );
        assert!(
            !one.after(Open::Usable).after(Open::Slipping).reached(2),
            "a turn with a usable call between two slips starts the count again"
        );
        assert!(Slips::NONE.reached(0), "a limit of zero is reached at once");
    }

    /// A run that ended well, over an entry made for the test.
    fn ended_well() -> RunEnd {
        let ids = SeqIds::new();
        RunEnd {
            stop: Stop::EndTurn,
            turns: 1,
            last: Arc::new(Entry {
                id: ids.entry(),
                parent: None,
                at: UnixMillis::new(0),
                body: EntryBody::User(UserEntry {
                    text: String::new(),
                    origin: Origin::Typed,
                    image: None,
                }),
            }),
        }
    }

    fn unsettled() -> JournalError {
        JournalError::Unsettled {
            session: SeqIds::new().session(),
        }
    }

    fn engine_failure() -> RunError {
        RunError::Unreadable {
            error: ServerError {
                kind: None,
                code: None,
                message: "unreadable".to_owned(),
            },
        }
    }

    #[test]
    fn a_runs_end_answers_by_how_it_ended_and_how_its_sync_went() {
        assert!(
            matches!(closing(Ok(ended_well()), Ok(())), Ok(end) if end.turns == 1),
            "a run that ended well and synced is its end"
        );
        assert!(
            matches!(
                closing(Ok(ended_well()), Err(unsettled())),
                Err(RunError::Journal(JournalError::Unsettled { .. }))
            ),
            "a run that ended well over a journal that cannot vouch for it is the journal's error, not a good end"
        );
        assert!(
            matches!(
                closing(Err(engine_failure()), Ok(())),
                Err(RunError::Unreadable { .. })
            ),
            "a failed run whose sync went well is its own failure"
        );
        assert!(
            matches!(
                closing(Err(engine_failure()), Err(unsettled())),
                Err(RunError::Unreadable { .. })
            ),
            "a failure that left the journal unsettled is the failure the caller reads"
        );
        let store = JournalError::Store(crate::store::StoreError::NotFound {
            session: SeqIds::new().session(),
        });
        assert!(
            matches!(
                closing(Err(engine_failure()), Err(store)),
                Err(RunError::Journal(JournalError::Store(_)))
            ),
            "a failed run whose sync failed too is the sync's error"
        );
    }
}
