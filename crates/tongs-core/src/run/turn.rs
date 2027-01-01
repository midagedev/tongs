use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::attempts::{Attempt, Phase};
use super::calls::{Answering, Halt, Open, TurnCalls};
use super::compact::Summarized;
use super::counting::{Capacity, Size, count_within};
use super::deadline::Stamp;
use super::error::RunError;
use super::idle::{Pulse, idle_within};
use super::input::{RunEnd, Stop, TurnMode, UserInput};
use super::price;
use super::repeats::Repeats;
use super::requests::{ThisRequest, reported};
use super::retry::{Earlier, GaveUp, spent};
use super::session::{Seats, State};
use super::site::Made;
use super::thought::Thought;
use super::timer::Timer;
use crate::BoxFuture;
use crate::clock::Clock;
use crate::compaction::{self, Fitted, Line, Relief, Upkeep, last_prompt, prompt_of};
use crate::engine::image_words::refuses_images;
use crate::engine::{
    Answer, CallId, CancellationToken, Completion, CountRefusal, Counted, Delta, EngineError,
    EngineId, ServerError, Sink, TooLong, ToolName,
};
use crate::entry::{
    AssistantEntry, CutEntry, EmptyEntry, Ended, Entry, EntryBody, FactSource, HookEntry,
    NOTE_LEAD, NoteEntry, NoteKind, Origin, PartialEntry, PolicyEntry, Reask, RefusedEntry, Sent,
    UserEntry,
};
use crate::events::{
    Channel, Event, HookOutcome, Overflow, Overflowed, Refusal, Remedy, TurnEnd, Wait,
};
use crate::facts::EngineFacts;
use crate::hooks::{
    CompactTrigger, HookContext, HookEvent, HookFailureRecord, HookText, SessionStartInput,
    SessionStartSource, UserPromptInput, UserPromptVerdict, format_hook_entry_text, head_line,
};
use crate::ids::EntryId;
use crate::image::ImageRoom;
use crate::journal::{JournalError, Lost};
use crate::outcome::{Prior, Reused, Usage, Verdict};
use crate::projection::ProjectionError;
use crate::speed::{Arrival, Observed, Speed, Timing};
use crate::store::Durability;
use crate::todo::{self, Nudged};
use crate::tools::{FrozenRestoreError, FrozenVerdict, FrozenWatch, FrozenWatchError, ToolError};
use crate::units::{Millis, Tokens};
use crate::wire::{ChatRequest, ReasoningRule, RequestFields, ToolChoice};
use crate::workfolder::WorkPath;

pub(crate) struct Ctx<'a> {
    pub(crate) seats: &'a Seats,
    pub(crate) events: &'a Channel,
}

const LENGTH: &str = "length";

const EMPTY_AT_LENGTH: &str =
    "the answer ended at the length limit with nothing in it, near the context window";

// PIN(2026-12-14): 8192 tokens, a design value [d]. A round of a tool loop adds an answer and its tool results; the
// default read tool returns at most 30,000 bytes (`FileLimits::read_bytes`), 7,500 tokens at the 4 bytes a token of
// design §15.1, and 8192 is the next power of two. A tokenizer's real bytes a token were not measured here [u]; what
// measures it is the growth from one request's reported prompt to the count route's answer for the next, over the turns
// of real tool loops. A round that grows by more is not counted before it is sent, and the server's own refusal meets
// it (`context_overflow`).
pub const COUNT_MARGIN: Tokens = Tokens::new(8_192);

fn limit_note(turns: u32) -> String {
    format!(
        "{NOTE_LEAD}this run has reached its limit of {turns} turns. Do not call a tool. Say what is done, what is \
         not, and the next step."
    )
}

// PIN(2026-12-12): design value, design §7.6 (the `empty` row of the notes' table).
fn empty_note() -> String {
    format!(
        "{NOTE_LEAD}your last answer held neither text nor a tool call. Call a tool, or answer in text."
    )
}

// PIN(2026-12-17): 16 KiB of reasoning. The 34 answers that held nothing in our hosted batches are one of 200 bytes and
// 33 of 40,479 bytes or more [m: journals, hosted Qwen4-35B-A3B, 2026-12-17]: the first ended its turn, the others were
// cut in a thought. The line is a design value between them [d].
const LONG_THOUGHT: usize = 16 * 1024;

// PIN(2026-12-17): 2 re-asks in a row while each answer is a long thought [d]. With its thought sent back the model
// answered 18 of 19 times, and 6 of 6 with two thoughts sent back [m: replayed requests, hosted Qwen4-35B-A3B,
// 2026-12-17], so a third buys nothing measured. On a server whose chat template drops past reasoning the re-ask is no
// better than one without the thought, and the bound holds its waste to one request more than any empty answer's.
const THOUGHT_REASKS: u32 = 2;

// PIN(2026-12-17): 2 bytes a token where the server reports no count [d]. The 33 thoughts behind `LONG_THOUGHT` ran from
// 2.3 bytes a token up [m: journals, hosted Qwen4-35B-A3B, 2026-12-17]; a guess of too many tokens leaves a thought
// out, as before it was kept, and one of too few sends a request the server refuses.
const LEAST_BYTES_A_TOKEN: u64 = 2;

// PIN(2026-12-13): design value, design §6.3 (a cut answer).
fn length_note() -> String {
    format!(
        "{NOTE_LEAD}your answer was cut at the server's length limit; continue from where it stopped, and prefer \
         smaller steps."
    )
}

// PIN(2026-12-27): design value, design §6.3 (a cut thought the window has no room for). Two of 87 runs ended on such a
// thought, of 97,203 and 192,862 tokens in a window of 262,144 [m: journals, local Qwen4-35B-A3B, 2026-12-27].
fn overlong_note() -> String {
    format!(
        "{NOTE_LEAD}your last answer was one thought so long that it was cut at the end of the context window, before \
         any text or tool call. It is not kept. Think briefly, take one small step, and call a tool or answer in text."
    )
}

// PIN(2026-12-09): design value, design §6.3 ("else with one context note").
const UNREADABLE_NOTE: &str = "Your last answer held a tool call the server could not read. Call the tool again, \
     with its arguments as one JSON object that matches its schema.";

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Fresh,
    Retry(Retry),
    Reasked(u32),
    Limit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retry {
    Forced,
    Noted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Room {
    Left,
    Spent,
}

impl Room {
    const fn after(turns: u32, limit: u32, cancelled: bool) -> Self {
        if turns < limit && !cancelled {
            Self::Left
        } else {
            Self::Spent
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Nothing,
    Thought,
}

impl Held {
    fn of(
        completion: &Completion,
        sent: usize,
        rule: ReasoningRule,
        window: Option<Tokens>,
    ) -> Self {
        let long = completion.answer.reasoning.trim().len() >= LONG_THOUGHT;
        if long && rule == ReasoningRule::Send && fits(completion, sent, window) {
            Self::Thought
        } else {
            Self::Nothing
        }
    }
}

fn fits(completion: &Completion, sent: usize, window: Option<Tokens>) -> bool {
    let Some(window) = window else {
        return true;
    };
    let usage = &completion.usage;
    let prompt = reported(usage.reused).unwrap_or_else(|| most_tokens(sent));
    let thought = usage
        .completion
        .unwrap_or_else(|| most_tokens(completion.answer.reasoning.len()));
    prompt
        .checked_add(thought)
        .and_then(|whole| whole.checked_add(COUNT_MARGIN))
        .is_some_and(|edge| edge < window)
}

fn cut_thought(answer: &Answer) -> bool {
    answer.finish.as_deref() == Some(LENGTH)
        && answer.text.trim().is_empty()
        && !answer.reasoning.trim().is_empty()
        && answer.calls.is_empty()
}

fn cut_off_the_path(entry: &Entry) -> bool {
    matches!(&entry.body, EntryBody::Empty(empty) if cut_thought(&empty.answer))
}

fn most_tokens(bytes: usize) -> Tokens {
    Tokens::new(
        u64::try_from(bytes)
            .unwrap_or(u64::MAX)
            .div_ceil(LEAST_BYTES_A_TOKEN),
    )
}

fn bytes_of(request: &ChatRequest) -> usize {
    request
        .messages()
        .iter()
        .fold(request.header().as_bytes().len(), |sum, message| {
            sum.saturating_add(message.as_bytes().len())
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Asked {
    ask: Ask,
    room: Room,
    held: Held,
    overfills: bool,
}

impl Ask {
    fn fields(self, fields: RequestFields) -> RequestFields {
        match self {
            Self::Fresh | Self::Retry(Retry::Noted) | Self::Reasked(_) | Self::Limit => fields,
            Self::Retry(Retry::Forced) => {
                let mut fields = fields;
                fields.tool_choice = Some(ToolChoice::Required);
                fields
            }
        }
    }

    const fn note(self) -> Option<&'static str> {
        match self {
            Self::Retry(Retry::Noted) => Some(UNREADABLE_NOTE),
            Self::Fresh | Self::Retry(Retry::Forced) | Self::Reasked(_) | Self::Limit => None,
        }
    }

    const fn after_readable(self) -> Self {
        match self {
            Self::Fresh
            | Self::Retry(Retry::Forced | Retry::Noted)
            | Self::Reasked(_)
            | Self::Limit => Self::Fresh,
        }
    }

    const fn after_unreadable(self, all_constrainable: bool) -> Option<Self> {
        match self {
            Self::Fresh if all_constrainable => Some(Self::Retry(Retry::Forced)),
            Self::Fresh => Some(Self::Retry(Retry::Noted)),
            Self::Retry(Retry::Forced | Retry::Noted) | Self::Reasked(_) | Self::Limit => None,
        }
    }

    const fn after_empty(self, room: Room, held: Held) -> Reask {
        match self {
            Self::Fresh => match room {
                Room::Left => Reask::Asked,
                Room::Spent => Reask::Barred,
            },
            Self::Reasked(asked) => match (room, held) {
                (Room::Left, Held::Thought) if asked < THOUGHT_REASKS => Reask::Asked,
                (Room::Left | Room::Spent, Held::Thought | Held::Nothing) => Reask::Twice,
            },
            Self::Retry(Retry::Forced | Retry::Noted) | Self::Limit => Reask::Barred,
        }
    }

    const fn after_reask(self, reask: Reask) -> Option<Self> {
        match reask {
            Reask::Asked => Some(Self::Reasked(match self {
                Self::Reasked(asked) => asked.saturating_add(1),
                Self::Fresh | Self::Retry(Retry::Forced | Retry::Noted) | Self::Limit => 1,
            })),
            Reask::Twice | Reask::Barred => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rounds {
    Off,
    Armed(Line),
    Short(Line),
    Compacted(Line),
    Failed { line: Line, again: Option<Tokens> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Due {
    Nothing(Rounds),
    Compact(Line),
    Short(Line, Tokens),
}

impl Rounds {
    const fn of(upkeep: Upkeep) -> Self {
        match upkeep {
            Upkeep::Off => Self::Off,
            Upkeep::Armed(line) => Self::Armed(line),
        }
    }

    const fn line(self) -> Option<Line> {
        match self {
            Self::Off => None,
            Self::Armed(line)
            | Self::Short(line)
            | Self::Compacted(line)
            | Self::Failed { line, .. } => Some(line),
        }
    }

    const fn countable(self) -> Option<Line> {
        match self {
            Self::Off | Self::Compacted(_) => None,
            Self::Armed(line) | Self::Short(line) | Self::Failed { line, .. } => Some(line),
        }
    }

    fn rests_at(self, prompt: Tokens) -> bool {
        match self {
            Self::Short(_) => true,
            Self::Failed { again, .. } => again.is_none_or(|again| prompt < again),
            Self::Off | Self::Armed(_) | Self::Compacted(_) => false,
        }
    }

    // WHY: the round a summary failed in has results no prompt has counted yet, so the size to grow from is the next one measured.
    fn measured(self, prompt: Tokens) -> Self {
        match self {
            Self::Failed { line, again: None } => Self::Failed {
                line,
                again: Some(line.again_after(prompt)),
            },
            Self::Off
            | Self::Armed(_)
            | Self::Short(_)
            | Self::Compacted(_)
            | Self::Failed { .. } => self,
        }
    }

    fn after(self, prompt: Option<Tokens>) -> Due {
        match (self, prompt) {
            (Self::Off, _) => Due::Nothing(Self::Off),
            (Self::Armed(line), Some(prompt)) if line.due(prompt) => Due::Compact(line),
            (Self::Compacted(line), Some(prompt)) if line.due(prompt) => Due::Short(line, prompt),
            (Self::Short(line), Some(prompt)) if line.due(prompt) => {
                Due::Nothing(Self::Short(line))
            }
            (Self::Failed { line, .. }, Some(prompt)) if line.due(prompt) => {
                let measured = self.measured(prompt);
                if measured.rests_at(prompt) {
                    Due::Nothing(measured)
                } else {
                    Due::Compact(line)
                }
            }
            (
                Self::Armed(line)
                | Self::Short(line)
                | Self::Compacted(line)
                | Self::Failed { line, .. },
                _,
            ) => Due::Nothing(Self::Armed(line)),
        }
    }
}

fn short_refusal(line: Line, prompt: Tokens) -> Refusal {
    Refusal::of(&format!(
        "compaction_short: the run compacted its tool loop, and the request after it still read {prompt}, at or \
         over {}% of the {}-token window — the run goes on and compacts no more at the line; a request the server \
         counts at or over the window is compacted once more, and ends the turn unsent when nothing is left to \
         compact",
        line.share(),
        line.window().get()
    ))
}

fn no_room_refusal(line: Line, prompt: Tokens) -> Refusal {
    Refusal::of(&format!(
        "summary_no_room: the {}-token window leaves a summary no room after the {prompt} of the request — the run \
         goes on without compacting; a larger context, or a lower `compact_at`, leaves it room",
        line.window().get()
    ))
}

struct Turn<'a> {
    turns: u32,
    max_turns: u32,
    ask: Ask,
    size: Size,
    request: &'a ChatRequest,
}

enum Heard {
    Decided(Decided),
    Ask(Ask),
    Stop(Stop),
    Returned(Result<RunEnd, RunError>),
}

enum Replied {
    Again,
    Settled(Heard),
}

enum Over {
    Retry { rounds: Rounds, tip: Arc<Entry> },
    Spent,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Round,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Overflows {
    Clear,
    Once,
}

impl Overflows {
    fn spend(&mut self) -> bool {
        let spent = *self == Self::Once;
        *self = Self::Once;
        spent
    }
}

fn near_line(prompt: Option<Tokens>, line: Line) -> bool {
    prompt
        .and_then(|tokens| tokens.checked_add(COUNT_MARGIN))
        .is_some_and(|edge| line.due(edge))
}

fn near_window(prompt: Option<Tokens>, line: Line) -> bool {
    prompt
        .and_then(|tokens| tokens.checked_add(COUNT_MARGIN))
        .is_some_and(|edge| edge >= line.window())
}

fn cut_in(path: &[Arc<Entry>], scope: Scope) -> Result<compaction::Cut, compaction::NoCut> {
    match scope {
        Scope::Round => compaction::round_cut(path),
        Scope::Any => {
            compaction::round_cut(path).or_else(|_| compaction::unread_round_or_turn_cut(path))
        }
    }
}

fn empty_at_length(entry: &Entry) -> bool {
    let EntryBody::Assistant(assistant) = &entry.body else {
        return false;
    };
    let answer = &assistant.answer;
    answer.finish.as_deref() == Some(LENGTH)
        && answer.text.trim().is_empty()
        && answer.reasoning.trim().is_empty()
        && answer.calls.is_empty()
}

fn empty_at_length_error() -> ServerError {
    ServerError {
        kind: Some(LENGTH.to_owned()),
        code: None,
        message: EMPTY_AT_LENGTH.to_owned(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slips(u32);

impl Slips {
    const NONE: Self = Self(0);

    const fn after(self, open: Open) -> Self {
        match open {
            Open::Usable => Self::NONE,
            Open::Slipping => Self(self.0.saturating_add(1)),
        }
    }

    const fn reached(self, limit: u32) -> bool {
        self.0 >= limit
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cuts(u32);

impl Cuts {
    const NONE: Self = Self(0);

    const fn after(self, then: &Then) -> Self {
        match then {
            Then::Cut(_) => Self(self.0.saturating_add(1)),
            Then::Stop(_) | Then::Calls(_) | Then::Empty(_) | Then::Thought => Self::NONE,
        }
    }

    const fn spent(self, limit: u32) -> bool {
        self.0 > limit
    }
}

fn closing(
    ended: Result<RunEnd, RunError>,
    synced: Result<(), JournalError>,
) -> Result<RunEnd, RunError> {
    match (ended, synced) {
        (Ok(end), Ok(())) => Ok(end),
        (Err(error), Ok(()) | Err(JournalError::Unsettled { .. }))
        | (Err(error @ RunError::Journal(JournalError::NotWritten { .. })), Err(_)) => Err(error),
        (Ok(_) | Err(_), Err(error)) => Err(error.into()),
    }
}

// PIN(2026-12-11): 400, the status of a refusal of the request itself, as bloomery words a refusal of images and as a
// server that does not know the words may; a 500 whose words are not a known server's refusal is that server's failure,
// not a guess about images, and fails the run as `Engine`, as any failure does (the known 400 and 500 are
// `engine::image_words::REFUSAL_STATUSES`).
const HINTED: u16 = 400;

pub(super) enum Sending {
    Answered(Box<(Completion, Observed)>),
    Failed(EngineError),
    GaveUp { error: EngineError, why: GaveUp },
    Unreadable { error: ServerError, answer: Answer },
    ContextFull(TooLong),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Asking {
    Turn,
    Summary,
}

enum Then {
    Stop(Stop),
    Calls(TurnCalls),
    Cut(Option<TurnCalls>),
    Empty(Reask),
    Thought,
}

impl Then {
    fn of(answer: &Answer, asked: Asked) -> Self {
        match TurnCalls::of(answer.calls.clone()) {
            None if asked.overfills && cut_thought(answer) => {
                Self::Empty(asked.ask.after_empty(asked.room, Held::Nothing))
            }
            calls if answer.finish.as_deref() == Some(LENGTH) => Self::Cut(calls),
            Some(calls) => Self::Calls(calls),
            None if answer.held_nothing() => {
                match (asked.ask.after_empty(asked.room, asked.held), asked.held) {
                    (Reask::Asked, Held::Thought) => Self::Thought,
                    (reask, Held::Thought | Held::Nothing) => Self::Empty(reask),
                }
            }
            None => Self::Stop(Stop::EndTurn),
        }
    }
}

enum Next {
    Calls(TurnCalls),
    Ask(Ask),
    Stop(Stop),
}

enum Upkept {
    Goes(Rounds, Option<Arc<Entry>>),
    Cancelled,
}

struct Decided {
    entry: Arc<Entry>,
    then: Then,
}

pub(super) struct Run<'s, 'c> {
    pub(super) state: &'s mut State,
    pub(super) ctx: &'c Ctx<'c>,
    pub(super) earlier: Earlier,
    pub(super) made: Made,
    pub(super) nudged: Nudged,
    pub(super) thought: Thought,
    pub(super) stop_hook_returns: u32,
    pub(super) frozen: Option<FrozenWatch>,
    pub(super) time_stamp: Stamp,
}

pub(super) enum BaselineStart {
    Ready,
    Cancelled,
}

pub(super) enum VerifyError {
    Baseline(FrozenWatchError),
    Restore(FrozenRestoreError),
}

impl From<VerifyError> for RunError {
    fn from(error: VerifyError) -> Self {
        match error {
            VerifyError::Baseline(err) => Self::FrozenBaseline(err),
            VerifyError::Restore(err) => Self::FrozenRestore(err),
        }
    }
}

impl<'s, 'c> Run<'s, 'c> {
    pub(super) fn new(state: &'s mut State, ctx: &'c Ctx<'c>) -> Self {
        Self {
            state,
            ctx,
            earlier: Earlier::NoAnswer,
            made: Made::default(),
            nudged: Nudged::NotNudged,
            thought: Thought::Capped,
            stop_hook_returns: 0,
            frozen: None,
            time_stamp: Stamp::Settled,
        }
    }

    pub(super) async fn capture_frozen_baseline(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<BaselineStart, RunError> {
        let Some(seat) = self.ctx.seats.tools.as_ref() else {
            return Ok(BaselineStart::Ready);
        };
        let protected = Arc::clone(seat.set.protected_places());
        if !protected.has_frozen() {
            return Ok(BaselineStart::Ready);
        }
        let work = self.state.tools.work().clone();
        if work.writable_roots().is_empty() {
            return Ok(BaselineStart::Ready);
        }
        let mode = seat.set.frozen_mode_setting();
        let bounds = seat.set.frozen_bounds_setting();
        let captured = crate::tools::blocking(cancel, move |stop| {
            Ok(FrozenWatch::capture(
                &work,
                protected,
                mode,
                bounds,
                Some(stop),
            ))
        })
        .await;
        match captured {
            Ok(Ok(watch)) => {
                self.frozen = watch;
                Ok(BaselineStart::Ready)
            }
            Ok(Err(FrozenWatchError::Cancelled)) | Err(ToolError::Cancelled { .. }) => {
                Ok(BaselineStart::Cancelled)
            }
            Ok(Err(error)) => Err(RunError::FrozenBaseline(error)),
            Err(error) => Err(RunError::FrozenBaseline(FrozenWatchError::Read {
                path: "<frozen>".to_owned(),
                detail: error.to_string(),
            })),
        }
    }

    pub(super) async fn verify_frozen(
        &mut self,
        approved_targets: Option<Vec<WorkPath>>,
    ) -> Result<FrozenVerdict, VerifyError> {
        let Some(mut watch) = self.frozen.take() else {
            return Ok(FrozenVerdict::Clean);
        };
        let token = CancellationToken::new();
        let ran = crate::tools::blocking(&token, move |_stop| {
            let refreshed = match approved_targets.as_deref() {
                Some(targets) => watch
                    .refresh_approved(targets)
                    .map_err(VerifyError::Baseline),
                None => Ok(()),
            };
            let checked =
                refreshed.and_then(|()| watch.check_and_restore().map_err(VerifyError::Restore));
            Ok((watch, checked))
        })
        .await;
        match ran {
            Ok((watch, result)) => {
                self.frozen = Some(watch);
                result
            }
            Err(error) => Err(VerifyError::Restore(FrozenRestoreError {
                path: "<frozen>".to_owned(),
                detail: error.to_string(),
            })),
        }
    }

    fn name_let_go(&mut self) {
        let room = ImageRoom::of(self.state.projection.path());
        let count = room.dropped_since(&self.state.shown);
        if count > 0 {
            self.ctx.events.send(Event::ImagesLetGo {
                count,
                carried: room.carried().len(),
            });
        }
        self.state.shown = room;
    }

    fn turn_request(&self, ask: Ask, mode: TurnMode) -> Result<ChatRequest, JournalError> {
        let fields = self.thought.fields(ask.fields(self.state.fields.clone()));
        let request = self
            .state
            .projection
            .request(fields)
            .map_err(JournalError::from)?;
        Ok(match mode {
            TurnMode::Normal => request,
            TurnMode::AnswerOnly => request.without_calls(),
        })
    }

    pub(super) fn hook_context(&self) -> HookContext {
        HookContext {
            session_id: self.state.journal.session(),
            work_folder: self.state.hook_work_folder(),
        }
    }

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
            self.state.start_hook = Some(source);
            return Ok(last);
        }
        for addition in report.verdict.additions {
            last = self
                .append_hook_addition(HookEvent::SessionStart, None, addition)
                .await?;
        }
        Ok(last)
    }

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

    async fn enter_with_hooks(
        &mut self,
        input: Option<UserInput>,
        cancel: &CancellationToken,
    ) -> Result<Result<Arc<Entry>, RunEnd>, RunError> {
        let last = self.tip_entry()?;
        self.sendable_to_engine()?;
        let typed = input.as_ref().is_some_and(UserInput::is_typed);
        let unheard = typed.then_some(Lost::Message);
        match self.capture_frozen_baseline(cancel).await? {
            BaselineStart::Ready => {}
            BaselineStart::Cancelled => {
                return Ok(Err(RunEnd {
                    stop: Stop::Cancelled,
                    turns: 0,
                    last,
                    lost: unheard,
                }));
            }
        }
        let prompt_additions = match &input {
            Some(user_input)
                if user_input.mode() == TurnMode::Normal
                    && !user_input.parts().is_empty()
                    && self.ctx.seats.hooks.has_hooks(HookEvent::UserPrompt) =>
            {
                let additions = self.run_user_prompt_hooks(user_input, cancel).await?;
                if cancel.is_cancelled() {
                    return Ok(Err(RunEnd {
                        stop: Stop::Cancelled,
                        turns: 0,
                        last,
                        lost: unheard,
                    }));
                }
                additions
            }
            Some(_) | None => Vec::new(),
        };
        let begins = input.is_some();
        let entered = self.entering(input, prompt_additions, last, cancel).await;
        match entered.map_err(|error| {
            if typed {
                error.losing_the_message()
            } else {
                error
            }
        })? {
            Ok(last) if begins => Ok(Ok(self.todo_note(last).await?)),
            entered => Ok(entered),
        }
    }

    async fn entering(
        &mut self,
        input: Option<UserInput>,
        prompt_additions: Vec<HookText>,
        mut last: Arc<Entry>,
        cancel: &CancellationToken,
    ) -> Result<Result<Arc<Entry>, RunEnd>, RunError> {
        self.policy_start().await?;
        if let Some(input) = input {
            last = self.carry_cut(last).await?;
            if let Some(source) = self.state.start_hook.take()
                && self.ctx.seats.hooks.has_hooks(HookEvent::SessionStart)
            {
                last = self.run_session_start_hooks(source, last, cancel).await?;
                if cancel.is_cancelled() {
                    return Ok(Err(RunEnd {
                        stop: Stop::Cancelled,
                        turns: 0,
                        last,
                        lost: input.is_typed().then_some(Lost::Message),
                    }));
                }
            }
            last = self.enter(input, prompt_additions, last).await?;
        }
        Ok(Ok(last))
    }

    async fn opened(
        &mut self,
        ask: Ask,
        max_turns: u32,
        mut last: Arc<Entry>,
    ) -> Result<Arc<Entry>, RunError> {
        if ask == Ask::Fresh {
            last = self.receive(last).await?.0;
            let ended = self.jobs_note(true);
            last = self.tell_time(last, ended).await?;
        }
        if ask == Ask::Limit {
            let note = NoteEntry::of(NoteKind::Limit, limit_note(max_turns));
            last = self.append_note(note).await?;
        }
        Ok(last)
    }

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
            let last_turn = ask == Ask::Limit;
            if turns >= max_turns && !last_turn {
                break Stop::TurnLimit;
            }
            last = self.opened(ask, max_turns, last).await?;
            turns = turns.saturating_add(1);
            self.made.begin(turns);
            ctx.events.send(Event::TurnStarted { turn: turns });
            if let Some(lifted) = self.thought.lifted(turns) {
                ctx.events.send(lifted);
            }
            let heard = self
                .settled(
                    (turns, max_turns),
                    (ask, mode),
                    &mut rounds,
                    &mut last,
                    cancel,
                )
                .await?;
            let decided = match heard {
                Heard::Decided(decided) => decided,
                Heard::Ask(next) => {
                    ask = next;
                    continue;
                }
                Heard::Stop(stop) => break stop,
                Heard::Returned(ended) => return ended,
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
                last = self.limited(calls, max_turns).await?;
                break Stop::TurnLimit;
            }
            let prompt = prompt_of(&decided.entry);
            let answered = self
                .calls(&decided.entry, calls, cancel, &mut repeats)
                .await?;
            last = answered.last;
            let open = match answered.came {
                Answering::Halted(Halt::Cancelled) => break Stop::Cancelled,
                Answering::Halted(Halt::RepeatLimit) => break Stop::RepeatLimit,
                Answering::Halted(Halt::Fail(error)) => return Err(error),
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
            match self
                .upkeep(rounds.after(prompt), prompt, cancel, Scope::Round)
                .await?
            {
                Upkept::Goes(next, tip) => {
                    rounds = next;
                    last = tip.unwrap_or(last);
                }
                Upkept::Cancelled => break Stop::Cancelled,
            }
            if turns >= max_turns {
                ask = Ask::Limit;
            }
        };
        Ok(RunEnd {
            stop,
            turns,
            last,
            lost: None,
        })
    }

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
            Then::Stop(Stop::EndTurn) => {
                let left = turns < max_turns;
                match self.ended(last, last_turn, left, cancel).await? {
                    Some(stop) => Next::Stop(stop),
                    None => Next::Ask(ask.after_readable()),
                }
            }
            Then::Stop(_) | Then::Empty(_) if last_turn => Next::Stop(Stop::TurnLimit),
            Then::Stop(stop) => Next::Stop(stop),
            Then::Empty(reask) => self.reask(ask, reask, last).await?,
            Then::Thought => self.reask(ask, Reask::Asked, last).await?,
            Then::Calls(calls) => Next::Calls(calls),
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

    async fn before_send(
        &mut self,
        ask: Ask,
        mode: TurnMode,
        rounds: &mut Rounds,
        last: &mut Arc<Entry>,
        cancel: &CancellationToken,
    ) -> Result<Option<Size>, RunError> {
        let estimated = last_prompt(self.state.projection.path());
        let size = Size::of(None, estimated);
        let asks = self.state.countings.asks(self.state.engine.id());
        let Some(line) = rounds
            .countable()
            .filter(|line| asks && near_line(estimated, *line))
        else {
            return Ok(Some(size));
        };
        let request = self.turn_request(ask, mode)?;
        let engine = Arc::clone(&self.state.engine);
        let timer = self.ctx.seats.timer.as_ref();
        let counted = count_within(engine.as_ref(), &request, cancel, timer).await;
        self.state.countings.after(engine.id(), &counted);
        let tokens = match counted {
            Counted::Refused(CountRefusal::Cancelled) => return Ok(None),
            Counted::Tokens(tokens) => {
                self.ctx.events.send(Event::ContextCounted { counted });
                Some(tokens)
            }
            Counted::Refused(_) => {
                self.ctx.events.send(Event::ContextCounted { counted });
                None
            }
        };
        let size = Size::of(tokens, estimated);
        if let Size::Counted(counted) = size
            && counted >= line.window()
        {
            let facts = (Size::Counted(counted), Capacity::Planned(line.window()));
            return Ok(
                match self
                    .overflow(Overflowed::Counted, facts, *rounds, false, cancel)
                    .await?
                {
                    Over::Retry { rounds: next, tip } => {
                        *rounds = next;
                        *last = tip;
                        Some(Size::Unknown)
                    }
                    Over::Spent => {
                        return Err(RunError::ContextNotSent {
                            counted,
                            window: line.window(),
                            relief: Relief::of(self.state.projection.path()),
                        });
                    }
                    Over::Cancelled => None,
                },
            );
        }
        let Some(tokens) = size.tokens() else {
            return Ok(Some(size));
        };
        if let Size::Counted(counted) = size {
            *rounds = rounds.measured(counted);
        }
        if rounds.rests_at(tokens) || !line.due(tokens) {
            return Ok(Some(size));
        }
        match self
            .upkeep(Due::Compact(line), estimated, cancel, Scope::Any)
            .await?
        {
            Upkept::Goes(next, tip) => {
                *rounds = next;
                *last = tip.unwrap_or_else(|| Arc::clone(last));
                Ok(Some(Size::Unknown))
            }
            Upkept::Cancelled => Ok(None),
        }
    }

    // WHY: an overflow that compacts is asked again inside the turn it overflowed, so it is not a turn of its own.
    async fn settled(
        &mut self,
        (turns, max_turns): (u32, u32),
        (ask, mode): (Ask, TurnMode),
        rounds: &mut Rounds,
        last: &mut Arc<Entry>,
        cancel: &CancellationToken,
    ) -> Result<Heard, RunError> {
        let mut overflows = Overflows::Clear;
        loop {
            let Some(size) = self.before_send(ask, mode, rounds, last, cancel).await? else {
                return Ok(Heard::Stop(Stop::Cancelled));
            };
            let request = self.turn_request(ask, mode)?;
            self.name_let_go();
            let turn = Turn {
                turns,
                max_turns,
                ask,
                size,
                request: &request,
            };
            match self
                .heard(&turn, rounds, last, &mut overflows, cancel)
                .await?
            {
                Replied::Again => {}
                Replied::Settled(heard) => return Ok(heard),
            }
        }
    }

    async fn heard(
        &mut self,
        turn: &Turn<'_>,
        rounds: &mut Rounds,
        last: &mut Arc<Entry>,
        overflows: &mut Overflows,
        cancel: &CancellationToken,
    ) -> Result<Replied, RunError> {
        let Turn {
            turns,
            max_turns,
            ask,
            size,
            request,
        } = *turn;
        let sent = self.sent(request);
        let sending = self.complete(request, cancel, Asking::Turn).await;
        self.earlier = self.earlier.after(&sending);
        Ok(match sending {
            Sending::Answered(heard) => {
                let rule = self.state.projection.profile().reasoning;
                let (bytes, window) = (bytes_of(request), self.state.window());
                let asked = Asked {
                    ask,
                    room: Room::after(turns, max_turns, cancel.is_cancelled()),
                    held: Held::of(&heard.0, bytes, rule, window),
                    overfills: self.ctx.seats.limits.cuts > 0
                        && rule == ReasoningRule::Send
                        && !fits(&heard.0, bytes, window),
                };
                let decided = self.answered(turns, request, sent, *heard, asked).await?;
                if empty_at_length(&decided.entry) {
                    return self.emptied(decided, rounds, last, overflows, cancel).await;
                }
                Replied::Settled(Heard::Decided(decided))
            }
            Sending::GaveUp { error, why } => {
                Replied::Settled(Heard::Returned(self.spent(turns, sent, error, why).await))
            }
            Sending::Failed(error) => Replied::Settled(Heard::Returned(
                self.send_failed(turns, sent, error, Arc::clone(last)).await,
            )),
            Sending::Unreadable { error, answer } => {
                // WHY: the lift was spent on this request; the retry of an unreadable answer is capped again.
                self.thought = Thought::Capped;
                let unread = self.unreadable(turns, sent, answer, error, ask, last);
                Replied::Settled(match unread.await? {
                    Some(next) => Heard::Ask(next),
                    None => Heard::Stop(Stop::TurnLimit),
                })
            }
            Sending::ContextFull(too_long) => {
                let again = overflows.spend();
                let facts = (
                    size.reported(too_long.request),
                    Capacity::of(too_long.window, rounds.line().map(Line::window)),
                );
                match self
                    .overflow(Overflowed::Refused, facts, *rounds, again, cancel)
                    .await?
                {
                    Over::Retry { rounds: next, tip } => {
                        *rounds = next;
                        *last = tip;
                        Replied::Again
                    }
                    Over::Spent => {
                        Replied::Settled(Heard::Returned(Err(self.context_full(too_long.error))))
                    }
                    Over::Cancelled => Replied::Settled(Heard::Stop(Stop::Cancelled)),
                }
            }
            Sending::Cancelled => Replied::Settled(Heard::Stop(Stop::Cancelled)),
        })
    }

    async fn emptied(
        &mut self,
        decided: Decided,
        rounds: &mut Rounds,
        last: &mut Arc<Entry>,
        overflows: &mut Overflows,
        cancel: &CancellationToken,
    ) -> Result<Replied, RunError> {
        let prompt = prompt_of(&decided.entry);
        let Some(line) = rounds.line().filter(|line| near_window(prompt, *line)) else {
            return Ok(Replied::Settled(Heard::Decided(decided)));
        };
        let again = overflows.spend();
        let facts = (
            Size::Unknown.reported(prompt),
            Capacity::Planned(line.window()),
        );
        Ok(
            match self
                .overflow(Overflowed::EmptyAtLength, facts, *rounds, again, cancel)
                .await?
            {
                Over::Retry { rounds: next, .. } => {
                    *rounds = next;
                    *last = self
                        .append_note(NoteEntry::of(NoteKind::Length, length_note()))
                        .await?;
                    Replied::Again
                }
                Over::Spent => Replied::Settled(Heard::Returned(Err(
                    self.context_full(empty_at_length_error())
                ))),
                Over::Cancelled => Replied::Settled(Heard::Stop(Stop::Cancelled)),
            },
        )
    }

    async fn overflow(
        &mut self,
        cause: Overflowed,
        (request, window): (Size, Capacity),
        rounds: Rounds,
        again: bool,
        cancel: &CancellationToken,
    ) -> Result<Over, RunError> {
        let compacting = rounds
            .line()
            .filter(|_| !again && cut_in(self.state.projection.path(), Scope::Any).is_ok());
        let remedy = match (again, compacting) {
            (true, _) => Remedy::Spent,
            (false, Some(_)) => Remedy::Compacts,
            (false, None) => Remedy::Nothing,
        };
        self.ctx.events.send(Event::ContextOverflow {
            overflow: Overflow {
                cause,
                request,
                window,
                remedy,
            },
        });
        let Some(line) = compacting else {
            return Ok(Over::Spent);
        };
        let history = last_prompt(self.state.projection.path());
        Ok(
            match self
                .upkeep(Due::Compact(line), history, cancel, Scope::Any)
                .await?
            {
                Upkept::Goes(next @ Rounds::Compacted(_), Some(tip)) => {
                    Over::Retry { rounds: next, tip }
                }
                Upkept::Goes(
                    Rounds::Off
                    | Rounds::Armed(_)
                    | Rounds::Short(_)
                    | Rounds::Compacted(_)
                    | Rounds::Failed { .. },
                    _,
                ) => Over::Spent,
                Upkept::Cancelled => Over::Cancelled,
            },
        )
    }

    async fn upkeep(
        &mut self,
        due: Due,
        prompt: Option<Tokens>,
        cancel: &CancellationToken,
        scope: Scope,
    ) -> Result<Upkept, RunError> {
        let stopped = |run: &Self, refusal: Refusal, next: Rounds| {
            run.ctx.events.send(Event::CompactionStopped { refusal });
            Ok(Upkept::Goes(next, None))
        };
        let line = match due {
            Due::Nothing(rounds) => return Ok(Upkept::Goes(rounds, None)),
            Due::Short(line, prompt) => {
                return stopped(self, short_refusal(line, prompt), Rounds::Short(line));
            }
            Due::Compact(line) => line,
        };
        let Ok(cut) = cut_in(self.state.projection.path(), scope) else {
            return Ok(Upkept::Goes(Rounds::Armed(line), None));
        };
        let Some(Fitted { cut, limit }) = self.state.fitted(cut, line, prompt) else {
            let prompt = prompt.unwrap_or_else(|| line.window());
            return stopped(self, no_room_refusal(line, prompt), Rounds::Off);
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
                | RunError::SummaryCalled { .. }
                | RunError::SummaryEmpty
                | RunError::SummaryShort { .. }
                | RunError::SummaryCut),
            ) => stopped(
                self,
                Refusal::of_run(&error),
                Rounds::Failed { line, again: None },
            ),
            Err(error @ (RunError::QuotaSpent { .. } | RunError::SummaryTooLong { .. })) => {
                stopped(self, Refusal::of_run(&error), Rounds::Off)
            }
            Err(error) => Err(error),
        }
    }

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
                lost: None,
            });
        }
        Err(self.refusal_of(error))
    }

    async fn enter(
        &mut self,
        input: UserInput,
        prompt_additions: Vec<HookText>,
        mut last: Arc<Entry>,
    ) -> Result<Arc<Entry>, JournalError> {
        let (notes, parts) = input.into_entries();
        last = self.tell_time(last, None).await?;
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
        Ok(last)
    }

    pub(super) fn jobs_note(&self, ended: bool) -> Option<NoteEntry> {
        let seat = self.ctx.seats.tools.as_ref()?;
        let session = self.state.journal.session();
        let jobs = seat.set.jobs();
        let text = if ended {
            jobs.note(session)?
        } else {
            jobs.running(session)?
        };
        Some(NoteEntry::of(NoteKind::Job, text))
    }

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

    async fn append_retry_note(&mut self, note: &str) -> Result<Arc<Entry>, JournalError> {
        self.append_path(EntryBody::User(UserEntry {
            text: note.to_owned(),
            origin: Origin::Note,
            image: None,
        }))
        .await
    }

    pub(super) async fn end(
        &mut self,
        ended: Result<RunEnd, RunError>,
    ) -> Result<RunEnd, RunError> {
        let synced = self.state.journal.sync().await;
        closing(ended, synced)
    }

    async fn carry_cut(&mut self, last: Arc<Entry>) -> Result<Arc<Entry>, JournalError> {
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
            return self.append_path(EntryBody::Cut(cut)).await;
        }
        Ok(last)
    }

    pub(super) fn tip_entry(&self) -> Result<Arc<Entry>, JournalError> {
        self.state
            .projection
            .path()
            .last()
            .map(Arc::clone)
            .ok_or(JournalError::Path(ProjectionError::NoHeader))
    }

    fn tip(&self) -> EntryId {
        self.state.projection.path().last().map_or_else(
            || self.state.journal.tree().active_entry(),
            |entry| entry.id,
        )
    }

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

    pub(super) fn entry(&self, body: EntryBody) -> Entry {
        Entry {
            id: self.ctx.seats.ids.entry(),
            parent: Some(self.tip()),
            at: self.ctx.seats.clock.now(),
            body,
        }
    }

    pub(super) async fn append_path(
        &mut self,
        body: EntryBody,
    ) -> Result<Arc<Entry>, JournalError> {
        self.append_path_as(body, Durability::Written).await
    }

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

    pub(super) async fn append_side(
        &mut self,
        body: EntryBody,
    ) -> Result<Arc<Entry>, JournalError> {
        let entry = self.entry(body);
        self.state.journal.append(entry, Durability::Synced).await
    }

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

    fn refusal_of(&self, error: EngineError) -> RunError {
        if spent(&error) {
            return RunError::QuotaSpent {
                error: Box::new(error),
            };
        }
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

    fn context_full(&self, error: ServerError) -> RunError {
        let relief = Relief::of(self.state.projection.path());
        RunError::ContextFull { error, relief }
    }

    pub(super) fn sent(&self, request: &ChatRequest) -> Sent {
        Sent {
            digest: request.digest(),
            messages: u32::try_from(request.messages().len()).unwrap_or(u32::MAX),
            engine: self.state.engine.id().clone(),
            fields: request.fields().clone(),
        }
    }

    pub(super) async fn complete(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
        asking: Asking,
    ) -> Sending {
        let seats = self.ctx.seats;
        let summary_rule;
        let rule = match asking {
            Asking::Turn => &seats.limits.retries,
            Asking::Summary => {
                summary_rule = seats.limits.retries.summary();
                &summary_rule
            }
        };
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
                        self.state.timing.deadline(),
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
                        wait: waiting.event(),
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
        let stop = cancel.child_token();
        let keyed;
        let request = if engine.releases_cache() {
            keyed = request.clone().with_cache_key(self.state.cache_key);
            &keyed
        } else {
            request
        };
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
        let observed = sink.timing.end(seats.clock.now());
        Ok((completion, observed))
    }

    async fn reask(
        &mut self,
        ask: Ask,
        reask: Reask,
        last: &mut Arc<Entry>,
    ) -> Result<Next, JournalError> {
        let Some(next) = ask.after_reask(reask) else {
            return Ok(Next::Stop(if cut_off_the_path(last) {
                Stop::Length
            } else {
                Stop::EndTurn
            }));
        };
        let note = if cut_off_the_path(last) {
            NoteEntry::of(NoteKind::Length, overlong_note())
        } else {
            NoteEntry::of(NoteKind::Empty, empty_note())
        };
        *last = self.append_note(note).await?;
        Ok(Next::Ask(next))
    }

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
        let this = ThisRequest {
            projection: &state.projection,
            messages: sent.messages,
            tree: state.journal.tree(),
        };
        let verdict = state.requests.verdict(
            &this,
            state.engine.id(),
            &state.facts,
            usage.reused,
            cache_refused.as_deref(),
        );
        let shape = state.projection.sent_shape(request);
        let cache_break = shape.as_ref().and_then(|curr| {
            state.requests.diagnose(
                &this,
                curr,
                state.engine.id(),
                &state.facts,
                (&verdict, usage.reused),
            )
        });
        let seen = self.seen(&sent, reported(usage.reused), shape);
        let finish = answer.finish.clone();
        let then = Then::of(&answer, asked);
        self.thought = match &then {
            Then::Calls(_) => {
                self.thought
                    .after_calls(sent.fields.reasoning_budget, &answer, usage.completion)
            }
            Then::Stop(_) | Then::Cut(_) | Then::Empty(_) | Then::Thought => Thought::Capped,
        };
        let (entry, end, anchor, held) = match then {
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
                (
                    entry,
                    TurnEnd::Empty { reask, kept: false },
                    seen.parent,
                    None,
                )
            }
            Then::Stop(_) | Then::Calls(_) | Then::Cut(_) | Then::Thought => {
                let end = match &then {
                    Then::Thought => TurnEnd::Empty {
                        reask: Reask::Asked,
                        kept: true,
                    },
                    Then::Stop(_) | Then::Calls(_) | Then::Cut(_) | Then::Empty(_) => {
                        TurnEnd::Answered { finish }
                    }
                };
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
                let held = self
                    .state
                    .projection
                    .digest_at(request.messages().len().saturating_add(1));
                let anchor = entry.id;
                (entry, end, anchor, held)
            }
        };
        self.state.requests.record(
            &seen.engine,
            seen.prior,
            seen.parent,
            anchor,
            held,
            seen.shape,
        );
        self.ctx.events.send(Event::TurnEnded {
            turn,
            entry: entry.id,
            end,
            usage,
            reread: usage.reused.reread(),
            verdict,
            cache_break: cache_break.map(Box::new),
            speed: Some(speed),
            model,
        });
        Ok(Decided { entry, then })
    }

    fn seen(
        &self,
        sent: &Sent,
        prompt: Option<Tokens>,
        shape: Option<crate::outcome::SentShape>,
    ) -> Seen {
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
            shape,
        }
    }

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
            EngineError::Connect { .. }
            | EngineError::Http { .. }
            | EngineError::ContextFull(_) => return Ok(None),
        };
        let answer = error.partial().cloned().unwrap_or_default();
        let shape = self.state.projection.sent_shape_from_fields(&sent.fields);
        let seen = self.seen(&sent, None, shape);
        let entry = self.entry(EntryBody::Partial(PartialEntry {
            request: sent,
            answer,
            ended: ended.clone(),
        }));
        let entry = self.state.journal.append(entry, Durability::Synced).await?;
        self.state.requests.record(
            &seen.engine,
            seen.prior,
            seen.parent,
            seen.parent,
            None,
            seen.shape,
        );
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
            cache_break: None,
            speed: None,
            model: None,
        });
        Ok(Some(entry))
    }
}

struct Seen {
    prior: Prior,
    parent: EntryId,
    engine: EngineId,
    shape: Option<crate::outcome::SentShape>,
}

impl Run<'_, '_> {
    async fn refused(
        &mut self,
        turn: u32,
        sent: Sent,
        answer: Answer,
        error: &ServerError,
    ) -> Result<Arc<Entry>, RunError> {
        let shape = self.state.projection.sent_shape_from_fields(&sent.fields);
        let seen = self.seen(&sent, None, shape);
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
        self.state.requests.record(
            &seen.engine,
            seen.prior,
            seen.parent,
            seen.parent,
            None,
            seen.shape,
        );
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
            cache_break: None,
            speed: None,
            model: None,
        });
        Ok(entry)
    }
}

enum Waited {
    Elapsed,
    Cancelled,
}

async fn retry_wait(timer: &dyn Timer, after: Millis, cancel: &CancellationToken) -> Waited {
    let elapsed = cancel.run_until_cancelled(timer.sleep(after)).await;
    if elapsed.is_some() && !cancel.is_cancelled() {
        Waited::Elapsed
    } else {
        Waited::Cancelled
    }
}

struct Events<'a> {
    channel: &'a Channel,
    clock: &'a dyn Clock,
    timing: Timing,
    arrived: &'a AtomicBool,
    pulse: &'a Pulse,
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

// PIN(2026-12-09): design §6.3's 30 s.
const FIRST_TOKEN_BASE: Millis = Millis::new(30_000);

// PIN(2026-12-12): 4, a design value [u], not measured here. A probe reads a few hundred tokens, and an engine reads a
// long prompt slower per token (design §6.3 recorded 77.7 s for a cold 32k prompt on an M5), so the probed rate is the
// optimistic end of the engine's rates. The limit errs long, never short (a request cut off while the engine is still
// reading is lost work, and the next attempt meets the same limit; a limit too long only waits longer on a hung
// server, and the transport's 600 s ceiling ends that); 4 lets an engine read a long prompt 3 times slower than the
// probe saw and still answer inside the limit, with a third of that to spare. A rate that was configured or declared is
// the person's or the server's own word for the slowest, so it is not multiplied.
pub const PROBED_READ_MARGIN: u64 = 4;

const fn read_margin(source: &FactSource) -> u64 {
    match source {
        FactSource::Probed { .. } => PROBED_READ_MARGIN,
        FactSource::Declared { .. } | FactSource::Configured | FactSource::Default => 1,
    }
}

fn first_token_limit(request: &ChatRequest, facts: &EngineFacts) -> Option<Millis> {
    let fact = facts.prefill.as_ref()?;
    let rate = fact.value;
    let bytes = bytes_of(request);
    let read = rate.time(Tokens::new(u64::try_from(bytes).unwrap_or(u64::MAX)));
    Some(Millis::new(FIRST_TOKEN_BASE.get().saturating_add(
        read.get().saturating_mul(read_margin(&fact.source)),
    )))
}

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
    use crate::speed::Told;
    use crate::units::UnixMillis;

    #[test]
    fn an_unreadable_answer_gets_one_retry_whichever_answer_came_before_it() {
        assert_eq!(
            Ask::Fresh.after_unreadable(true),
            Some(Ask::Retry(Retry::Forced))
        );
        assert_eq!(
            Ask::Fresh.after_unreadable(false),
            Some(Ask::Retry(Retry::Noted))
        );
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
        let retry = Ask::Fresh.after_unreadable(true);
        let again = retry
            .map(Ask::after_readable)
            .and_then(|ask| ask.after_unreadable(true));
        assert_eq!(again, Some(Ask::Retry(Retry::Forced)));
    }

    fn fields() -> RequestFields {
        RequestFields::model(crate::engine::ModelName::new("m"))
    }

    const ASKS: [Ask; 6] = [
        Ask::Fresh,
        Ask::Retry(Retry::Forced),
        Ask::Retry(Retry::Noted),
        Ask::Reasked(1),
        Ask::Reasked(THOUGHT_REASKS),
        Ask::Limit,
    ];

    #[test]
    fn an_empty_answer_is_asked_again_after_a_fresh_request_with_room_and_never_otherwise() {
        for room in [Room::Left, Room::Spent] {
            for ask in ASKS {
                let want = match (ask, room) {
                    (Ask::Fresh, Room::Left) => Reask::Asked,
                    (Ask::Reasked(_), Room::Left | Room::Spent) => Reask::Twice,
                    (Ask::Fresh, Room::Spent)
                    | (Ask::Retry(_) | Ask::Limit, Room::Left | Room::Spent) => Reask::Barred,
                };
                assert_eq!(
                    ask.after_empty(room, Held::Nothing),
                    want,
                    "{ask:?} with {room:?}"
                );
            }
        }
    }

    fn thought_of(bytes: usize) -> Completion {
        Completion {
            answer: Answer {
                reasoning: "p".repeat(bytes),
                ..Answer::default()
            },
            usage: Usage {
                reused: Reused::Reported {
                    prompt: Tokens::new(5_000),
                    cached: Tokens::new(0),
                },
                completion: Some(Tokens::new(20_000)),
            },
            cache_refused: None,
            told: Told::default(),
            model: None,
        }
    }

    #[test]
    fn a_thought_is_kept_when_it_is_long_is_sent_back_and_fits_the_window() {
        let window = |tokens| Some(Tokens::new(tokens));
        let (long, short) = (thought_of(LONG_THOUGHT), thought_of(LONG_THOUGHT - 1));
        let uncounted = Completion {
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
            ..long.clone()
        };
        // WHY: 5,000 + 20,000 + 8,192 = 33,192 tokens as counted; 2,000 + 8,192 + 8,192 = 18,384 from the bytes.
        let held = [
            (&long, ReasoningRule::Send, None, Held::Thought),
            (&long, ReasoningRule::Send, window(33_193), Held::Thought),
            (&long, ReasoningRule::Send, window(33_192), Held::Nothing),
            (&uncounted, ReasoningRule::Send, None, Held::Thought),
            (
                &uncounted,
                ReasoningRule::Send,
                window(18_385),
                Held::Thought,
            ),
            (
                &uncounted,
                ReasoningRule::Send,
                window(18_384),
                Held::Nothing,
            ),
            (&long, ReasoningRule::Drop, None, Held::Nothing),
            (&short, ReasoningRule::Send, None, Held::Nothing),
        ];
        for (completion, rule, window, want) in held {
            assert_eq!(
                Held::of(completion, 4_000, rule, window),
                want,
                "{rule:?} with {window:?}"
            );
        }
    }

    #[test]
    fn a_long_thought_differs_only_after_a_re_ask_with_room_and_re_asks_left() {
        for room in [Room::Left, Room::Spent] {
            for ask in ASKS {
                let want = if (ask, room) == (Ask::Reasked(1), Room::Left) {
                    Reask::Asked
                } else {
                    ask.after_empty(room, Held::Nothing)
                };
                assert_eq!(
                    ask.after_empty(room, Held::Thought),
                    want,
                    "{ask:?} with {room:?}"
                );
            }
        }
    }

    #[test]
    fn only_asking_again_goes_on_and_the_re_ask_is_the_one_state_that_follows_it() {
        assert_eq!(Ask::Fresh.after_reask(Reask::Asked), Some(Ask::Reasked(1)));
        assert_eq!(
            Ask::Reasked(1).after_reask(Reask::Asked),
            Some(Ask::Reasked(2)),
            "re-asks in a row are counted"
        );
        assert_eq!(Ask::Fresh.after_reask(Reask::Twice), None);
        assert_eq!(Ask::Fresh.after_reask(Reask::Barred), None);
    }

    #[test]
    fn no_request_kind_loops_on_empty_answers_alone() {
        for (held, most) in [(Held::Nothing, 1), (Held::Thought, THOUGHT_REASKS)] {
            for start in ASKS {
                let mut ask = start;
                let mut steps = 0;
                while let Some(next) = ask.after_reask(ask.after_empty(Room::Left, held)) {
                    ask = next;
                    steps += 1;
                    assert!(
                        steps <= most,
                        "{start:?}: empty answers alone loop ({held:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn a_re_ask_unreadable_answer_ends_the_run_and_a_usable_one_asks_afresh() {
        assert_eq!(Ask::Reasked(1).after_unreadable(true), None);
        assert_eq!(Ask::Reasked(1).after_unreadable(false), None);
        assert_eq!(Ask::Reasked(1).after_readable(), Ask::Fresh);
        assert_eq!(
            Ask::Reasked(1).note(),
            None,
            "the re-ask's note is a `note` entry the run wrote, not a user entry"
        );
        assert_eq!(
            Ask::Reasked(1).fields(fields()),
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

    fn then_of(answer: &Answer) -> Then {
        Then::of(
            answer,
            Asked {
                ask: Ask::Fresh,
                room: Room::Left,
                held: Held::Nothing,
                overfills: false,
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
    fn a_failed_summary_is_due_again_a_step_past_the_first_size_measured_after_it() {
        let line = Line::new(Tokens::new(10_000), 60).unwrap();
        let failed = Rounds::Failed { line, again: None };
        let grown = Tokens::new(8_500);
        let counted = failed.measured(grown);
        assert!(
            counted.rests_at(grown),
            "a big result in the round it failed in is not growth"
        );
        assert_eq!(
            counted.after(Some(grown)),
            Due::Nothing(counted),
            "nor is the answer to that request"
        );
        assert_eq!(
            failed.after(Some(grown)),
            Due::Nothing(counted),
            "a server that counts nothing measures by its next answer"
        );
        assert_eq!(
            counted.after(Some(Tokens::new(9_500))),
            Due::Compact(line),
            "a quarter of the way from the line to the window later it is asked for"
        );
        assert_eq!(
            counted.after(Some(Tokens::new(3_000))),
            Due::Nothing(Rounds::Armed(line)),
            "under the line it starts afresh"
        );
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
            lost: None,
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
        let full = |lost| JournalError::NotWritten {
            lost,
            error: Box::new(crate::store::StoreError::NoRuntime),
        };
        assert!(
            matches!(
                closing(
                    Err(RunError::Journal(full(Some(Lost::Answer)))),
                    Err(JournalError::Store(crate::store::StoreError::NoRuntime))
                ),
                Err(RunError::Journal(JournalError::NotWritten {
                    lost: Some(Lost::Answer),
                    ..
                }))
            ),
            "the write that failed first says what was lost"
        );
    }
}
