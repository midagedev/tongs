mod commands;
mod lent;
mod mentions;
mod menu;
mod mode;
mod todo;
mod window;

use std::mem;

use self::lent::{Lent, Put};
use self::todo::Todo;
use self::window::Window;
use crate::approval::{Approval, Arm, CardView, lang_of, transcript_diff_rows};
use crate::cards::{
    ForkNote, HookTags, MoveRead, Opening, Took, ToolEnd, apply_read_range, check_rows,
    compaction_rows, copied_row, dim_rows, fold_row, fork_rows, header, hook_action_rows,
    hook_failed_rows, hook_note_row, info_rows, is_open_ended_read_range, move_read_row, note_row,
    opening_form, prompt_echo, reason_rows, reasoning_done, refusal_rows, resume_card, splash,
    split_read_range, stopped_line, switched_line, thought_head, thought_room, thought_rows,
    tool_done, tool_done_annotated, tool_done_read, tool_done_sized,
};
use crate::command;
use crate::composer::{
    Composer, Earlier, KeyUse, Outcome, is_interrupt_key, key_use, opens_editor,
};
use crate::esc::Keys;
use crate::event::{
    Edited, Engine, Held, HookListing, HookRowKind, KeptTurn, McpListing, Mono, NodeId, ReadSpan,
    Reason, ShellEnd, SkillCommand, SkillListing, StartFacts, Stop, Tokens, ToolFilter,
    ToolOutcome, TreeSnapshot, UiEvent, UiImage, UiVerdict,
};
use crate::highlight::Lang;
use crate::inspect::{InspectLog, InspectView};
use crate::jobs::{self, JobsSeen, JobsStep};
use crate::mention::{Arrival, Files, Mention};
use crate::menu::OpenMenu;
use crate::meter::meter_rows;
use crate::msg::{Effect, Key, KeyCode, Msg, Notice};
use crate::opening;
use crate::permission::{ModeShown, SandboxShown, cycles_mode};
use crate::program_status::{ProgramStatus, Rest};
use crate::sessions::SessionsModel;
use crate::shell::shell_rows;
use crate::show::{Row, Show, ShowKey, Thinking};
use crate::slash;
use crate::slash::rows::{
    config_rows, engine_rows, hooks_rows, mcp_rows, memory_rows, skills_rows, stats_rows, text_rows,
};
use crate::speed::{Figures, StatsCard};
use crate::status::{Motion, TICK_MS};
use crate::stream::{Layout, Stream};
use crate::style::{Depth, Palette, Theme};
use crate::text::Line;
use crate::todo::{End, TodoList};
use crate::tree::TreeModel;
use crate::view::{LIVE_THOUGHT_DELAY_MS, needed, plan};
pub(crate) use mode::{
    Activity, After, Compose, Editing, Ember, Mode, Overlay, Queued, QueuedAt, Reasoning, Run,
    RunningTool, Stage, Wanted, Work,
};
use mode::{Asked, EditFate, Ending, Finished, Keyed, Opened, Rule, Sent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub cols: u16,
    pub rows: u16,
    pub theme: Theme,
    pub depth: Depth,
    pub motion: Motion,
    pub keys: Keys,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    Spaced,
    Prose,
    Card,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum SlashPick {
    #[default]
    Idle,
    Picked {
        for_text: String,
        index: usize,
    },
}

impl SlashPick {
    pub(crate) fn index_for(&self, text: &str, count: usize) -> Option<usize> {
        match self {
            Self::Picked { for_text, index } if for_text == text && *index < count => Some(*index),
            Self::Idle | Self::Picked { .. } => None,
        }
    }

    pub(crate) fn step_next(&mut self, text: &str, count: usize) {
        if count == 0 {
            *self = Self::Idle;
            return;
        }
        let next = self
            .index_for(text, count)
            .map_or(0, |i| (i + 1).min(count - 1));
        *self = Self::Picked {
            for_text: text.to_owned(),
            index: next,
        };
    }

    pub(crate) fn step_prev(&mut self, text: &str, count: usize) {
        if count == 0 {
            *self = Self::Idle;
            return;
        }
        let prev = self
            .index_for(text, count)
            .map_or(0, |i| i.saturating_sub(1));
        *self = Self::Picked {
            for_text: text.to_owned(),
            index: prev,
        };
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::Idle;
    }
}

const TEXT_DROPPED: &str = "the answer broke off here and starts again";
const COUNTER_MS: u64 = 1_000;
// PIN(2026-12-16): design value, not a timing, from the screen audit of 0.1.5 [r: audit]: a second Ctrl-C within one second quits.
pub(crate) const QUIT_WINDOW_MS: u64 = 1_000;
// WHY: Ctrl-B moves only the model's shell call, the one tool whose running command the core can hand to its job table.
const SHELL_TOOL: &str = "shell";

pub(crate) const CRUMB_GLOW_TICKS: u64 = 12;

pub const LONGEST_MOTION_MS: u64 = CRUMB_GLOW_TICKS * TICK_MS;

pub(crate) const THEME_PULSE_TICKS: u64 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ThemePulse {
    #[default]
    Still,
    Shimmer {
        since: Mono,
    },
}

impl ThemePulse {
    pub(crate) const fn start(now: Mono, motion: Motion) -> Self {
        match motion {
            Motion::Full => Self::Shimmer { since: now },
            Motion::Reduced => Self::Still,
        }
    }

    pub(crate) fn tick(self, now: Mono) -> Self {
        match self {
            Self::Still => Self::Still,
            Self::Shimmer { since } if now.since(since) / TICK_MS >= THEME_PULSE_TICKS => {
                Self::Still
            }
            Self::Shimmer { since } => Self::Shimmer { since },
        }
    }

    pub(crate) const fn is_active(self) -> bool {
        matches!(self, Self::Shimmer { .. })
    }

    pub(crate) fn progress(self, now: Mono) -> Option<u16> {
        match self {
            Self::Still => None,
            Self::Shimmer { since } => {
                let elapsed = now.since(since) / TICK_MS;
                (elapsed < THEME_PULSE_TICKS).then(|| {
                    u16::try_from(elapsed + 1)
                        .unwrap_or(u16::try_from(THEME_PULSE_TICKS).unwrap_or(8))
                })
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Crumb {
    #[default]
    Cool,
    Glowing {
        since: Mono,
        heat: u8,
    },
}

impl Crumb {
    fn moved(now: Mono, motion: Motion) -> Crumb {
        match motion {
            Motion::Full => Crumb::lit(now, now),
            Motion::Reduced => Crumb::Cool,
        }
    }

    fn tick(self, now: Mono) -> Crumb {
        match self {
            Crumb::Cool => Crumb::Cool,
            Crumb::Glowing { since, .. } => Crumb::lit(since, now),
        }
    }

    fn heat(self) -> Option<u8> {
        match self {
            Crumb::Cool => None,
            Crumb::Glowing { heat, .. } => Some(heat),
        }
    }

    fn lit(since: Mono, now: Mono) -> Crumb {
        match CRUMB_GLOW_TICKS.saturating_sub(now.since(since) / TICK_MS) {
            0 => Crumb::Cool,
            left => Crumb::Glowing {
                since,
                heat: u8::try_from(4 + (left * 3).div_ceil(CRUMB_GLOW_TICKS))
                    .unwrap_or(6)
                    .min(6),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reuse {
    pub(crate) reused: Tokens,
    pub(crate) reread: Tokens,
    pub(crate) verdict: Option<UiVerdict>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "a tick that changed the screen asks for a frame, the last of a movement included: dropping it loses that frame"]
pub enum Ticked {
    Changed,
    Same,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    Blank,
    Text,
}

impl Tail {
    fn of(row: &Line) -> Tail {
        if row.is_empty() {
            Tail::Blank
        } else {
            Tail::Text
        }
    }
}

pub(crate) fn is_foldable_tool(name: &str) -> bool {
    matches!(name, "read" | "list" | "grep")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fold {
    pub(crate) tool: String,
    pub(crate) targets: Vec<String>,
    pub(crate) calls: u32,
    pub(crate) took_ms: u64,
    pub(crate) indent: u16,
    first_command: Option<String>,
    first_took: Took,
    first_lines: Option<usize>,
}

impl Fold {
    fn open(
        tool: String,
        command: Option<String>,
        elapsed: Took,
        indent: u16,
        first_lines: Option<usize>,
    ) -> Fold {
        let mut targets = Vec::new();
        if let Some(target) = command.as_deref()
            && !target.is_empty()
        {
            targets.push(target.to_owned());
        }
        let took_ms = match elapsed {
            Took::Measured(ms) | Took::Clock(ms) => ms,
            Took::None => 0,
        };
        Fold {
            tool,
            targets,
            calls: 1,
            took_ms,
            indent,
            first_command: command,
            first_took: elapsed,
            first_lines,
        }
    }

    fn join(&mut self, command: Option<String>, took: Took) {
        if let Some(target) = command
            && !target.is_empty()
        {
            self.targets.push(target);
        }
        self.calls = self.calls.saturating_add(1);
        let ms = match took {
            Took::Measured(ms) | Took::Clock(ms) => ms,
            Took::None => 0,
        };
        self.took_ms = self.took_ms.saturating_add(ms);
    }

    pub(crate) fn line(&self, width: u16, palette: Palette) -> Line {
        if self.calls == 1 {
            if let Some(lines) = self.first_lines {
                tool_done_read(
                    &self.tool,
                    self.first_command.as_deref(),
                    lines,
                    self.first_took,
                    width,
                    palette,
                )
            } else {
                tool_done(
                    &self.tool,
                    self.first_command.as_deref(),
                    &ToolEnd::Outcome(ToolOutcome::Done { exit: None }),
                    self.first_took,
                    &[],
                    width,
                    palette,
                )
            }
        } else {
            fold_row(
                &self.tool,
                &self.targets,
                self.calls,
                self.took_ms,
                self.indent,
                width,
                palette,
            )
        }
    }
}

fn with_read_span(command: &mut Option<String>, read: Option<ReadSpan>) -> Option<usize> {
    match read {
        Some(ReadSpan::Range { first, last }) => {
            if let Some(cmd) = command.as_deref().filter(|c| !c.is_empty()) {
                *command = Some(apply_read_range(cmd, first, last));
            }
            None
        }
        Some(ReadSpan::Lines { lines }) => {
            let cmd = command.as_deref()?;
            if is_open_ended_read_range(cmd) {
                *command = Some(apply_read_range(cmd, 1, lines));
                None
            } else {
                split_read_range(cmd).1.is_none().then_some(lines)
            }
        }
        None => None,
    }
}

#[derive(Debug, Default)]
struct Aside {
    text: String,
    is_an_edit_s: bool,
}

#[derive(Debug)]
pub struct State {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) held: u16,
    pub(crate) palette: Palette,
    pub(crate) motion: Motion,
    pub(crate) keys: Keys,
    pub(crate) show: Show,
    pub(crate) todo: Todo,
    pub(crate) jobs: JobsSeen,
    pub(crate) thought_all: bool,
    pub(crate) now: Mono,
    window: Window,
    lent: Lent,
    pub(crate) mode: Mode,
    rest: Rest,
    worked: bool,
    pub(crate) stream: Stream,
    pub(crate) model: Option<String>,
    engine: Option<String>,
    pub(crate) shown_mode: ModeShown,
    pub(crate) shown_sandbox: SandboxShown,
    engines: Vec<Engine>,
    chosen: Option<String>,
    skills: Vec<SkillCommand>,
    pub(crate) context: Option<(Tokens, Option<Tokens>)>,
    pub(crate) uncounted_images: u32,
    pub(crate) title: Option<String>,
    pub(crate) git_branch: Option<String>,
    start: Option<StartFacts>,
    pub(crate) project_file: Option<String>,
    pub(crate) last_usage: Option<Reuse>,
    last_answer: String,
    pub(crate) composer: Composer,
    draft_under_edit: Aside,
    files: Files,
    mention: Mention,
    remembered: Vec<String>,
    earlier: Earlier,
    pub(crate) tree: TreeModel,
    pub(crate) inspect: InspectLog,
    pub(crate) crumb: Crumb,
    pub(crate) theme_pulse: ThemePulse,
    last: Last,
    pub(crate) menu: Option<OpenMenu>,
    pub(crate) above: u16,
    pub(crate) slash_pick: SlashPick,
    pub(crate) fold: Option<Fold>,
    pending: Vec<Line>,
    tail: Tail,
    quit_armed: Option<Mono>,
    before_menu: Option<(Last, Tail)>,
    offer_closed: Option<String>,
    echoed: u16,
    pub(crate) all_allowed: bool,
}

impl State {
    #[must_use]
    pub fn new(config: Config) -> State {
        State {
            cols: config.cols.max(1),
            rows: config.rows.max(1),
            held: config.rows.max(1),
            palette: Palette::new(config.theme, config.depth),
            motion: config.motion,
            keys: config.keys,
            show: Show::default(),
            todo: Todo::default(),
            jobs: JobsSeen::default(),
            now: Mono(0),
            window: Window::Seen,
            lent: Lent::Held,
            mode: Mode::default(),
            rest: Rest::default(),
            worked: false,
            stream: Stream::default(),
            model: None,
            engine: None,
            shown_mode: ModeShown::Hidden,
            shown_sandbox: SandboxShown::Quiet,
            engines: Vec::new(),
            chosen: None,
            skills: Vec::new(),
            context: None,
            uncounted_images: 0,
            title: None,
            git_branch: None,
            start: None,
            project_file: None,
            last_usage: None,
            last_answer: String::new(),
            composer: Composer::default(),
            draft_under_edit: Aside::default(),
            files: Files::default(),
            mention: Mention::default(),
            remembered: Vec::new(),
            earlier: Earlier::default(),
            tree: TreeModel::default(),
            inspect: InspectLog::default(),
            thought_all: false,
            crumb: Crumb::Cool,
            theme_pulse: ThemePulse::Still,
            last: Last::Spaced,
            menu: None,
            above: 0,
            slash_pick: SlashPick::Idle,
            fold: None,
            pending: Vec::new(),
            tail: Tail::Blank,
            quit_armed: None,
            before_menu: None,
            offer_closed: None,
            echoed: 0,
            all_allowed: false,
        }
    }

    pub fn release(&mut self) {
        self.flush_menu();
        self.held = 0;
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        match self.mode {
            Mode::Running(_) => true,
            Mode::Idle { .. } => false,
        }
    }

    #[must_use]
    pub fn attention(&self) -> crate::title::Attention {
        use crate::title::Attention;
        match &self.mode {
            Mode::Running(run) if run.card().is_some() => Attention::Asking,
            Mode::Running(_) => Attention::Working,
            Mode::Idle { .. } => Attention::Idle,
        }
    }

    #[must_use]
    pub fn program_status(&self) -> ProgramStatus {
        match &self.mode {
            Mode::Running(run) => run.card().map_or(ProgramStatus::Working, |(card, _)| {
                ProgramStatus::AwaitingApproval {
                    tool: card.tool.clone(),
                }
            }),
            Mode::Idle { .. } => ProgramStatus::Resting(self.rest),
        }
    }

    #[must_use]
    pub(crate) fn take_worked(&mut self) -> bool {
        mem::take(&mut self.worked)
    }

    fn note_work(&mut self) {
        if let Mode::Running(run) = &self.mode {
            self.worked |= run.is_live() && run.card().is_none();
        }
    }

    fn upkeep_started(&mut self) {
        self.turn_started();
        if let Mode::Running(run) = &mut self.mode {
            run.upkeep = true;
        }
    }

    #[must_use]
    pub fn session_title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub(crate) fn crumb_heat(&self) -> Option<u8> {
        self.crumb.heat()
    }

    fn animating(&self) -> bool {
        self.crumb_heat().is_some()
            || self.mode.cooling()
            || self.theme_pulse.is_active()
            || self.quit_armed.is_some()
    }

    pub(crate) fn quit_armed(&self) -> bool {
        self.quit_armed.is_some()
    }

    pub(crate) fn live_jobs(&self) -> usize {
        if self.show.row(ShowKey::Jobs) == Row::Hidden {
            return 0;
        }
        jobs::wanted_rows(self.jobs.running().count(), self.rows)
    }

    #[must_use = "the fact says whether a frame is owed: `Msg::Tick` returns it as `Effect::Redraw`"]
    pub(crate) fn tick(&mut self, at: Mono) -> Ticked {
        let moving = self.tick_interval().is_some();
        self.now = self.now.max(at);
        self.crumb = self.crumb.tick(self.now);
        self.theme_pulse = self.theme_pulse.tick(self.now);
        self.mode.tick(self.now);
        if self.quit_armed.is_some() && !self.quit_pending(self.now) {
            self.quit_armed = None;
        }
        if moving || self.tick_interval().is_some() {
            Ticked::Changed
        } else {
            Ticked::Same
        }
    }

    pub(crate) fn end_motion(&mut self) {
        self.crumb = Crumb::Cool;
        self.theme_pulse = ThemePulse::Still;
        self.mode.cooled();
    }

    // WHY: what an open view owes by the clock (a followed log read again, a stop key that lapsed); a host's timer
    // reaches it through `Ui::due`, a replayed `Msg::Tick` through the reducer.
    pub(crate) fn due(&mut self) -> Vec<Effect> {
        let now = self.now;
        match self.mode.overlay_mut() {
            Some(Overlay::Jobs(view)) => view.due(now),
            Some(Overlay::Closed | Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_))
            | None => Vec::new(),
        }
    }

    #[must_use]
    pub fn tick_interval(&self) -> Option<u64> {
        if let Some(Overlay::Jobs(view)) = self.mode.overlay() {
            return view.wait(&self.jobs, self.now);
        }
        let (moving, run) = match &self.mode {
            Mode::Idle {
                overlay: Overlay::Closed,
                ..
            } if !self.animating() && self.live_jobs() > 0 => {
                return self.jobs.to_next_second(self.now);
            }
            Mode::Idle {
                overlay: Overlay::Closed,
                ..
            } => (self.animating(), None),
            Mode::Idle {
                overlay:
                    Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_) | Overlay::Jobs(_),
                ..
            } => (false, None),
            Mode::Running(run) => match &run.activity {
                Activity::Deciding { card, view } => match (card.arm, view) {
                    (Arm::Arming, CardView::Inline | CardView::Whole { .. }) => {
                        return Some(TICK_MS);
                    }
                    (Arm::Armed, CardView::Inline) => return Some(self.to_next_second(run)),
                    (Arm::Armed, CardView::Whole { .. }) => (false, None),
                },
                Activity::Free {
                    overlay: Overlay::Closed,
                    ..
                } => (true, Some(run)),
                Activity::Free {
                    overlay:
                        Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_) | Overlay::Jobs(_),
                    ..
                } => (false, None),
            },
        };
        if !moving {
            return None;
        }
        let beat = if self.motion == Motion::Full && self.window.seen() {
            TICK_MS
        } else {
            run.map_or(COUNTER_MS, |run| self.to_next_second(run))
        };
        Some(self.quit_armed.map_or(beat, |armed| {
            beat.min(QUIT_WINDOW_MS.saturating_sub(self.now.since(armed)).max(1))
        }))
    }

    fn to_next_second(&self, run: &Run) -> u64 {
        let status = match &run.activity {
            Activity::Free {
                stage: Stage::Waiting { since, .. },
                ..
            } => Some(*since),
            Activity::Free {
                stage: Stage::Working | Stage::Stopping,
                ..
            } => Some(run.since),
            Activity::Deciding { card, .. } => Some(card.since),
        };
        let delay = run.reasoning.iter().filter_map(|thought| {
            LIVE_THOUGHT_DELAY_MS
                .checked_sub(self.now.since(thought.since))
                .filter(|&wait| wait > 0)
        });
        status
            .into_iter()
            .chain(run.tools.iter().map(|tool| tool.since))
            .chain(run.reasoning.iter().map(|thought| thought.since))
            .chain(run.queued.iter().map(|waiting| waiting.since))
            .map(|since| COUNTER_MS - self.now.since(since) % COUNTER_MS)
            .chain(delay)
            .min()
            .unwrap_or(COUNTER_MS)
    }

    pub(crate) fn stream_layout(&self) -> Layout {
        Layout {
            width: self.cols,
            rows: self.rows,
            budget: plan(self).tail,
            palette: self.palette,
        }
    }

    fn push_lines(&mut self, lines: impl IntoIterator<Item = Line>) {
        if self.stream.is_dirty() {
            self.settle_stream();
        }
        self.put(lines);
    }

    fn put(&mut self, rows: impl IntoIterator<Item = Line>) {
        self.flush_menu();
        self.write(rows);
    }

    fn write(&mut self, rows: impl IntoIterator<Item = Line>) {
        self.echoed = 0;
        for row in rows {
            self.tail = Tail::of(&row);
            self.pending.push(row);
        }
    }

    fn ends_with_text(&self) -> bool {
        self.tail == Tail::Text
    }

    pub(crate) fn settle_stream(&mut self) {
        if self.stream.is_empty() {
            return;
        }
        let layout = self.stream_layout();
        let lines = self.stream.relayout(layout);
        if !lines.is_empty() {
            self.put(lines);
        }
    }

    fn flush_stream(&mut self) {
        if self.stream.is_empty() {
            return;
        }
        let layout = self.stream_layout();
        let lines = self.stream.finish(layout);
        self.put(lines);
    }

    pub(super) fn close_fold(&mut self) {
        if let Some(fold) = self.fold.take() {
            let line = fold.line(self.cols, self.palette);
            self.push_cards([line]);
        }
    }

    fn card_follows(&mut self) {
        self.close_fold();
        self.flush_reasoning();
        self.flush_stream();
        if self.last == Last::Prose {
            self.push_lines([Line::new()]);
        }
        self.last = Last::Card;
    }

    fn push_cards(&mut self, lines: impl IntoIterator<Item = Line>) {
        if self.last == Last::Prose {
            self.flush_stream();
            self.push_lines([Line::new()]);
        }
        self.push_lines(lines);
        self.last = Last::Card;
    }

    fn push_spaced(&mut self, lines: impl IntoIterator<Item = Line>) {
        self.close_fold();
        self.push_lines(lines);
        self.last = Last::Spaced;
    }

    fn step(&mut self, transition: impl FnOnce(Mode, Mono) -> Mode) {
        self.mode = transition(mem::take(&mut self.mode), self.now);
    }

    fn step_over_edit(&mut self, transition: impl FnOnce(Mode, Mono) -> (Mode, EditFate)) {
        if self.is_editing() {
            self.composer.uncover_draft();
            if !self.draft_under_edit.text.is_empty() && self.is_untouched_edit() {
                self.composer.clear();
            }
        }
        let (mode, fate) = transition(mem::take(&mut self.mode), self.now);
        self.mode = mode;
        self.edit_fate(fate);
    }

    fn edit_fate(&mut self, fate: EditFate) {
        match fate {
            EditFate::Untouched => {}
            EditFate::Ended => self.edit_text_becomes_a_draft(),
        }
    }

    fn flush_reasoning(&mut self) {
        let reasoning = match &mut self.mode {
            Mode::Running(run) => run.reasoning.take(),
            Mode::Idle { .. } => None,
        };
        if let Some(reasoning) = reasoning {
            self.thought_row(&reasoning);
        }
    }

    fn thought_row(&mut self, reasoning: &Reasoning) {
        let expanded = self.thought_all;
        self.thought_all = false;
        if reasoning.full().trim().is_empty() {
            return;
        }
        let took = self.now.since(reasoning.since);
        self.inspect
            .push_thought(reasoning.full(), reasoning.lines(), took);
        let lines = match self.show.thinking() {
            Thinking::Full if expanded => std::iter::once(thought_head(
                took,
                reasoning.dropped(),
                reasoning.estimated_tokens(),
                self.cols,
                self.palette,
            ))
            .chain(thought_rows(reasoning.full(), self.cols, self.palette))
            .collect(),
            Thinking::Full | Thinking::Line => vec![reasoning_done(
                reasoning.headline(),
                reasoning.lines(),
                took,
                reasoning.estimated_tokens(),
                self.cols,
                self.palette,
            )],
            Thinking::Off => return,
        };
        self.push_cards(lines);
    }

    #[must_use]
    pub fn take_remembered(&mut self) -> Vec<String> {
        mem::take(&mut self.remembered)
    }

    #[must_use]
    pub fn holds_keys(&self) -> bool {
        match self.mode.overlay() {
            Some(Overlay::Closed) => false,
            Some(Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_) | Overlay::Jobs(_))
            | None => true,
        }
    }

    fn empty(&self) -> bool {
        matches!(self.mode.overlay(), Some(Overlay::Closed))
            && self.composer.is_empty()
            && !self.composer.is_searching()
    }

    pub(crate) fn leave(&mut self) -> bool {
        self.mode.close_overlay();
        let has_queued = matches!(&self.mode, Mode::Running(run) if !run.queued.is_empty());
        self.composer.uncover_draft();
        let has_draft = !self.draft_under_edit.text.is_empty();
        let is_untouched_edit = self.is_untouched_edit();
        if has_draft {
            if is_untouched_edit {
                self.composer.clear();
            }
            self.step(|mode, _| mode.without_edit());
            self.return_draft_under_edit();
        }
        has_queued || has_draft || (self.composer.has_own_text() && !is_untouched_edit)
    }

    fn is_untouched_edit(&self) -> bool {
        self.editing()
            .is_some_and(|editing| self.holds_prompt_of(editing))
    }

    fn editing(&self) -> Option<Editing> {
        match &self.mode {
            Mode::Idle {
                compose: Compose::Branch(editing),
                ..
            } => Some(*editing),
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            }
            | Mode::Running(_) => None,
        }
    }

    fn holds_prompt_of(&self, editing: Editing) -> bool {
        self.tree
            .node(editing.node)
            .and_then(|node| node.prompt.as_deref())
            .is_some_and(|prompt| self.composer.holds_as_inserted(prompt))
    }

    #[must_use]
    pub fn untouched(&self) -> bool {
        self.empty() && self.takes_letters() && self.menu.is_none()
    }

    // WHY: a letter starts a turn over a draft and leaves the draft as it is, but in an edit it would become the edit.
    #[must_use]
    pub fn takes_letters(&self) -> bool {
        match self.mode {
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            } => true,
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            }
            | Mode::Running(_) => false,
        }
    }

    fn quit_pending(&self, at: Mono) -> bool {
        self.quit_armed
            .is_some_and(|armed| at.since(armed) < QUIT_WINDOW_MS)
    }

    #[must_use]
    pub fn quits(&self, key: Key) -> bool {
        self.quits_at(key, self.now)
    }

    // WHY: a host asks before it applies a key, and no tick may have run since the window ended, so the key's own time
    // decides whether the first Ctrl-C still stands.
    #[must_use]
    pub fn quits_at(&self, key: Key, at: Mono) -> bool {
        match key.code {
            KeyCode::Char('d') if key.mods.ctrl => self.empty(),
            KeyCode::Char('c') if key.mods.ctrl => self.untouched() && self.quit_pending(at),
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Esc
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Tab
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => false,
        }
    }

    #[must_use]
    pub fn edits(key: Key) -> bool {
        matches!(key_use(key), Some(KeyUse::Edits | KeyUse::Sends))
    }

    #[must_use]
    pub fn recalls(key: Key) -> bool {
        key_use(key) == Some(KeyUse::Recalls)
    }

    #[must_use]
    pub fn sends(&self, key: Key) -> bool {
        key_use(key) == Some(KeyUse::Sends)
            && matches!(self.mode.overlay(), Some(Overlay::Closed))
            && !self.composer.is_empty()
            && !self.composer.is_searching()
    }

    #[must_use]
    pub(crate) fn shell_running(&self) -> bool {
        // WHY: only where the hint row names it: with text in the composer Ctrl-B may be a reflex for cursor-left.
        let quiet = self.composer.is_empty() && !self.composer.is_searching();
        match &self.mode {
            Mode::Running(run) => {
                quiet
                    && run.queued.is_empty()
                    && matches!(
                        run.activity,
                        Activity::Free {
                            stage: Stage::Working | Stage::Waiting { .. },
                            overlay: Overlay::Closed,
                        }
                    )
                    && run.tools.iter().any(|tool| tool.name == SHELL_TOOL)
            }
            Mode::Idle { .. } => false,
        }
    }

    #[must_use]
    pub fn interrupts(&self, key: Key) -> bool {
        is_interrupt_key(key)
            && !self.composer.is_searching()
            && matches!(
                &self.mode,
                Mode::Running(run) if matches!(run.activity, Activity::Free { overlay: Overlay::Closed, .. })
            )
    }

    #[must_use]
    pub fn tree_selection(&self) -> Option<NodeId> {
        match self.mode.overlay() {
            Some(Overlay::Tree) => self.tree.selected_id(),
            Some(
                Overlay::Closed | Overlay::Sessions(_) | Overlay::Inspect(_) | Overlay::Jobs(_),
            )
            | None => None,
        }
    }

    #[must_use]
    pub fn tree_open(&self) -> bool {
        match self.mode.overlay() {
            Some(Overlay::Tree) => true,
            Some(
                Overlay::Closed | Overlay::Sessions(_) | Overlay::Inspect(_) | Overlay::Jobs(_),
            )
            | None => false,
        }
    }

    #[must_use]
    pub fn tree_chosen(&self) -> Option<NodeId> {
        match self.mode.overlay() {
            Some(Overlay::Tree) => self.tree.chosen_id(),
            Some(
                Overlay::Closed | Overlay::Sessions(_) | Overlay::Inspect(_) | Overlay::Jobs(_),
            )
            | None => None,
        }
    }

    fn finish_tools(&mut self, tools: Vec<RunningTool>) {
        self.close_fold();
        for tool in tools {
            let took = self.now.since(tool.since);
            let shown =
                command::split(&tool.name, tool.command.as_deref(), self.cols, self.palette);
            let line = tool_done(
                &tool.name,
                shown.first,
                &ToolEnd::Outcome(ToolOutcome::Interrupted),
                Took::Clock(took),
                &[],
                self.cols,
                self.palette,
            );
            self.push_cards(std::iter::once(line).chain(shown.later));
        }
    }

    fn end_live(&mut self, reasoning: Option<Reasoning>, tools: Vec<RunningTool>) {
        self.close_fold();
        if let Some(reasoning) = reasoning {
            self.thought_row(&reasoning);
        }
        self.flush_stream();
        self.finish_tools(tools);
    }

    fn tool_started(&mut self, id: u64, name: String, command: Option<String>) {
        if self.fold.as_ref().is_some_and(|fold| fold.tool != name) {
            self.close_fold();
        }
        if self.fold.is_none() {
            self.card_follows();
        }
        let tool = RunningTool {
            id,
            name,
            command,
            since: self.now,
            rewritten: None,
            filtered: None,
        };
        self.step_over_edit(|mode, now| mode.tool_started(tool, now));
    }

    fn tool_rewritten(&mut self, id: u64, hook: String, command: Option<String>) {
        self.mode.tool_rewritten(id, hook, command);
    }

    fn tool_filtered(&mut self, id: u64, filter: ToolFilter) {
        self.mode.tool_filtered(id, filter);
    }

    fn tool_finished(
        &mut self,
        id: u64,
        outcome: ToolOutcome,
        took_ms: Option<u64>,
        images: &[UiImage],
        reason: &Reason,
        (change, read): (Option<&str>, Option<ReadSpan>),
    ) {
        let (mode, started) = mem::take(&mut self.mode).tool_finished(id);
        self.mode = mode;
        let ran = outcome.ran();
        let said = (outcome.says_why() || matches!(reason, Reason::Job { .. }))
            .then(|| reason.line())
            .flatten();
        let rows = if let Some(mut tool) = started {
            let ok = matches!(
                outcome,
                ToolOutcome::Done {
                    exit: None | Some(0)
                }
            );
            let first_lines = if ok && images.is_empty() {
                with_read_span(&mut tool.command, read)
            } else {
                None
            };
            let time = match took_ms {
                _ if !ran => Took::None,
                Some(ms) => Took::Measured(ms),
                None => Took::Clock(self.now.since(tool.since)),
            };
            let recorded_ms = match time {
                Took::Measured(ms) | Took::Clock(ms) => Some(ms),
                Took::None => None,
            };
            let outcome_label = tool_outcome_label(&outcome);
            self.inspect.push_tool(
                &tool.name,
                tool.command.as_deref(),
                &outcome_label,
                said,
                tool.filtered.as_ref(),
                recorded_ms,
            );
            if ok
                && images.is_empty()
                && tool.filtered.is_none()
                && tool.rewritten.is_none()
                && is_foldable_tool(&tool.name)
            {
                if let Some(fold) = self.fold.as_mut()
                    && fold.tool == tool.name
                {
                    fold.join(tool.command, time);
                } else {
                    self.close_fold();
                    self.fold = Some(Fold::open(tool.name, tool.command, time, 0, first_lines));
                }
                return;
            }
            self.close_fold();
            let why = if said.is_some() {
                reason_rows(reason, self.cols, self.palette)
            } else {
                Vec::new()
            };
            let end = ToolEnd::above(outcome, why.first());
            let shown =
                command::split(&tool.name, tool.command.as_deref(), self.cols, self.palette);
            let command = shown.first;
            let tags = HookTags {
                rewritten: tool.rewritten.as_deref(),
                filtered: tool.filtered.as_ref().map(|f| f.hook.as_str()),
            };
            if ok
                && images.is_empty()
                && let Some(change) = change.filter(|diff| !diff.is_empty())
            {
                let (size, diff_rows) = transcript_diff_rows(
                    change,
                    tool.command.as_deref().map_or(Lang::Plain, lang_of),
                    0,
                    self.cols,
                    self.palette,
                );
                let row = tool_done_sized(
                    &tool.name,
                    command,
                    size.as_deref(),
                    &end,
                    time,
                    tags,
                    self.cols,
                    self.palette,
                );
                std::iter::once(row)
                    .chain(shown.later)
                    .chain(diff_rows)
                    .collect()
            } else {
                let row = tool_done_annotated(
                    &tool.name,
                    command,
                    &end,
                    time,
                    images,
                    tags,
                    self.cols,
                    self.palette,
                );
                std::iter::once(row).chain(shown.later).chain(why).collect()
            }
        } else {
            self.close_fold();
            let name = format!("tool #{id}");
            vec![tool_done(
                &name,
                None,
                &ToolEnd::Unknown,
                Took::None,
                &[],
                self.cols,
                self.palette,
            )]
        };
        self.push_cards(rows);
    }

    fn engines_told(&mut self, engines: Vec<Engine>, chosen: Option<String>) {
        self.engines = engines;
        self.chosen = chosen;
    }

    fn engine_switched(&mut self, name: String, model: String, engine: String) {
        let rows = engine_rows("now on", &name, &model, &engine, self.cols, self.palette);
        self.model = Some(model);
        self.engine = Some(engine);
        self.chosen = Some(name);
        self.put_notice(rows);
    }

    fn shell_ran(&mut self, command: &str, end: ShellEnd, output: &str) {
        let took = match self.mode.run() {
            Some(run) if matches!(run.work, Work::Shell { .. }) => {
                Took::Clock(self.now.since(run.since))
            }
            Some(_) | None => Took::None,
        };
        let recorded_ms = match took {
            Took::Measured(ms) | Took::Clock(ms) => Some(ms),
            Took::None => None,
        };
        self.inspect
            .push_shell(command, &shell_end_label(end), output, recorded_ms);
        let rows = shell_rows(command, end, output, took, self.cols, self.palette);
        self.card_follows();
        self.push_lines(rows);
        self.push_lines([Line::new()]);
        self.last = Last::Spaced;
    }

    fn refused(&mut self, reason: &str, next_step: &str) -> Vec<Effect> {
        let tells_rest = self.mode.tells_rest();
        let (mode, ending) = mem::take(&mut self.mode).end();
        self.mode = mode;
        match ending {
            Ending::Nothing => {
                self.close_fold();
                self.flush_stream();
                self.refusal_rows(None, reason, next_step);
                Vec::new()
            }
            Ending::Ran(finished) => {
                let Finished {
                    reasoning,
                    tools,
                    queued,
                    read,
                    answer,
                    wanted,
                    since: _,
                    usage: _,
                    requests: _,
                    speed: _,
                    source: _,
                    todo,
                } = *finished;
                if tells_rest {
                    self.rest = Rest::refused(wanted);
                }
                self.end_live(reasoning, tools);
                self.todo_ended(todo, End::Stopped);
                self.refusal_rows(read, reason, next_step);
                self.last_answer = answer;
                self.return_queue(&queued);
                self.notice(Notice::TurnEnded).into_iter().collect()
            }
        }
    }

    fn refusal_rows(&mut self, read: Option<MoveRead>, reason: &str, next_step: &str) {
        let mut lines: Vec<Line> = read
            .map(|read| move_read_row(read, self.cols, self.palette))
            .into_iter()
            .collect();
        lines.extend(refusal_rows(reason, next_step, self.cols, self.palette));
        lines.push(Line::new());
        self.push_spaced(lines);
    }

    fn return_queue(&mut self, queued: &[Queued]) {
        let Some(first) = queued.first() else {
            return;
        };
        self.composer.uncover_draft();
        let mut text = queued
            .iter()
            .map(Queued::typed)
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(draft) = self.composer.submission().map(str::to_owned) {
            self.composer.clear();
            text.push('\n');
            text.push_str(&draft);
        }
        self.put_queued_back(first, &text);
    }

    fn put_queued_back(&mut self, first: &Queued, text: &str) {
        match first {
            Queued::Message(_) => self.put_message_back(text),
            Queued::Skill { .. } | Queued::Shell(_) => {
                self.composer.insert(text);
            }
        }
    }

    fn put_message_back(&mut self, message: &str) {
        self.composer
            .insert(&slash::escaped_with(message, &self.skills));
    }

    fn turn_ended(&mut self, stop: &Stop) -> Vec<Effect> {
        let tells_rest = self.mode.tells_rest();
        let (next, ending) = mem::take(&mut self.mode).end();
        let finished = match ending {
            Ending::Nothing => {
                self.close_fold();
                self.mode = next;
                return Vec::new();
            }
            Ending::Ran(finished) => finished,
        };
        let took = finished.done_in(stop, self.now);
        let Finished {
            wanted,
            since,
            reasoning,
            tools,
            queued,
            usage,
            requests,
            speed,
            read,
            answer,
            source: _,
            todo,
        } = *finished;
        if tells_rest {
            self.rest = Rest::after(stop, wanted);
        }
        self.end_live(reasoning, tools);
        let cut = match stop {
            Stop::Done => None,
            Stop::Cancelled => Some(None),
            Stop::Cut { why } => Some(Some(why.as_str())),
        };
        if let Some(cut) = cut {
            let partial = !answer.is_empty();
            let after = self.now.since(since);
            let line = stopped_line(after, cut, partial, self.cols, self.palette);
            self.push_cards([line]);
        }
        self.todo_ended(todo, End::of(stop));
        self.last = Last::Spaced;
        match (usage, read) {
            (Some(reuse), read) if self.show.draws_meter(reuse.verdict.as_ref()) => {
                let mut rows = vec![Line::new()];
                rows.extend(meter_rows(
                    reuse.reused,
                    reuse.reread,
                    reuse.verdict.as_ref(),
                    requests,
                    self.cols,
                    self.palette,
                ));
                rows.extend(read.map(|read| move_read_row(read, self.cols, self.palette)));
                rows.push(Line::new());
                self.push_lines(rows);
                self.last_usage = Some(reuse);
            }
            (kept, read) => {
                if let Some(reuse) = kept {
                    self.last_usage = Some(reuse);
                }
                match read {
                    Some(read) => {
                        let row = move_read_row(read, self.cols, self.palette);
                        self.push_lines([Line::new(), row, Line::new()]);
                    }
                    None => {
                        if self.ends_with_text() {
                            self.push_lines([Line::new()]);
                        }
                    }
                }
            }
        }
        self.last_answer = answer;
        self.mode = next;
        if let Some(took) = took {
            let motion = self.motion;
            self.step(|mode, now| mode.done(took, speed, now, motion));
        }
        let mut effects: Vec<Effect> = self.notice(Notice::TurnEnded).into_iter().collect();
        match (stop, wanted) {
            (Stop::Cancelled, Wanted::Answer | Wanted::Stop)
            | (Stop::Done | Stop::Cut { .. }, Wanted::Stop) => self.return_queue(&queued),
            (Stop::Done | Stop::Cut { .. }, Wanted::Answer) => {
                effects.extend(queued.iter().filter_map(|line| self.send_queued(line)));
            }
        }
        effects
    }

    fn tree_changed(&mut self, tree: TreeSnapshot) {
        let old = self.tree.active();
        let drawn = self.tree.is_ahead();
        let stepped = tree
            .nodes
            .iter()
            .find(|node| node.id == tree.active)
            .is_some_and(|node| node.parent == Some(old));
        if !self.tree.is_empty() && tree.active != old && !stepped && !drawn {
            self.crumb = Crumb::moved(self.now, self.motion);
            if let Some(to) = self.tree.node(tree.active) {
                let line = switched_line(to.turn, &to.label, to.price, self.cols, self.palette);
                self.push_spaced([line, Line::new()]);
            }
        }
        self.tree.set(tree);
    }

    fn usage_reported(
        &mut self,
        reused: Option<Tokens>,
        reread: Option<Tokens>,
        verdict: Option<UiVerdict>,
    ) {
        let reuse = reused.zip(reread).map(|(reused, reread)| Reuse {
            reused,
            reread,
            verdict,
        });
        match (&mut self.mode, reuse) {
            (Mode::Running(run), reuse) => {
                run.requests += 1;
                run.usage = reuse;
            }
            (Mode::Idle { .. }, Some(reuse)) if self.show.draws_meter(reuse.verdict.as_ref()) => {
                let verdict = reuse.verdict.as_ref();
                let mut lines = meter_rows(
                    reuse.reused,
                    reuse.reread,
                    verdict,
                    1,
                    self.cols,
                    self.palette,
                );
                lines.push(Line::new());
                self.last_usage = Some(reuse);
                self.push_spaced(lines);
            }
            (Mode::Idle { .. }, Some(reuse)) => self.last_usage = Some(reuse),
            (Mode::Idle { .. }, None) => {}
        }
    }

    fn speed_reported(&mut self, figures: Figures) {
        match &mut self.mode {
            Mode::Running(run) => run.speed = figures,
            Mode::Idle { .. } => {}
        }
    }

    fn compacted(
        &mut self,
        turns: u32,
        summary: Option<Tokens>,
        read: Option<Tokens>,
        kept: KeptTurn,
    ) {
        self.close_fold();
        self.flush_reasoning();
        self.flush_stream();
        let mut lines = compaction_rows(turns, summary, read, kept, self.cols, self.palette);
        lines.push(Line::new());
        self.push_spaced(lines);
    }

    fn counted(&mut self, used: Tokens, window: Option<Tokens>, images: u32) {
        self.context = Some((used, window));
        self.uncounted_images = images;
    }

    fn forget_context(&mut self) {
        self.context = None;
        self.uncounted_images = 0;
        self.last_usage = None;
    }

    fn move_read(&mut self, read: MoveRead) {
        match &mut self.mode {
            Mode::Running(run) => run.read = Some(read),
            Mode::Idle { .. } => {
                let row = move_read_row(read, self.cols, self.palette);
                self.push_spaced([row, Line::new()]);
            }
        }
    }

    fn forked(&mut self, from_turn: u32, kept_tokens: Option<Tokens>) {
        let (mode, rule) = mem::take(&mut self.mode).fork(from_turn);
        self.mode = mode;
        match rule {
            Rule::Drawn => {}
            Rule::Draw => {
                let note = ForkNote::Kept(kept_tokens);
                let lines = fork_rows(from_turn, note, self.cols, self.palette);
                self.push_spaced(lines);
            }
        }
    }

    fn resume_told(
        &mut self,
        turns: u32,
        warm: Option<Tokens>,
        will_reread: Option<Tokens>,
        seconds: Option<u32>,
    ) {
        let card = resume_card(turns, warm, will_reread, seconds, self.cols, self.palette);
        self.resumed(card);
    }

    fn resumed(&mut self, mut card: Vec<Line>) {
        self.forget_session();
        card.push(Line::new());
        self.push_spaced(card);
    }

    fn forget_session(&mut self) {
        self.step_over_edit(|mode, _| mode.resumed());
        self.tree = TreeModel::default();
        self.inspect.clear();
        self.last_usage = None;
        self.context = None;
        self.uncounted_images = 0;
        self.title = None;
        self.rest = Rest::Idle;
        self.todo.list = TodoList::default();
        self.fold = None;
        self.crumb = Crumb::Cool;
    }

    fn noted(&mut self, text: &str) {
        if self.show.row(ShowKey::Notes) == Row::Hidden {
            return;
        }
        self.card_follows();
        let row = note_row(text, self.cols, self.palette);
        self.push_lines([row]);
    }

    fn checked(&mut self, line: &str) {
        if self.show.row(ShowKey::Notes) == Row::Hidden {
            return;
        }
        self.card_follows();
        let rows = check_rows(line, self.cols, self.palette);
        self.push_lines(rows);
    }

    fn hooked(&mut self, line: &str, kind: HookRowKind) {
        match kind {
            HookRowKind::Note => {
                if self.show.row(ShowKey::Notes) == Row::Hidden {
                    return;
                }
                self.card_follows();
                let row = hook_note_row(line, self.cols, self.palette);
                self.push_lines([row]);
            }
            HookRowKind::Action => {
                self.card_follows();
                let rows = hook_action_rows(line, self.cols, self.palette);
                self.push_lines(rows);
            }
            HookRowKind::Failed => {
                self.card_follows();
                let rows = hook_failed_rows(line, self.cols, self.palette);
                self.push_lines(rows);
            }
        }
    }

    fn cache_broke(&mut self, line: &str) {
        self.card_follows();
        let rows = dim_rows(line, self.cols, self.palette);
        self.push_lines(rows);
    }

    fn informed(&mut self, text: &str) {
        let rows = info_rows(text, self.cols, self.palette);
        self.put_notice(rows);
    }

    fn mcp_listed(&mut self, listing: &McpListing) {
        let rows = mcp_rows(listing, self.echo_above(), self.cols, self.palette);
        self.put_notice(rows);
    }

    fn stats_listed(&mut self, card: &StatsCard) {
        let rows = stats_rows(card, self.echo_above(), self.cols, self.palette);
        self.put_notice(rows);
    }

    fn config_listed(&mut self, text: &str) {
        let rows = config_rows(text, self.echo_above(), self.cols, self.palette);
        self.put_notice(rows);
    }

    fn set_done(&mut self, text: &str) {
        let rows = text_rows(text, self.cols, self.palette);
        self.put_notice(rows);
    }

    fn memory_listed(&mut self, text: &str) {
        let rows = memory_rows(text, self.echo_above(), self.cols, self.palette);
        self.put_notice(rows);
    }

    fn skills_listed(&mut self, listing: &SkillListing) {
        let rows = skills_rows(listing, self.echo_above(), self.cols, self.palette);
        self.put_notice(rows);
    }

    fn hooks_listed(&mut self, listing: &HookListing) {
        let rows = hooks_rows(listing, self.echo_above(), self.cols, self.palette);
        self.put_notice(rows);
    }

    fn restore_message(&mut self, text: &str) {
        self.close_fold();
        self.flush_reasoning();
        self.flush_stream();
        let mut lines = prompt_echo(text, self.cols, self.palette);
        lines.push(Line::new());
        self.push_spaced(lines);
    }

    fn session_opened(&mut self, model: &str, engine: &str, folder: &str, held: Held) {
        self.model = Some(model.to_owned());
        self.engine = Some(engine.to_owned());
        self.forget_session();
        self.last_answer.clear();
        self.open(model, engine, folder, held);
    }

    fn open(&mut self, model: &str, engine: &str, folder: &str, held: Held) {
        if let Some(facts) = self.start.take()
            && self.show.row(ShowKey::Splash) == Row::Shown
            && opening::fits(self.cols, self.rows)
        {
            let serves = opening::Serves {
                model,
                engine,
                folder,
                branch: self.git_branch.as_deref(),
                project: self.project_file.as_deref(),
            };
            let rows = opening::rows(&facts, &serves, held, self.cols, self.palette);
            self.put(rows);
            return;
        }
        let mut place = folder.to_owned();
        if let Some(branch) = &self.git_branch {
            place.push_str(" (");
            place.push_str(branch);
            place.push(')');
        }
        if let Some(project) = &self.project_file {
            place.push_str(" ∙ ");
            place.push_str(project);
        }
        let rows = match opening_form(self.cols) {
            Opening::Drawing if self.show.row(ShowKey::Splash) == Row::Shown => {
                splash(model, engine, &place, held, self.cols, self.palette)
            }
            Opening::Drawing | Opening::Header => vec![
                header(model, engine, &place, self.cols, self.palette),
                Line::new(),
            ],
        };
        self.put(rows);
    }

    pub(super) fn open_overlay(&mut self, overlay: Overlay) -> Vec<Effect> {
        match self.try_open(overlay) {
            Opened::Open => Vec::new(),
            Opened::Refused => vec![Effect::Bell],
        }
    }

    fn try_open(&mut self, overlay: Overlay) -> Opened {
        let (mode, opened) = mem::take(&mut self.mode).open(overlay);
        self.mode = mode;
        opened
    }

    fn text(&mut self, text: &str) {
        self.close_fold();
        self.step_over_edit(|mode, now| mode.text(text, now));
        self.flush_reasoning();
        if self.last == Last::Card {
            self.push_lines([Line::new()]);
        }
        self.last = Last::Prose;
        self.stream.push_delta(text);
    }

    fn text_dropped(&mut self, bytes: usize) {
        self.mode.drop_text(bytes);
        self.card_follows();
        let rows = dim_rows(TEXT_DROPPED, self.cols, self.palette);
        self.push_lines(rows);
    }

    fn reasoned(&mut self, text: &str) {
        match self.show.thinking() {
            Thinking::Line | Thinking::Full => {
                self.close_fold();
                self.step_over_edit(|mode, now| mode.thought(text, now));
            }
            Thinking::Off => self.step_over_edit(Mode::thought_unseen),
        }
    }

    fn apply_show(&mut self, show: Show) {
        self.show = show;
        self.palette = self
            .palette
            .with_surfaces(show.row(ShowKey::Surfaces) == Row::Shown);
    }

    fn apply_workspace(&mut self, git_branch: Option<String>, project_file: Option<String>) {
        self.git_branch = git_branch
            .map(|b| crate::width::clean(&b))
            .filter(|b| !b.is_empty())
            .map(|b| b.chars().take(24).collect());
        self.project_file = project_file
            .map(|p| crate::width::clean(&p))
            .filter(|p| !p.is_empty());
    }

    #[expect(clippy::too_many_lines, reason = "one arm for each UiEvent")]
    fn on_event(&mut self, event: UiEvent) -> Vec<Effect> {
        match event {
            UiEvent::Opened {
                model,
                engine,
                folder,
                held,
            } => self.session_opened(&model, &engine, &folder, held),
            UiEvent::StartsWith { facts } => self.start = Some(facts),
            UiEvent::McpListed { listing } => self.mcp_listed(&listing),
            UiEvent::StatsListed { card } => self.stats_listed(&card),
            UiEvent::ConfigListed { text } => self.config_listed(&text),
            UiEvent::SetDone { text } => self.set_done(&text),
            UiEvent::ShowIs { show } => self.apply_show(show),
            UiEvent::SchemeIs { scheme } => self.palette = self.palette.with_scheme(scheme),
            UiEvent::WorkspaceInfo {
                git_branch,
                project_file,
            } => self.apply_workspace(git_branch, project_file),
            UiEvent::SetRefused { reason, next_step }
            | UiEvent::TodoRefused { reason, next_step }
            | UiEvent::ModeRefused { reason, next_step } => self.say_refusal(&(reason, next_step)),
            UiEvent::Note {
                id,
                reason,
                next_step,
            } => self.say_note(&(id, reason, next_step)),
            UiEvent::MemoryListed { text } => self.memory_listed(&text),
            UiEvent::Todo { change } => self.todo_changed(change),
            UiEvent::Skills { skills } => self.skills = skills,
            UiEvent::SkillsListed { listing } => self.skills_listed(&listing),
            UiEvent::HooksListed { listing } => self.hooks_listed(&listing),
            UiEvent::FilesListed { listing } => self.files_listed(listing),
            UiEvent::FilesFailed { reason } => self.files_arrived(Arrival::failed(&reason)),
            UiEvent::HistoryReading => self.earlier = self.earlier.reading(),
            UiEvent::HistoryRead { entries } => self.history_read(entries),
            UiEvent::HistoryFailed => self.earlier = self.earlier.failed(),
            UiEvent::Info { text } => self.informed(&text),
            UiEvent::SessionsListed { sessions, left_out } => {
                return self.sessions_listed(sessions, left_out);
            }
            UiEvent::TurnStarted => self.turn_started(),
            UiEvent::UpkeepStarted => self.upkeep_started(),
            UiEvent::TurnRestored => self.turn_restored(),
            UiEvent::TextDelta { text } => self.text(&text),
            UiEvent::TextDropped { bytes } => self.text_dropped(bytes),
            UiEvent::ReasoningDelta { text } => self.reasoned(&text),
            UiEvent::ToolStarted { id, name, command } => self.tool_started(id, name, command),
            UiEvent::ToolRewritten { id, hook, command } => self.tool_rewritten(id, hook, command),
            UiEvent::ToolFiltered { id, filter } => self.tool_filtered(id, filter),
            UiEvent::ToolFinished {
                id,
                outcome: out,
                took_ms: ms,
                images: img,
                reason: why,
                change: chg,
                read,
            } => self.tool_finished(id, out, ms, &img, &why, (chg.as_deref(), read)),
            UiEvent::ShellRan {
                command,
                end,
                output,
            } => self.shell_ran(&command, end, &output),
            UiEvent::ApprovalRequested {
                id,
                tool,
                ask,
                always,
                guard,
            } => return self.approval_requested(id, tool, ask, always, guard),
            UiEvent::Wait { kind, since } => {
                self.step_over_edit(|mode, now| mode.wait(kind, since, now));
            }
            UiEvent::WaitEnded => self.step(|mode, _| mode.wait_ended()),
            UiEvent::Refusal { reason, next_step } => return self.refused(&reason, &next_step),
            UiEvent::Edited { edited } => self.edited(edited),
            UiEvent::Usage {
                reused,
                reread,
                verdict,
            } => self.usage_reported(reused, reread, verdict),
            UiEvent::CacheBreak { line } => self.cache_broke(&line),
            UiEvent::Speed { figures } => self.speed_reported(figures),
            UiEvent::MoveRead {
                what,
                reread,
                quoted,
            } => self.move_read_parts(what, reread, quoted),
            UiEvent::Engines { engines, chosen } => self.engines_told(engines, chosen),
            UiEvent::EngineSwitched {
                name,
                model,
                engine,
            } => self.engine_switched(name, model, engine),
            UiEvent::ModeIs { mode, all_allowed } => self.mode_is(mode, all_allowed),
            UiEvent::SandboxIs { shown } => self.shown_sandbox = shown,
            UiEvent::Context {
                used,
                window,
                images,
            } => self.counted(used, window, images),
            UiEvent::ContextUnknown => self.forget_context(),
            UiEvent::Compacted {
                turns,
                summary,
                read,
                kept,
            } => self.compacted(turns, summary, read, kept),
            UiEvent::SessionTitled { title } => self.title = Some(title),
            UiEvent::Forked {
                from_turn,
                kept_tokens,
            } => self.forked(from_turn, kept_tokens),
            UiEvent::TreeChanged { tree } => self.tree_changed(tree),
            UiEvent::Resumed {
                turns,
                warm,
                will_reread,
                seconds,
            } => self.resume_told(turns, warm, will_reread, seconds),
            UiEvent::TurnEnded { stop } => return self.turn_ended(&stop),
            UiEvent::Letter { text } => return self.send(&text).into_iter().collect(),
            UiEvent::UserMessage { text } => self.restore_message(&text),
            UiEvent::Noted { text } => self.noted(&text),
            UiEvent::Told { title, text } => self.inspect.push_told(&title, &text),
            UiEvent::Checked { line } => self.checked(&line),
            UiEvent::Hooked { line, kind } => self.hooked(&line, kind),
            UiEvent::Jobs { jobs } => self.jobs.told(jobs, self.now),
            UiEvent::JobTail { number, lines } => {
                if let Some(Overlay::Jobs(view)) = self.mode.overlay_mut() {
                    view.tail(number, lines);
                }
            }
        }
        Vec::new()
    }

    fn sessions_listed(
        &mut self,
        sessions: Vec<crate::event::SessionCard>,
        left_out: crate::event::LeftOut,
    ) -> Vec<Effect> {
        self.open_overlay(Overlay::Sessions(
            SessionsModel::new(sessions).left_out(left_out),
        ))
    }

    fn approval_requested(
        &mut self,
        id: u64,
        tool: String,
        ask: crate::event::Ask,
        always: Option<String>,
        guard: Option<String>,
    ) -> Vec<Effect> {
        let card = Approval::new(id, tool, ask, always, self.now).guarded(guard);
        self.approval_asked(card)
    }

    fn move_read_parts(
        &mut self,
        what: crate::event::MoveKind,
        reread: Tokens,
        quoted: Option<Tokens>,
    ) {
        self.move_read(MoveRead {
            what,
            reread,
            quoted,
        });
    }

    fn approval_asked(&mut self, card: Approval) -> Vec<Effect> {
        let (mode, asked, fate) = mem::take(&mut self.mode).ask(card, self.now);
        self.mode = mode;
        self.edit_fate(fate);
        match asked {
            Asked::Shown => {
                self.card_follows();
                self.notice(Notice::ApprovalNeeded).into_iter().collect()
            }
            Asked::Dropped => Vec::new(),
        }
    }

    fn send(&mut self, text: &str) -> Option<Effect> {
        self.send_queued(&Queued::Message(text.to_owned()))
    }

    pub(super) fn send_queued(&mut self, line: &Queued) -> Option<Effect> {
        let (mode, sent) = mem::take(&mut self.mode).submit(line.clone(), self.now);
        let effect = match (sent, line) {
            (Sent::Queued, _) => None,
            (Sent::Started(compose), Queued::Message(text)) => {
                Some(self.started(text, text, compose))
            }
            (Sent::Started(compose), Queued::Skill { prompt, typed }) => {
                Some(self.started(prompt, typed, compose))
            }
            (Sent::Started(_), Queued::Shell(command)) => Some(Effect::Shell {
                command: command.clone(),
            }),
        };
        self.mode = mode;
        effect
    }

    fn started(&mut self, text: &str, shown: &str, compose: Compose) -> Effect {
        let mut lines = Vec::new();
        let effect = match compose {
            Compose::Branch(editing) => {
                let note = ForkNote::Shares(editing.shares);
                lines.extend(fork_rows(editing.from_turn, note, self.cols, self.palette));
                self.tree.follow_edit(editing.node, shown);
                self.crumb = Crumb::moved(self.now, self.motion);
                Effect::Edit {
                    node: editing.node,
                    text: text.to_owned(),
                }
            }
            Compose::Message { .. } => Effect::Submit {
                text: text.to_owned(),
            },
        };
        lines.extend(prompt_echo(shown, self.cols, self.palette));
        lines.push(Line::new());
        self.push_spaced(lines);
        effect
    }

    fn ctrl_c(&mut self) -> Vec<Effect> {
        match &mut self.mode {
            Mode::Running(run) => {
                run.interrupt();
                vec![Effect::Interrupt]
            }
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            } => {
                if !self.composer.is_empty() {
                    self.composer.let_go();
                } else if !self.dismiss_menu() {
                    self.quit_armed = Some(self.now);
                }
                Vec::new()
            }
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            } => {
                self.cancel_edit();
                Vec::new()
            }
        }
    }

    fn cancel_edit(&mut self) {
        self.step(|mode, _| mode.without_edit());
        self.composer.clear();
        self.return_draft_under_edit();
    }

    // WHY: joined before it is escaped: in a text of several lines an escaped `/` would be sent as it stands.
    pub(super) fn return_draft_under_edit(&mut self) {
        let Aside { text, is_an_edit_s } = mem::take(&mut self.draft_under_edit);
        if text.is_empty() {
            return;
        }
        self.composer.uncover_draft();
        if self.composer.holds_a_sent_prompt() {
            self.composer.clear();
        }
        let (joined, is_a_message) = match self.composer.submission() {
            Some(words) => (format!("{words}\n{text}"), true),
            None => (text, is_an_edit_s),
        };
        self.composer.clear();
        if is_a_message {
            self.put_message_back(&joined);
        } else {
            self.composer.insert(&joined);
        }
    }

    fn on_key(&mut self, key: Key, at: Mono) -> Vec<Effect> {
        if self.lent.is_out() {
            return Vec::new();
        }
        self.now = self.now.max(at);
        if key != Key::ctrl('c') {
            self.quit_armed = None;
        }
        if self
            .offer_closed
            .as_deref()
            .is_some_and(|closed| closed != self.composer.text())
        {
            self.offer_closed = None;
        }
        if opens_editor(key) && self.holds_keys() {
            return self.editor_unavailable();
        }
        if cycles_mode(key) && !self.overlay_is_up() {
            return self.cycle_mode();
        }
        if let Some(Overlay::Jobs(view)) = self.mode.overlay_mut() {
            match view.key(key, &self.jobs, self.now) {
                JobsStep::Stay(effects) => return effects,
                JobsStep::Close => {
                    self.mode.close_overlay();
                    return Vec::new();
                }
            }
        }
        let screen = (self.cols, self.rows);
        let card_rows = crate::view::plan(self).approval;
        let edit_before = self.editing();
        let (mode, keyed) = mem::take(&mut self.mode).key(
            (key, at),
            &mut self.tree,
            &self.inspect,
            screen,
            card_rows,
            self.palette,
        );
        self.mode = mode;
        match keyed {
            Keyed::Composer => self.composer_key(key),
            Keyed::Effects(effects) => effects,
            Keyed::Edit { prompt } => {
                self.composer.uncover_draft();
                let is_untouched = edit_before.is_some_and(|edit| self.holds_prompt_of(edit));
                let words = self.composer.set_aside();
                if !is_untouched && !words.is_empty() {
                    let aside = &mut self.draft_under_edit;
                    if aside.text.is_empty() {
                        aside.is_an_edit_s = edit_before.is_some();
                    } else {
                        aside.text.push('\n');
                    }
                    aside.text.push_str(&words);
                }
                self.composer.insert_given(&prompt);
                Vec::new()
            }
        }
    }

    fn overlay_is_up(&self) -> bool {
        matches!(
            self.mode.overlay(),
            Some(Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_) | Overlay::Jobs(_))
        )
    }

    pub(super) fn open_inspect(&mut self) -> Vec<Effect> {
        self.open_overlay(Overlay::Inspect(InspectView::default()))
    }

    fn thought_all(&mut self) -> Vec<Effect> {
        if self.thought_hint().is_some() {
            self.thought_all = !self.thought_all;
            return Vec::new();
        }
        match InspectView::at_last_thought(&self.inspect) {
            Some(view) => self.open_overlay(Overlay::Inspect(view)),
            None => vec![Effect::Bell],
        }
    }

    pub(crate) fn thought_hint(&self) -> Option<&'static str> {
        if self.thought_all {
            return Some("fold");
        }
        if self.show.thinking() != Thinking::Full {
            return None;
        }
        let reasoning = self.mode.run().and_then(|run| run.reasoning.as_ref())?;
        let rows = thought_rows(reasoning.full(), self.cols, self.palette).len();
        (rows > thought_room(self.rows)).then_some("all")
    }

    fn cycle_mode(&mut self) -> Vec<Effect> {
        match self.shown_mode {
            ModeShown::Is(_) => vec![Effect::CycleMode],
            ModeShown::Hidden => vec![Effect::Bell],
        }
    }

    fn composer_key(&mut self, key: Key) -> Vec<Effect> {
        if self.composer.is_searching() {
            return self.search_key(key);
        }
        if self.quits(key) {
            return vec![Effect::Quit];
        }
        if let Some(effects) = self.menu_key(key) {
            return effects;
        }
        if let Some(effects) = self.mention_key(key) {
            return effects;
        }
        if let Some(effects) = self.slash_popup_key(key) {
            return effects;
        }
        if opens_editor(key) {
            return vec![self.lend()];
        }
        let ctrl = key.mods.ctrl;
        match key.code {
            KeyCode::Char('c') if ctrl => return self.ctrl_c(),
            KeyCode::Char('?')
                if !ctrl
                    && !key.mods.alt
                    && self.composer.is_empty()
                    && self.menu.is_none()
                    && matches!(
                        self.mode,
                        Mode::Idle {
                            compose: Compose::Message { .. },
                            ..
                        }
                    ) =>
            {
                return self.key_help();
            }
            KeyCode::Char('e') if ctrl && !key.mods.alt && self.composer.is_empty() => {
                return self.thought_all();
            }
            KeyCode::Char('b') if ctrl && !key.mods.alt && self.shell_running() => {
                return vec![Effect::Background];
            }
            KeyCode::Char('t') if ctrl => {
                return match self.open_tree() {
                    Opened::Open => Vec::new(),
                    Opened::Refused => vec![Effect::Bell],
                };
            }
            KeyCode::Char('o') if ctrl => {
                return vec![self.sessions_ask().unwrap_or(Effect::Bell)];
            }
            KeyCode::Char('y') if ctrl => return self.copy(),
            KeyCode::Char('x') if ctrl && !key.mods.alt => return self.open_inspect(),
            KeyCode::Char('r') if ctrl && !key.mods.alt => return self.begin_search(),
            KeyCode::Tab if !key.mods.shift && !key.mods.alt && !ctrl => {
                if self.complete() {
                    return Vec::new();
                }
            }
            KeyCode::Esc => match &mut self.mode {
                Mode::Running(run) => {
                    run.interrupt();
                    return vec![Effect::Interrupt];
                }
                Mode::Idle {
                    compose: Compose::Branch(_),
                    ..
                } => {
                    self.cancel_edit();
                    return Vec::new();
                }
                Mode::Idle {
                    compose: Compose::Message { .. },
                    ..
                } => {
                    if self.dismiss_menu() {
                        return Vec::new();
                    }
                }
            },
            KeyCode::Up if self.composer.is_empty() => {
                let taken = match &mut self.mode {
                    Mode::Running(run) => run.queued.pop().map(|waiting| waiting.line),
                    Mode::Idle { .. } => None,
                };
                if let Some(line) = taken {
                    self.put_queued_back(&line, &line.typed());
                    return Vec::new();
                }
            }
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => {}
        }
        match self.composer.on_key(key, self.cols) {
            Outcome::SubmitRequested => {
                self.slash_pick.reset();
                self.submit()
            }
            Outcome::Ignored if key.code == KeyCode::Up => {
                self.earlier = self.earlier.asked();
                Vec::new()
            }
            Outcome::Edited => {
                self.slash_pick.reset();
                Vec::new()
            }
            Outcome::Ignored => Vec::new(),
        }
    }

    fn editor_unavailable(&mut self) -> Vec<Effect> {
        let (what, next) = match self.mode.overlay() {
            Some(Overlay::Tree) => (
                "the tree is open",
                "close it with esc, then press ctrl+g in the composer",
            ),
            Some(Overlay::Sessions(_)) => (
                "the session list is open",
                "close it with esc, then press ctrl+g in the composer",
            ),
            Some(Overlay::Inspect(_)) => (
                "the inspector is open",
                "close it with esc, then press ctrl+g in the composer",
            ),
            Some(Overlay::Jobs(_)) => (
                "the job list is open",
                "close it with esc, then press ctrl+g in the composer",
            ),
            Some(Overlay::Closed) | None => (
                "a tool call is waiting for your answer",
                "answer it, then press ctrl+g in the composer",
            ),
        };
        let rows = refusal_rows(
            &format!("the editor does not open while {what} (edit_unavailable)"),
            next,
            self.cols,
            self.palette,
        );
        self.put_notice(rows);
        Vec::new()
    }

    fn lend(&mut self) -> Effect {
        let text = self.composer.text().to_owned();
        self.rest = Rest::Idle;
        self.lent = Lent::lend(&text);
        Effect::OpenEditor { text }
    }

    pub(super) fn lend_empty(&mut self) -> Effect {
        self.rest = Rest::Idle;
        self.lent = Lent::lend("");
        Effect::OpenEditor {
            text: String::new(),
        }
    }

    fn edited(&mut self, edited: Edited) {
        let now = self.now;
        let (text, kept) = match edited {
            Edited::Text { text } => (Some(text), None),
            Edited::Unchanged => (None, None),
            Edited::Kept { reason, next_step } => (None, Some((reason, next_step))),
        };
        match mem::take(&mut self.lent).take_back(self.composer.text(), text) {
            Put::Stray => return,
            Put::Replace(text) => {
                self.composer.write_over(&text);
            }
            Put::After(text) => {
                let held = self.composer.text().to_owned();
                self.composer.write_over(&format!("{held}\n{text}"));
            }
            Put::Keep => {}
        }
        self.mode.rearm(now);
        self.window = Window::Seen;
        if let Some((reason, next_step)) = kept {
            let rows = refusal_rows(&reason, &next_step, self.cols, self.palette);
            self.put_notice(rows);
        }
    }

    fn notice(&mut self, notice: Notice) -> Option<Effect> {
        let (window, rings) = self.window.notice(notice);
        self.window = window;
        rings.then_some(Effect::Notice(notice))
    }

    fn copy(&mut self) -> Vec<Effect> {
        let text = match &self.mode {
            Mode::Running(run) => run.answer.clone(),
            Mode::Idle { .. } => self.last_answer.clone(),
        };
        if text.is_empty() {
            let row = copied_row(None, self.cols, self.palette);
            self.put_notice(vec![row]);
            vec![Effect::Bell]
        } else {
            let row = copied_row(Some(text.chars().count()), self.cols, self.palette);
            self.put_notice(vec![row]);
            vec![Effect::Copy { text }]
        }
    }

    fn update(&mut self, msg: Msg, at: Mono) -> Vec<Effect> {
        let is_text_delta = matches!(msg, Msg::Event(UiEvent::TextDelta { .. }));
        let is_key = matches!(msg, Msg::Key(_));
        let may_move_mention =
            !is_text_delta && matches!(msg, Msg::Key(_) | Msg::Paste { .. } | Msg::Event(_));
        let mut effects = match msg {
            Msg::Event(event) => self.on_event(event),
            Msg::Key(key) => {
                self.above = 0;
                self.on_key(key, at)
            }
            Msg::Paste { text } => {
                self.quit_armed = None;
                if self.lent.is_out() {
                    Vec::new()
                } else if self.holds_keys() || self.composer.is_searching() {
                    vec![Effect::Bell]
                } else {
                    self.composer.insert(&text);
                    self.slash_pick.reset();
                    Vec::new()
                }
            }
            Msg::Resize { cols, rows } => {
                let rows = rows.max(1);
                self.held = self
                    .held
                    .saturating_add(rows.saturating_sub(self.rows))
                    .min(rows);
                self.cols = cols.max(1);
                self.rows = rows;
                Vec::new()
            }
            Msg::Tick { at } => {
                let mut effects = match self.tick(at) {
                    Ticked::Changed => vec![Effect::Redraw],
                    Ticked::Same => Vec::new(),
                };
                for due in self.due() {
                    if !effects.contains(&due) {
                        effects.push(due);
                    }
                }
                effects
            }
            Msg::Focus { focused } => {
                self.window = self.window.focus(focused);
                Vec::new()
            }
        };
        // WHY: an open menu has the keys only over an empty composer, and an Enter meant for one that a row closed must not send.
        if is_key && self.menu.is_none() {
            self.composer.show_due();
        }
        if may_move_mention {
            effects.extend(self.follow_mention());
        }
        if !is_text_delta {
            self.settle_stream();
        }
        self.note_work();
        effects
    }

    pub(crate) fn is_editing(&self) -> bool {
        matches!(
            self.mode,
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            }
        )
    }

    fn edit_text_becomes_a_draft(&mut self) {
        self.composer.own_given();
        if !self.draft_under_edit.text.is_empty() {
            self.return_draft_under_edit();
            return;
        }
        let message = self.composer.text().to_owned();
        let written = slash::escaped_with(&message, &self.skills);
        if written != message {
            self.composer.write_over(&written);
        }
    }
}

fn tool_outcome_label(outcome: &ToolOutcome) -> String {
    match outcome {
        ToolOutcome::Done {
            exit: None | Some(0),
        } => "ok".to_owned(),
        ToolOutcome::Done { exit: Some(code) } => format!("exit {code}"),
        ToolOutcome::Failed { name } => crate::cards::failed_words(name),
        ToolOutcome::Rejected => "rejected".to_owned(),
        ToolOutcome::DeniedByRule => "denied by rule".to_owned(),
        ToolOutcome::DeniedByHook { hook, reason } => {
            crate::cards::denied_by_hook_words(hook, reason.as_deref())
        }
        ToolOutcome::PlanMode => "plan mode".to_owned(),
        ToolOutcome::NeedsApproval => "needs approval".to_owned(),
        ToolOutcome::Frozen => "frozen".to_owned(),
        ToolOutcome::Cancelled => "cancelled".to_owned(),
        ToolOutcome::Interrupted => "interrupted".to_owned(),
        ToolOutcome::NotRun => "not run".to_owned(),
    }
}

fn shell_end_label(end: ShellEnd) -> String {
    match end {
        ShellEnd::Exited { code } => format!("exit {code}"),
        ShellEnd::Signaled { signal } => format!("signal {signal}"),
        ShellEnd::TimedOut { after_ms } => format!("timed out after {after_ms}ms"),
        ShellEnd::Cancelled => "cancelled".to_owned(),
    }
}

pub fn reduce(state: &mut State, msg: Msg) -> Vec<Effect> {
    let at = state.now;
    state.update(msg, at)
}

pub fn reduce_at(state: &mut State, msg: Msg, at: Mono) -> Vec<Effect> {
    state.update(msg, at)
}

pub fn commit(state: &mut State) -> Vec<Line> {
    state.settle_stream();
    let lines = std::mem::take(&mut state.pending);
    let taken = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    state.held = state
        .held
        .saturating_sub(taken)
        .max(needed(state))
        .min(state.rows);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;
    use crate::event::{
        Ask, LeftOut, MoveKind, NodeId, Price, RetryWhy, SessionCard, SessionId, TreeNode,
        TreeSnapshot, WaitKind,
    };
    use crate::msg::{Decision, Mods};
    use crate::testutil::Lcg;
    use crate::view::{LIVE_THOUGHT_MIN_ROWS, view};

    fn queued(s: &State) -> Vec<String> {
        s.mode.run().map_or_else(Vec::new, |run| {
            run.queued
                .iter()
                .map(|waiting| waiting.line.typed())
                .collect()
        })
    }

    fn editing(s: &State) -> Option<Editing> {
        match &s.mode {
            Mode::Idle {
                compose: Compose::Branch(editing),
                ..
            } => Some(*editing),
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            }
            | Mode::Running(_) => None,
        }
    }

    fn card(s: &State) -> Option<(&Approval, CardView)> {
        s.mode.run().and_then(Run::card)
    }

    fn waiting(s: &State) -> Option<&WaitKind> {
        match &s.mode.run()?.activity {
            Activity::Free {
                stage: Stage::Waiting { kind, .. },
                ..
            } => Some(kind),
            Activity::Free {
                stage: Stage::Working | Stage::Stopping,
                ..
            }
            | Activity::Deciding { .. } => None,
        }
    }

    fn ember(s: &State) -> Option<Ember> {
        s.mode.run().map(|run| run.ember(&s.stream, s.doing_row()))
    }

    fn inline(s: &State) -> bool {
        match s.mode.overlay() {
            Some(Overlay::Closed) => true,
            Some(Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_) | Overlay::Jobs(_)) => {
                false
            }
            None => card(s).is_some_and(|(_, view)| view == CardView::Inline),
        }
    }

    pub(super) fn state(cols: u16, rows: u16) -> State {
        State::new(Config {
            cols,
            rows,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Full,
            keys: Keys::Disambiguated,
        })
    }

    fn metered(cols: u16, rows: u16) -> State {
        let mut s = state(cols, rows);
        ask_meter(&mut s);
        s
    }

    fn ask_meter(s: &mut State) {
        let show = s.show.set(ShowKey::Meter, "true").unwrap_or_default();
        event(s, UiEvent::ShowIs { show });
    }

    pub(super) fn event(state: &mut State, event: UiEvent) -> Vec<Effect> {
        reduce(state, Msg::Event(event))
    }

    pub(super) fn type_text(state: &mut State, text: &str) {
        for c in text.chars() {
            reduce(state, Msg::Key(Key::char(c)));
        }
    }

    pub(super) fn enter(state: &mut State) -> Vec<Effect> {
        reduce(state, Msg::Key(Key::plain(KeyCode::Enter)))
    }

    fn at(state: &mut State, ms: u64) {
        reduce(state, Msg::Tick { at: Mono(ms) });
    }

    pub(super) fn screen(state: &State) -> (Vec<String>, crate::present::Frame) {
        let mut buf = Buffer::new(1, 1);
        let frame = view(state, &mut buf);
        ((0..frame.rows).map(|y| buf.row_text(y)).collect(), frame)
    }

    pub(super) fn drawn(state: &State) -> Vec<Vec<crate::buffer::Cell>> {
        let mut buf = Buffer::new(1, 1);
        let frame = view(state, &mut buf);
        (0..frame.rows).map(|y| buf.row(y).to_vec()).collect()
    }

    fn composer_row(rows: &[String]) -> usize {
        rows.iter()
            .rposition(|row| row.starts_with('›'))
            .unwrap_or(rows.len())
    }

    pub(super) fn committed(state: &mut State) -> Vec<String> {
        commit(state).iter().map(Line::plain).collect()
    }

    pub(super) fn delta(text: &str) -> UiEvent {
        UiEvent::TextDelta {
            text: text.to_owned(),
        }
    }

    #[test]
    fn the_text_of_a_cut_answer_and_of_the_turn_that_goes_on_from_it_are_both_in_the_transcript_in_order()
     {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        event(&mut s, UiEvent::TurnStarted);
        event(&mut s, delta("first half, cut here "));
        event(&mut s, UiEvent::TurnStarted);
        event(&mut s, delta("and the second half."));
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        let shown = committed(&mut s).join("\n");
        let first = shown.find("first half, cut here");
        let second = shown.find("and the second half.");
        assert!(
            matches!((first, second), (Some(a), Some(b)) if a < b),
            "both pieces are in the transcript, the cut one first: {shown:?}"
        );
    }

    #[test]
    fn a_recorded_tick_that_changed_what_the_view_shows_asks_for_a_frame_and_one_that_did_not_asks_for_nothing()
     {
        let mut s = state(60, 12);
        assert_eq!(
            reduce(&mut s, Msg::Tick { at: Mono(80) }),
            Vec::<Effect>::new(),
            "nothing moves in a UI that has only been opened: nothing to draw"
        );
        type_text(&mut s, "q");
        enter(&mut s);
        event(&mut s, delta("Hi."));
        event(
            &mut s,
            UiEvent::Usage {
                reused: Some(Tokens(8_800)),
                reread: Some(Tokens(1_200)),
                verdict: None,
            },
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert!(
            s.tick_interval().is_some(),
            "the turn's words wait out their ticks: the clock is asked for"
        );
        assert_eq!(
            reduce(&mut s, Msg::Tick { at: Mono(10_000) }),
            [Effect::Redraw],
            "the tick that ends the movements asks for the frame that shows their end"
        );
        assert_eq!(
            s.tick_interval(),
            None,
            "and after it the clock is not asked for"
        );
        assert_eq!(
            reduce(&mut s, Msg::Tick { at: Mono(10_080) }),
            Vec::<Effect>::new(),
            "a tick after it changes nothing the view shows"
        );
    }

    #[test]
    fn the_blank_row_that_ends_a_turn_is_there_whichever_frame_each_of_its_events_arrived_in() {
        let tool_started = UiEvent::ToolStarted {
            id: 1,
            name: "shell".to_owned(),
            command: Some("ls".to_owned()),
        };
        let tool_finished = UiEvent::ToolFinished {
            id: 1,
            outcome: ToolOutcome::Done { exit: Some(0) },
            took_ms: None,
            images: Vec::new(),
            reason: Reason::Unsaid,
            change: None,
            read: None,
        };
        let ended = UiEvent::TurnEnded { stop: Stop::Done };
        for (what, answered, tool) in [
            ("a tool", false, true),
            ("a tool after an answer", true, true),
            ("an answer", true, false),
        ] {
            let rows = |frames: bool| {
                let mut s = state(60, 12);
                type_text(&mut s, "q");
                enter(&mut s);
                let mut all = committed(&mut s);
                let frame = |s: &mut State, all: &mut Vec<String>, e: UiEvent| {
                    event(s, e);
                    if frames {
                        all.extend(committed(s));
                    }
                };
                if answered {
                    frame(&mut s, &mut all, delta("Hi."));
                    frame(
                        &mut s,
                        &mut all,
                        UiEvent::Usage {
                            reused: Some(Tokens(8_800)),
                            reread: Some(Tokens(1_200)),
                            verdict: None,
                        },
                    );
                    frame(&mut s, &mut all, ended.clone());
                    frame(&mut s, &mut all, UiEvent::TurnStarted);
                }
                if tool {
                    frame(&mut s, &mut all, tool_started.clone());
                    frame(&mut s, &mut all, tool_finished.clone());
                }
                frame(&mut s, &mut all, ended.clone());
                all.extend(committed(&mut s));
                all
            };
            let (one_frame, many_frames) = (rows(false), rows(true));
            assert_eq!(
                many_frames, one_frame,
                "{what}: the transcript is the same whichever frame each event arrived in"
            );
            let tail: Vec<&str> = one_frame.iter().rev().take(2).map(String::as_str).collect();
            assert_eq!(
                tail.first().copied(),
                Some(""),
                "{what}: the turn ends with a blank row: {one_frame:?}"
            );
            assert_ne!(
                tail.get(1).copied(),
                Some(""),
                "{what}: and with only one: {one_frame:?}"
            );
        }
    }

    #[test]
    fn a_closed_block_leaves_for_the_scrollback_and_the_open_one_stays_in_the_tail() {
        let mut s = state(40, 12);
        event(&mut s, delta("first paragraph\n\nsecond par"));
        assert_eq!(
            committed(&mut s),
            ["first paragraph"],
            "the block that ended is final"
        );
        let (rows, _) = screen(&s);
        assert_eq!(
            &rows[..2],
            ["", "second par▍"],
            "the open block is the top of the live region, after the blank row that will separate it in the scrollback, with the streaming cursor at its end"
        );
        event(&mut s, delta("agraph"));
        assert!(
            committed(&mut s).is_empty(),
            "more text in the open block commits nothing"
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert_eq!(
            committed(&mut s),
            ["", "second paragraph", ""],
            "the end of the turn commits the rest, then a blank row"
        );
    }

    #[test]
    fn typing_korean_puts_the_cursor_after_the_wide_characters() {
        let mut s = state(40, 12);
        type_text(&mut s, "한글a");
        let (rows, frame) = screen(&s);
        let row = composer_row(&rows);
        assert_eq!(
            rows.get(row).map(String::as_str),
            Some("› 한글a"),
            "the composer holds the text"
        );
        assert_eq!(
            frame.cursor,
            Some((2 + 4 + 1, u16::try_from(row).unwrap())),
            "two syllables and a letter put the cursor at column 7 of the composer's row"
        );
    }

    #[test]
    fn a_paste_is_one_edit_and_never_a_send() {
        let mut s = state(40, 12);
        let effects = reduce(
            &mut s,
            Msg::Paste {
                text: "line one\nline two\r\nline three".to_owned(),
            },
        );
        assert!(
            effects.is_empty(),
            "a paste has no effect on the outside: even with newlines it does not send"
        );
        let (rows, frame) = screen(&s);
        let first = composer_row(&rows);
        assert_eq!(
            &rows[first..first + 3],
            ["› line one", "  line two", "  line three"],
            "three rows of composer"
        );
        assert_eq!(
            frame.cursor,
            Some((2 + 10, u16::try_from(first + 2).unwrap())),
            "the cursor is at the end of the pasted text"
        );
    }

    #[test]
    fn submit_echoes_the_prompt_and_starts_a_turn() {
        let mut s = state(40, 12);
        type_text(&mut s, "fix it");
        let effects = enter(&mut s);
        assert_eq!(
            effects,
            [Effect::Submit {
                text: "fix it".to_owned()
            }],
            "enter sends the text"
        );
        assert_eq!(
            committed(&mut s),
            ["› fix it", ""],
            "the prompt is echoed into the scrollback, then a blank row"
        );
        assert!(
            s.is_running(),
            "a turn is running as soon as the text is sent"
        );
        type_text(&mut s, "more");
        assert_eq!(
            enter(&mut s),
            [],
            "enter while a turn runs does not send yet, and does not ring"
        );
        let (rows, _) = screen(&s);
        let at = composer_row(&rows);
        assert_eq!(
            rows.get(at).map(String::as_str),
            Some("›"),
            "the composer is free for the next message"
        );
        assert_eq!(
            rows.get(at + 1).map(String::as_str),
            Some("  ↳ more · queued"),
            "the queued message is in view under the composer, its note shortened to fit: {rows:?}"
        );
        event(&mut s, delta("ok\n\n"));
        assert_eq!(
            reduce(&mut s, Msg::Event(UiEvent::TurnEnded { stop: Stop::Done })),
            [Effect::Submit {
                text: "more".to_owned()
            }],
            "the turn's end sends it, as Enter would have"
        );
        assert!(s.is_running(), "and its turn runs");
        assert!(queued(&s).is_empty(), "the queue is drained");
        assert!(
            committed(&mut s).iter().any(|l| l == "› more"),
            "it is echoed like a typed message"
        );
    }

    #[test]
    fn an_earlier_turn_is_not_edited_while_a_turn_runs() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        type_text(&mut s, "go");
        enter(&mut s);
        type_text(&mut s, "next");
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::char('e'))),
            [],
            "e does nothing"
        );
        assert!(
            editing(&s).is_none(),
            "a branch starts from a finished turn, so what is queued during a run is always a plain message"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r == "› next"),
            "and the draft typed during the run is as it was: {rows:?}"
        );
    }

    #[test]
    fn a_queued_message_can_be_taken_back_and_a_refusal_returns_it() {
        let mut s = state(60, 12);
        type_text(&mut s, "first");
        enter(&mut s);
        type_text(&mut s, "second");
        enter(&mut s);
        type_text(&mut s, "third");
        enter(&mut s);
        assert_eq!(queued(&s), ["second", "third"], "both are queued, in order");
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        assert_eq!(queued(&s), ["second"], "up takes the last one back");
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.get(composer_row(&rows)).map(String::as_str),
            Some("› third"),
            "to edit in the composer"
        );
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "engine stopped".to_owned(),
                next_step: "restart it".to_owned(),
            },
        );
        assert!(queued(&s).is_empty(), "nothing is sent into a refusal");
        let (rows, _) = screen(&s);
        let at = composer_row(&rows);
        assert_eq!(
            rows.get(at..at + 2),
            Some(&["› second".to_owned(), "  third".to_owned()][..]),
            "the queue and the draft come back to the composer, in order: {rows:?}"
        );
    }

    #[test]
    fn escape_and_control_c_interrupt_a_running_turn_and_leave_an_idle_one() {
        let mut s = state(40, 12);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            Vec::<Effect>::new(),
            "control-c with nothing typed and nothing running asks for a second press"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            [Effect::Quit],
            "and the second press within the second leaves"
        );
        type_text(&mut s, "draft");
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            Vec::<Effect>::new(),
            "control-c with text typed clears it and does not leave"
        );
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.get(composer_row(&rows)).map(String::as_str),
            Some("›"),
            "the draft is gone (rows carry no trailing blanks)"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc))),
            Vec::<Effect>::new(),
            "escape on an idle screen does nothing"
        );
        type_text(&mut s, "go");
        enter(&mut s);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc))),
            [Effect::Interrupt],
            "escape asks the harness to stop the running turn"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            [Effect::Interrupt],
            "so does control-c, which does not leave while a turn runs"
        );
    }

    #[test]
    fn a_dropped_half_answer_stays_apart_from_the_whole_one_and_is_not_copied() {
        let mut s = state(80, 24);
        type_text(&mut s, "go");
        enter(&mut s);
        for piece in ["Before the call.", "FIRST half\n\nSECOND 반쪽 "] {
            event(&mut s, UiEvent::TextDelta { text: piece.into() });
        }
        event(
            &mut s,
            UiEvent::TextDropped {
                bytes: "FIRST half\n\nSECOND 반쪽 ".len(),
            },
        );
        event(
            &mut s,
            UiEvent::TextDelta {
                text: "WHOLE answer.".into(),
            },
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert_eq!(s.last_answer, "Before the call.WHOLE answer.");
        let shown = committed(&mut s).join("\n");
        let row = |text: &str| shown.find(text);
        let (half, said, whole) = (row("SECOND"), row(TEXT_DROPPED), row("WHOLE"));
        assert!(
            half.is_some() && half < said && said < whole,
            "the half, the row that says so, then the whole: {shown:?}"
        );
    }

    #[test]
    fn a_retry_wait_is_one_row_that_says_why_which_retry_and_in_how_long() {
        let mut s = state(80, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        at(&mut s, 2_400);
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::Retry {
                    attempt: 2,
                    of: 5,
                    after_ms: 4_000,
                    why: RetryWhy::RateLimited,
                },
                since: Mono(0),
            },
        );
        let (rows, _) = screen(&s);
        // RE-PIN(2026-12-12): The row starts with Gleed's eyes and a space, where it started with the ember's glyph and
        // a space; 2 400 ms is the clock's 30th tick, the wink's fourth frame (30 / 4 leaves 7, and 7 leaves 3 of 4).
        // FAIL-first: red against the old lead (`∙ waiting: rate limited · retry 2 of 5 in 4s (2s) ───`).
        assert!(
            rows.iter()
                .any(|r| r.starts_with("▗╺ waiting: rate limited · retry 2 of 5 in 4s (2s) ───")),
            "the row the person reads while the run waits, behind Gleed's eyes: {rows:?}"
        );
    }

    #[test]
    fn waits_and_refusals_use_one_grammar() {
        let mut s = state(80, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        at(&mut s, 6_400);
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::Engine {
                    reread: Tokens(14_000),
                },
                since: Mono(0),
            },
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.starts_with("▗▗ waiting: engine reloading 14k tokens (6s) ───")),
            "wait line, inset in the status rule behind Gleed's eyes and a space (6 400 ms is the clock's 80th tick, the wink's first frame): {rows:?}"
        );
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "context_full".to_owned(),
                next_step: "branch earlier or compact".to_owned(),
            },
        );
        assert!(!s.is_running(), "a refusal ends the turn");
        assert!(
            committed(&mut s)
                .iter()
                .any(|l| l == "refused: context_full — branch earlier or compact"),
            "and is written into the transcript in its grammar, where the person is already looking"
        );
        let (rows, _) = screen(&s);
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("working") || r.contains("waiting")),
            "the status line stops saying the turn is running: {rows:?}"
        );
    }

    #[test]
    fn a_text_is_left_unsent_when_it_was_typed_and_not_when_it_was_only_recalled() {
        let mut s = state(60, 12);
        assert!(!s.leave(), "nothing was typed");
        type_text(&mut s, "first");
        enter(&mut s);
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        assert_eq!(s.composer.text(), "first");
        assert!(!s.leave(), "a recalled prompt is in the history");
        assert_eq!(s.composer.text(), "first", "and stays on the screen");
        type_text(&mut s, " more");
        assert!(s.leave(), "a recalled prompt with new words");
        let mut s = state(60, 12);
        type_text(&mut s, " ");
        assert!(!s.leave(), "a blank is nothing to send");
        type_text(&mut s, "draft");
        reduce(&mut s, Msg::Key(Key::ctrl('x')));
        assert!(s.leave(), "a draft under a view");
        assert!(!s.holds_keys(), "the view is closed, so the draft is drawn");
    }

    #[test]
    fn the_draft_under_a_recalled_prompt_comes_back_with_the_queue() {
        let mut s = state(60, 12);
        type_text(&mut s, "one");
        enter(&mut s);
        type_text(&mut s, "two");
        enter(&mut s);
        type_text(&mut s, "draft");
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        assert_ne!(s.composer.text(), "draft", "a prompt stands over the draft");
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        event(
            &mut s,
            UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            },
        );
        assert_eq!(s.composer.text(), "two\ndraft");
    }

    #[test]
    fn an_edit_is_left_unsent_once_its_words_differ_from_the_prompt() {
        let mut s = state(60, 12);
        let mut tree = tree_with_prompts();
        for node in &mut tree.nodes {
            if let Some(prompt) = &mut node.prompt {
                prompt.push_str("\ta\r\ncafe\u{301}");
            }
        }
        event(&mut s, UiEvent::TreeChanged { tree });
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert!(s.is_editing(), "the prompt is in the composer");
        assert!(s.composer.text().contains("caf\u{e9}"), "and composed");
        assert!(!s.leave(), "the prompt as it was sent");
        type_text(&mut s, " more");
        assert!(s.leave(), "new words");
    }

    #[test]
    fn a_draft_stands_aside_for_an_edit_and_comes_back_when_it_ends() {
        let editing = || {
            let mut s = state(60, 12);
            event(
                &mut s,
                UiEvent::TreeChanged {
                    tree: tree_with_prompts(),
                },
            );
            type_text(&mut s, "draft");
            reduce(&mut s, Msg::Key(Key::ctrl('t')));
            reduce(&mut s, Msg::Key(Key::char('e')));
            assert!(s.is_editing() && !s.composer.text().contains("draft"));
            s
        };
        let mut given_up = editing();
        reduce(&mut given_up, Msg::Key(Key::plain(KeyCode::Esc)));
        assert_eq!(given_up.composer.text(), "draft", "the edit given up");
        let mut sent = editing();
        enter(&mut sent);
        assert_eq!(sent.composer.text(), "draft", "the edit sent");
        let mut left = editing();
        assert!(left.leave(), "the draft was not sent");
        assert_eq!(left.composer.text(), "draft", "the chat ended");
        assert!(!left.is_editing(), "and it does not stand as the edit");
        let mut opened = editing();
        opened.forget_session();
        assert_eq!(
            opened.composer.text(),
            "draft",
            "another session: the old prompt is not joined to it"
        );
        let mut again = editing();
        type_text(&mut again, " more");
        reduce(&mut again, Msg::Key(Key::ctrl('t')));
        reduce(&mut again, Msg::Key(Key::char('e')));
        reduce(&mut again, Msg::Key(Key::plain(KeyCode::Esc)));
        let text = again.composer.text();
        assert!(
            text.starts_with("draft\n") && text.ends_with(" more"),
            "the words of the first edit stand aside too: {text:?}"
        );
        let mut covered = editing();
        type_text(&mut covered, " more");
        covered.composer.preload(vec!["older".to_owned()]);
        reduce(&mut covered, Msg::Key(Key::plain(KeyCode::Up)));
        assert_eq!(covered.composer.text(), "older");
        covered.forget_session();
        let text = covered.composer.text();
        assert!(
            text.ends_with(" more\ndraft"),
            "the words under a recalled prompt: {text:?}"
        );
        let mut command = state(60, 12);
        event(
            &mut command,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut command, Msg::Key(Key::ctrl('t')));
        reduce(&mut command, Msg::Key(Key::char('e')));
        command.composer.clear();
        type_text(&mut command, "/compact");
        reduce(&mut command, Msg::Key(Key::ctrl('t')));
        reduce(&mut command, Msg::Key(Key::char('e')));
        reduce(&mut command, Msg::Key(Key::plain(KeyCode::Esc)));
        assert_eq!(
            command.composer.text(),
            "//compact",
            "a message of an edit comes back as a message"
        );
        let mut joined = editing();
        joined.composer.clear();
        type_text(&mut joined, "/compact");
        reduce(&mut joined, Msg::Key(Key::ctrl('t')));
        reduce(&mut joined, Msg::Key(Key::char('e')));
        reduce(&mut joined, Msg::Key(Key::plain(KeyCode::Esc)));
        assert_eq!(joined.composer.text(), "draft\n/compact", "sent as written");
        let mut ahead = editing();
        ahead.composer.clear();
        type_text(&mut ahead, "/compact");
        ahead.forget_session();
        assert_eq!(ahead.composer.text(), "/compact\ndraft", "sent as written");
        let mut undone = editing();
        for _ in 0..4 {
            reduce(&mut undone, Msg::Key(Key::ctrl('z')));
        }
        assert!(
            !undone.composer.text().contains("draft"),
            "an undo does not bring a second copy"
        );
    }

    #[test]
    fn a_paste_on_a_card_rings_the_bell_and_is_not_taken() {
        let mut s = state(60, 12);
        type_text(&mut s, "run");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 7,
                tool: "shell".to_owned(),
                ask: Ask::Command {
                    command: "cargo test".to_owned(),
                    folder: None,
                },
                always: None,
                guard: None,
            },
        );
        let pasted = reduce(
            &mut s,
            Msg::Paste {
                text: "more".to_owned(),
            },
        );
        assert_eq!(pasted, [Effect::Bell]);
        assert!(!s.leave());
    }

    #[test]
    fn a_card_too_small_to_name_what_it_asks_about_takes_no_always() {
        let asked = |cols, rows| {
            let mut s = state(cols, rows);
            type_text(&mut s, "run");
            enter(&mut s);
            event(
                &mut s,
                UiEvent::ApprovalRequested {
                    id: 7,
                    tool: "mcp__github__create_issue".to_owned(),
                    ask: Ask::Mcp {
                        server: "github".to_owned(),
                        arguments: "{}".to_owned(),
                    },
                    always: Some("any call of this tool".to_owned()),
                    guard: None,
                },
            );
            at(&mut s, crate::approval::ARM_MS);
            s
        };
        let always = |mut s: State| reduce(&mut s, Msg::Key(Key::char('a')));
        assert!(
            always(asked(9, 12)).is_empty(),
            "nothing on it says the tool"
        );
        assert_eq!(
            always(asked(40, 12)).len(),
            1,
            "the card names the tool and what an always covers"
        );
        assert!(
            always(asked(40, 5)).is_empty(),
            "one row has no room for what an always covers"
        );
        let mut walked = asked(9, 12);
        reduce(&mut walked, Msg::Key(Key::plain(KeyCode::Right)));
        assert!(
            !matches!(
                reduce(&mut walked, Msg::Key(Key::plain(KeyCode::Enter))).as_slice(),
                [Effect::Decide {
                    decision: Decision::AllowAlways,
                    ..
                }]
            ),
            "nor can it be walked to"
        );
    }

    fn print_the_cost_of_frames(change: &str, tool: &str, question: Ask) {
        let mut s = state(100, 30);
        type_text(&mut s, "change it");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 7,
                tool: tool.to_owned(),
                ask: question,
                always: None,
                guard: None,
            },
        );
        let mut buf = Buffer::new(1, 1);
        let mut frames = |s: &mut State, name: &str, key: Option<Key>| {
            let mut times: Vec<_> = (0..20)
                .map(|_| {
                    let began = std::time::Instant::now();
                    if let Some(key) = key {
                        reduce(s, Msg::Key(key));
                    }
                    std::hint::black_box(view(s, &mut buf));
                    began.elapsed()
                })
                .collect();
            times.sort_unstable();
            println!("cost {change}, {name}: median {:?} a frame", times[10]);
        };
        frames(&mut s, "card", None);
        at(&mut s, crate::approval::ARM_MS);
        reduce(&mut s, Msg::Key(Key::char('v')));
        frames(&mut s, "whole view, top", None);
        frames(
            &mut s,
            "whole view, a scroll key each",
            Some(Key::plain(KeyCode::Down)),
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::End)));
        frames(&mut s, "whole view, end", None);
    }

    #[test]
    #[ignore = "prints the cost of a card with a large change; run by hand with --release"]
    fn cost_of_a_frame_of_a_large_change() {
        use std::fmt::Write as _;
        let mut diff = String::from("@@ -1,8000 +1,8000 @@\n");
        for at in 0..4000 {
            writeln!(diff, " fn item_{at}(src: &str) -> Result<Vec<u8>, Error> {{\n-    let x = src.len() + {at};\n+    let y = src.len() * {at}; // why").unwrap();
        }
        let path = "src/items.rs".to_owned();
        print_the_cost_of_frames("12,000 rows", "edit", Ask::Diff { path, diff });
    }

    #[test]
    #[ignore = "prints the cost of a card with a change of one long line; run by hand with --release"]
    fn cost_of_a_frame_of_a_change_of_one_long_line() {
        use std::fmt::Write as _;
        for (name, word) in [("one long line", "name"), ("one long line, wide", "이름")] {
            let mut items = String::new();
            for at in 0..22_000 {
                write!(
                    items,
                    "{{\"id\":{at},\"{word}\":\"item {at}\",\"on\":true}},"
                )
                .unwrap();
            }
            let (front, back) = items.split_at(items.find("{\"id\":11000,").unwrap());
            let diff = format!(
                "@@ -1,1 +1,1 @@\n-[{front}{{\"id\":1}},{back}0]\n+[{front}{{\"id\":2}},{back}0]\n"
            );
            let path = "data.json".to_owned();
            print_the_cost_of_frames(name, "edit", Ask::Diff { path, diff });
        }
    }

    #[test]
    #[ignore = "prints the cost of a card with a rewrite of a megabyte; run by hand with --release"]
    fn cost_of_a_frame_of_a_rewrite_indented_by_tabs() {
        use std::fmt::Write as _;
        for (name, end) in [("tabs", ""), ("tabs, one before a comment", "\t// why")] {
            let mut diff = String::from("@@ -1,20000 +1,20000 @@\n");
            for (sign, word) in [('-', "old"), ('+', "new")] {
                for at in 0..20_000 {
                    writeln!(
                        diff,
                        "{sign}\t\tif {word}.item[{at}] != nil && ready(ctx) {{"
                    )
                    .unwrap();
                }
            }
            writeln!(diff, "+\tdone(){end}").unwrap();
            let path = "items.go".to_owned();
            print_the_cost_of_frames(name, "edit", Ask::Diff { path, diff });
        }
    }

    #[test]
    #[ignore = "prints the cost of a card with a very long word; run by hand with --release"]
    fn cost_of_a_frame_of_a_command_of_one_long_word() {
        for (name, word) in [
            ("one word", "x".repeat(1_000_000)),
            ("one wide word", "한".repeat(333_333)),
        ] {
            let folder = None;
            print_the_cost_of_frames(
                name,
                "shell",
                Ask::Command {
                    command: word,
                    folder,
                },
            );
        }
    }

    fn asked_to_run(size: (u16, u16), command: &str, guard: Option<&str>) -> State {
        let mut s = state(size.0, size.1);
        type_text(&mut s, "run");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 7,
                tool: "shell".to_owned(),
                ask: Ask::Command {
                    command: command.to_owned(),
                    folder: Some("~/src/parser".to_owned()),
                },
                always: Some("this exact command".to_owned()),
                guard: guard.map(str::to_owned),
            },
        );
        at(&mut s, crate::approval::ARM_MS);
        s
    }

    fn on_screen(s: &State) -> String {
        let mut buf = Buffer::new(1, 1);
        view(s, &mut buf);
        let rows: Vec<String> = (0..buf.height()).map(|y| buf.row_text(y)).collect();
        rows.join("\n")
    }

    #[test]
    fn a_small_screen_shows_what_else_a_call_does_before_the_command() {
        let stops = "stops the model's jobs first, except kept ones";
        for (rows, guard) in [
            (7, stops.to_owned()),
            (
                6,
                format!("{stops} · hook `guard` asks: read it twice before you say yes"),
            ),
            (6, format!("{stops} · protected: .git")),
        ] {
            let mut s = asked_to_run((40, rows), "cargo test --workspace", Some(&guard));
            let shown = on_screen(&s);
            assert!(shown.contains("stops the model's"), "40x{rows}:\n{shown}");
            assert!(
                shown.contains("v all") || shown.contains("v shows all"),
                "40x{rows}:\n{shown}"
            );
            let sent = reduce(&mut s, Msg::Key(Key::char('a')));
            assert!(sent.is_empty(), "40x{rows}: no always here: {sent:?}");
        }
    }

    #[test]
    fn a_small_whole_view_takes_an_always_only_once_its_words_are_in_view() {
        let long = "cargo build --release && cargo test --workspace --all-targets";
        for (command, rows, reaches) in [("ls", 7, true), ("ls", 5, false), (long, 5, false)] {
            let mut s = asked_to_run((40, rows), command, None);
            reduce(&mut s, Msg::Key(Key::char('v')));
            let mut taken = false;
            for _ in 0..8 {
                let has_words = on_screen(&s).contains("a always allows this exact command");
                let sent = reduce(&mut s, Msg::Key(Key::char('a')));
                assert!(sent.is_empty() || has_words, "{}", on_screen(&s));
                taken |= !sent.is_empty();
                if taken {
                    break;
                }
                reduce(&mut s, Msg::Key(Key::plain(KeyCode::Down)));
            }
            assert_eq!(taken, reaches, "{command} in {rows} rows");
        }
        for key in ['y', 'n'] {
            let mut s = asked_to_run((40, 5), long, None);
            reduce(&mut s, Msg::Key(Key::char('v')));
            assert!(
                !reduce(&mut s, Msg::Key(Key::char(key))).is_empty(),
                "{key}"
            );
        }
    }

    #[test]
    fn a_chord_on_an_armed_card_decides_nothing() {
        let mut s = state(60, 12);
        type_text(&mut s, "run");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 7,
                tool: "shell".to_owned(),
                ask: Ask::Command {
                    command: "cargo test".to_owned(),
                    folder: None,
                },
                always: Some("this exact command".to_owned()),
                guard: None,
            },
        );
        at(&mut s, crate::approval::ARM_MS);
        for letter in ['y', 'a', 'n'] {
            let alt = Key {
                code: KeyCode::Char(letter),
                mods: Mods {
                    shift: false,
                    ctrl: false,
                    alt: true,
                },
            };
            assert!(
                reduce(&mut s, Msg::Key(Key::ctrl(letter))).is_empty()
                    && reduce(&mut s, Msg::Key(alt)).is_empty(),
                "ctrl or alt with {letter} is the composer's chord, not an answer to the card"
            );
        }
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::char('y'))),
            vec![Effect::Decide {
                id: 7,
                decision: Decision::AllowOnce
            }],
            "the card is still up and armed, and the bare letter decides"
        );
    }

    #[test]
    fn an_approval_takes_the_keys_until_it_is_decided() {
        let mut s = state(60, 12);
        type_text(&mut s, "run");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 7,
                tool: "shell".to_owned(),
                ask: Ask::Command {
                    command: "cargo test".to_owned(),
                    folder: None,
                },
                always: Some("this exact command".to_owned()),
                guard: None,
            },
        );
        let (rows, frame) = screen(&s);
        assert!(
            rows.iter().any(|r| r == "│  $ cargo test"),
            "the card is in the region: {rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.starts_with("▐▐ waiting for your answer 0s ───")),
            "and the status line says a decision is awaited (the card above says what), behind the eyes narrowed to slits and a space: {rows:?}"
        );
        assert_eq!(
            frame.cursor, None,
            "the composer has no cursor while a decision is pending"
        );
        assert!(
            reduce(&mut s, Msg::Key(Key::char('x'))).is_empty(),
            "other keys do nothing"
        );
        assert!(
            reduce(&mut s, Msg::Key(Key::char('a'))).is_empty()
                && reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))).is_empty(),
            "a person typing when the card appears does not answer it"
        );
        at(&mut s, crate::approval::ARM_MS - 80);
        assert!(reduce(&mut s, Msg::Key(Key::char('y'))).is_empty());
        at(&mut s, crate::approval::ARM_MS);
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Right)));
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))),
            [Effect::Decide {
                id: 7,
                decision: Decision::AllowAlways
            }],
            "right moves to always and enter takes the selected choice"
        );
        assert!(card(&s).is_none(), "and the card goes away");
        for (step, (key, decision)) in [
            ('y', Decision::AllowOnce),
            ('a', Decision::AllowAlways),
            ('n', Decision::Reject),
        ]
        .into_iter()
        .enumerate()
        {
            let since = 1_000 * (u64::try_from(step).unwrap_or(0) + 1);
            at(&mut s, since);
            event(
                &mut s,
                UiEvent::ApprovalRequested {
                    id: 8,
                    tool: "shell".to_owned(),
                    ask: Ask::Other {
                        summary: "x".to_owned(),
                    },
                    always: Some("x".to_owned()),
                    guard: None,
                },
            );
            at(&mut s, since + crate::approval::ARM_MS);
            assert_eq!(
                reduce(&mut s, Msg::Key(Key::char(key))),
                [Effect::Decide { id: 8, decision }],
                "{key} decides directly"
            );
        }
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 9,
                tool: "shell".to_owned(),
                ask: Ask::Other {
                    summary: "x".to_owned(),
                },
                always: None,
                guard: None,
            },
        );
        at(&mut s, 5_000);
        assert!(
            reduce(&mut s, Msg::Key(Key::char('a'))).is_empty(),
            "a does nothing when the call offers no always"
        );
    }

    #[test]
    fn a_tool_runs_in_the_region_and_finishes_into_the_scrollback() {
        let mut s = state(60, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Running the tests."));
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "shell".to_owned(),
                command: Some("cargo test".to_owned()),
            },
        );
        assert_eq!(
            committed(&mut s),
            ["Running the tests.", ""],
            "text before a tool is final when the tool starts, with a blank row before the card"
        );
        at(&mut s, 3_000);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.ends_with("shell cargo test  3s")),
            "the running tool shows its command and elapsed time: {rows:?}"
        );
        event(
            &mut s,
            UiEvent::ToolFinished {
                id: 1,
                outcome: ToolOutcome::Done { exit: Some(101) },
                took_ms: None,
                images: Vec::new(),
                reason: Reason::Unsaid,
                change: None,
                read: None,
            },
        );
        assert_eq!(
            committed(&mut s),
            ["✗ shell cargo test  exit 101  3s"],
            "a failed tool keeps its exit code"
        );
        event(
            &mut s,
            UiEvent::ToolFinished {
                id: 9,
                outcome: ToolOutcome::Done { exit: None },
                took_ms: None,
                images: Vec::new(),
                reason: Reason::Unsaid,
                change: None,
                read: None,
            },
        );
        assert_eq!(
            committed(&mut s),
            ["? tool #9  not seen starting"],
            "a finish for an unknown call is shown, not dropped"
        );
    }

    const SANDBOX_HINT: &str = "sandbox: commands can write only in the work folder and $TMPDIR";
    const SANDBOX_HINT_SHORTER: &str = "sandbox: commands can write only in the work folder";

    fn finished_rows(
        s: &mut State,
        id: u64,
        name: &str,
        command: &str,
        outcome: ToolOutcome,
        reason: Reason,
    ) -> Vec<String> {
        event(
            s,
            UiEvent::ToolStarted {
                id,
                name: name.to_owned(),
                command: Some(command.to_owned()),
            },
        );
        committed(s);
        event(
            s,
            UiEvent::ToolFinished {
                id,
                outcome,
                took_ms: Some(1_000),
                images: Vec::new(),
                reason,
                change: None,
                read: None,
            },
        );
        committed(s)
    }

    #[test]
    fn a_failed_call_is_followed_by_one_dim_row_that_says_why_and_no_other_end_has_one() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let said = |line: &str| Reason::Said {
            line: line.to_owned(),
        };
        let failed = ToolOutcome::Done { exit: Some(1) };
        assert_eq!(
            finished_rows(
                &mut s,
                1,
                "shell",
                "cp a ~/www/",
                failed.clone(),
                said("cp: cannot stat 'a': No such file or directory")
            ),
            [
                "✗ shell cp a ~/www/  exit 1  1s",
                "  cp: cannot stat 'a': No such file or directory"
            ],
            "a command that exited non-zero: its line, under the name"
        );
        assert_eq!(
            finished_rows(
                &mut s,
                2,
                "shell",
                "cp a ~/www/",
                failed.clone(),
                Reason::Sandbox {
                    short: SANDBOX_HINT.to_owned(),
                    shorter: SANDBOX_HINT_SHORTER.to_owned(),
                }
            ),
            [
                "✗ shell cp a ~/www/  exit 1  1s",
                "  sandbox: commands can write only in the work folder"
            ],
            "a sandbox refusal says the form of its hint that fits: at 60 columns the shorter one"
        );
        assert_eq!(
            finished_rows(
                &mut s,
                3,
                "edit",
                "src/a.rs",
                ToolOutcome::Failed {
                    name: "no_match".to_owned()
                },
                said("the text to replace is not in src/a.rs (no_match)")
            ),
            [
                "! edit src/a.rs  failed  1s",
                "  the text to replace is not in src/a.rs (no_match)"
            ],
            "a tool that failed by name says its first sentence, and the name once"
        );
        assert_eq!(
            finished_rows(
                &mut s,
                4,
                "shell",
                "rm -rf x",
                ToolOutcome::DeniedByRule,
                said("denied_by_rule: rule \"shell(rm *)\" denies this call")
            ),
            [
                "⊘ shell rm -rf x  denied by rule",
                "  denied_by_rule: rule \"shell(rm *)\" denies this call"
            ],
            "a deny rule's refusal names the rule, which its row does not"
        );
        assert_eq!(
            finished_rows(
                &mut s,
                40,
                "shell",
                "echo x > tests/spec.txt",
                ToolOutcome::Frozen,
                said("the command changed tests/spec.txt; it was put back")
            ),
            [
                "⊘ shell echo x > tests/spec.txt  frozen",
                "  the command changed tests/spec.txt; it was put back"
            ],
            "a frozen violation says in one plain-English line what changed and was put back"
        );
        assert_eq!(
            finished_rows(
                &mut s,
                41,
                "write",
                "tests/spec.txt",
                ToolOutcome::Frozen,
                Reason::Unsaid
            ),
            ["⊘ write tests/spec.txt  frozen"],
            "a pre-run frozen refusal with no extra reason stays one row"
        );
        for (id, outcome, why) in [
            (5, failed.clone(), Reason::Unsaid),
            (6, ToolOutcome::Done { exit: Some(0) }, said("stray")),
            (7, ToolOutcome::Done { exit: None }, said("stray")),
            (8, ToolOutcome::Rejected, said("stray")),
            (9, ToolOutcome::PlanMode, said("stray")),
            (10, ToolOutcome::Cancelled, said("stray")),
            (11, ToolOutcome::NotRun, said("stray")),
            (12, ToolOutcome::Interrupted, said("stray")),
            (13, failed, said("   ")),
        ] {
            let rows = finished_rows(&mut s, id, "shell", "ls", outcome.clone(), why);
            assert_eq!(
                rows.len(),
                1,
                "{outcome:?} has its one row and no reason row: {rows:?}"
            );
        }
    }

    #[test]
    fn a_failed_command_shows_its_last_lines_each_cut_at_the_width() {
        let mut s = state(40, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        assert_eq!(
            finished_rows(
                &mut s,
                1,
                "shell",
                "sh test.sh && echo ok",
                ToolOutcome::Done { exit: Some(1) },
                Reason::Said {
                    line: "test empty ... FAILED\n  left: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]\n\ttab\ntest one ... ok"
                        .to_owned(),
                },
            ),
            [
                "✗ shell sh test.sh && echo …  exit 1  1s",
                "  test empty ... FAILED",
                "    left: [1, 2, 3, 4, 5, 6, 7, 8, 9, 1…",
                "      tab",
                "  test one ... ok",
            ]
        );
    }

    #[test]
    fn a_reason_cut_before_its_name_leaves_the_name_in_the_row_above() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let said = |line: &str| Reason::Said {
            line: line.to_owned(),
        };
        assert_eq!(
            finished_rows(
                &mut s,
                30,
                "edit",
                "src/a.rs",
                ToolOutcome::Failed {
                    name: "no_match".to_owned()
                },
                said("the text to replace is nowhere in the whole of the file src/a.rs (no_match)")
            ),
            [
                "! edit src/a.rs  failed: no_match  1s",
                "  the text to replace is nowhere in the whole of the file s…"
            ],
            "where the reason is cut before the name, the row above keeps it"
        );
    }

    #[test]
    fn a_call_that_started_a_job_says_its_number_group_and_log_on_a_dim_row_under_its_card() {
        let mut s = state(72, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let job = Reason::Job {
            line: "[3] running · pid 41022 · logs/shell-3.log".to_owned(),
        };
        assert_eq!(
            finished_rows(
                &mut s,
                1,
                "shell",
                "npm run dev",
                ToolOutcome::Done { exit: Some(0) },
                job.clone()
            ),
            [
                "✓ shell npm run dev  1s",
                "  [3] running · pid 41022 · logs/shell-3.log"
            ],
            "a call that succeeded still says the job it left"
        );
        let rows = finished_rows(
            &mut s,
            2,
            "shell",
            "make & false",
            ToolOutcome::Done { exit: Some(1) },
            job,
        );
        assert_eq!(
            rows.get(1).map(String::as_str),
            Some("  [3] running · pid 41022 · logs/shell-3.log"),
            "and so does one that failed: {rows:?}"
        );
        let mut narrow = state(24, 12);
        type_text(&mut narrow, "q");
        enter(&mut narrow);
        committed(&mut narrow);
        let rows = finished_rows(
            &mut narrow,
            1,
            "shell",
            "npm run dev",
            ToolOutcome::Done { exit: Some(0) },
            Reason::Job {
                line: "[3] running · pid 41022 · logs/shell-3.log".to_owned(),
            },
        );
        assert_eq!(
            rows.get(1).map(String::as_str),
            Some("  [3] running · pid 410…"),
            "a narrow card cuts the row: {rows:?}"
        );
    }

    #[test]
    fn a_reason_row_is_cut_to_a_narrow_width_and_comes_with_the_row_into_the_transcript() {
        let mut s = state(20, 6);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let rows = finished_rows(
            &mut s,
            1,
            "shell",
            "make",
            ToolOutcome::Done { exit: Some(2) },
            Reason::Said {
                line: "make: *** No rule to make target 'all'".to_owned(),
            },
        );
        assert_eq!(
            rows,
            ["✗ shell…  exit 2  1s", "  make: *** No rule…"],
            "the reason row is the width, ellipsis last, and the finished row is as it was"
        );
    }

    #[test]
    fn a_sandbox_reason_row_takes_the_first_form_that_fits_and_cuts_the_shortest_below_that() {
        for (cols, row) in [
            (80, SANDBOX_HINT),
            (64, SANDBOX_HINT_SHORTER),
            (50, "sandbox: commands can write only in the work fo…"),
            (30, "sandbox: commands can write…"),
        ] {
            let mut s = state(cols, 6);
            type_text(&mut s, "q");
            enter(&mut s);
            committed(&mut s);
            let rows = finished_rows(
                &mut s,
                1,
                "shell",
                "cp a ~/",
                ToolOutcome::Done { exit: Some(1) },
                Reason::Sandbox {
                    short: SANDBOX_HINT.to_owned(),
                    shorter: SANDBOX_HINT_SHORTER.to_owned(),
                },
            );
            assert_eq!(
                rows,
                ["✗ shell cp a ~/  exit 1  1s".to_owned(), format!("  {row}")],
                "{cols} columns: the longer form where it fits, else the shorter one where it fits, else the shorter one cut with an ellipsis"
            );
        }
    }

    #[test]
    fn the_inspector_entry_of_a_failed_call_shows_the_reason() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        finished_rows(
            &mut s,
            1,
            "shell",
            "cp a ~/www/",
            ToolOutcome::Done { exit: Some(1) },
            Reason::Said {
                line: "cp: cannot stat 'a'".to_owned(),
            },
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        reduce(&mut s, Msg::Key(Key::ctrl('x')));
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|row| row.contains("reason: cp: cannot stat 'a'")),
            "the entry says the same line: {rows:?}"
        );
    }

    #[test]
    fn reasoning_shows_its_first_line_and_collapses_to_one() {
        let mut s = state(60, 12);
        event(
            &mut s,
            UiEvent::ShowIs {
                show: Show::default().thinking_cycled().thinking_cycled(),
            },
        );
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: "first thought\nsecond thought\nthird thou".to_owned(),
            },
        );
        at(&mut s, 2_000);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.ends_with(" thinking (2s) · ~10 tokens · third thou")),
            "while it runs: how long, about how many tokens, and the line being written: {rows:?}"
        );
        event(&mut s, delta("Answer."));
        assert_eq!(
            committed(&mut s),
            ["· thought for 2s · ~10 tokens: first thought (+2 more)", ""],
            "when the answer starts it collapses to its first line, a blank row above the prose"
        );
    }

    #[test]
    fn a_thought_shown_whole_streams_in_rows_and_folds_to_its_summary_between_the_tool_rows() {
        let mut s = state(40, 30);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: "Look at the failing test first.\nIt calls parse with an empty string.\n\nSo the parser fails before the loop starts."
                    .to_owned(),
            },
        );
        at(&mut s, 3_000);
        let (rows, _) = screen(&s);
        let head = rows
            .iter()
            .position(|row| row.contains("· thinking 3s"))
            .unwrap_or(rows.len());
        assert!(head < rows.len(), "the head row is on screen: {rows:?}");
        assert!(
            rows[head + 1].starts_with("  Look at the failing test")
                && rows[head + 2].starts_with("  It calls parse"),
            "the thought's rows, two cells in, under the head: {:?}",
            &rows[head..(head + 4).min(rows.len())]
        );
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "shell".to_owned(),
                command: Some("cargo test parser".to_owned()),
            },
        );
        let shown = committed(&mut s);
        let thought = shown
            .iter()
            .position(|row| row.contains("· thought for 3s"))
            .unwrap_or(shown.len());
        assert!(
            thought < shown.len()
                && shown[thought].starts_with("· thought for 3s · ~29 tokens: Look at")
                && shown.iter().all(|row| !row.starts_with("  It calls parse")),
            "the thought folds to its one summary row, the rest is in the inspector: {shown:?}"
        );
    }

    #[test]
    fn a_thought_longer_than_its_room_shows_the_line_being_written_and_folds_to_its_summary() {
        let mut s = state(60, 30);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let line = "a line of the thought ";
        let text = line.repeat(40).trim_end().to_owned();
        assert!(
            thought_rows(&text, 60, s.palette).len() > crate::cards::THOUGHT_ROWS,
            "the thought has more rows than its room"
        );
        event(&mut s, UiEvent::ReasoningDelta { text });
        at(&mut s, 1_000);
        let (rows, _) = screen(&s);
        let head = rows
            .iter()
            .position(|row| row.contains("· thinking 1s"))
            .unwrap_or(rows.len());
        let text: Vec<&String> = rows
            .iter()
            .skip(head + 1)
            .take_while(|row| row.starts_with("  ") && !row.trim().is_empty())
            .collect();
        assert!(
            head < rows.len()
                && rows[head].ends_with("ctrl+e all")
                && text.len() == 1
                && text[0].trim().ends_with("the thought"),
            "past its room the thought is one row, the line being written, under a head that names the key: {rows:?}"
        );
        event(&mut s, delta("Answer."));
        let shown = committed(&mut s);
        assert!(
            shown[0].starts_with("· thought for 1s · ~220 tokens: a line of the thought")
                && shown.iter().all(|row| !row.starts_with("  ")),
            "it folds to its one summary row: {shown:?}"
        );
    }

    #[test]
    fn thinking_asks_the_host_for_the_next_value_of_the_cycle() {
        let mut s = state(80, 24);
        for (from, value) in [
            (Show::default(), "off"),
            (Show::default().thinking_cycled(), "line"),
            (Show::default().thinking_cycled().thinking_cycled(), "full"),
        ] {
            event(&mut s, UiEvent::ShowIs { show: from });
            type_text(&mut s, "/thinking");
            assert_eq!(
                enter(&mut s),
                [Effect::Set {
                    key: "thinking".to_owned(),
                    value: value.to_owned()
                }],
                "the host keeps the choice, as a /set: {value}"
            );
        }
    }

    #[test]
    fn ctrl_e_opens_a_cut_thought_in_place_and_folds_it_again() {
        let mut s = state(80, 24);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let line = "a row of the thought, long enough to be a row of its own\n";
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: line.repeat(30),
            },
        );
        at(&mut s, 1_000);
        let text_rows = |rows: &[String]| {
            let head = rows
                .iter()
                .position(|row| row.contains("· thinking 1s"))
                .unwrap_or(rows.len());
            rows.iter()
                .skip(head + 1)
                .take_while(|row| row.starts_with("  ") && !row.trim().is_empty())
                .count()
        };
        let (rows, _) = screen(&s);
        assert_eq!(
            text_rows(&rows),
            1,
            "past the room at 24 rows the thought is the line being written"
        );
        assert!(
            rows.last().is_some_and(|row| row.contains("ctrl+e all"))
                && rows
                    .iter()
                    .any(|row| row.contains("· thinking 1s") && row.ends_with("ctrl+e all")),
            "the head row and the hint name the key: {rows:?}"
        );
        assert_eq!(reduce(&mut s, Msg::Key(Key::ctrl('e'))), []);
        let (rows, _) = screen(&s);
        assert!(
            text_rows(&rows) > 10 && rows.last().is_some_and(|row| row.contains("ctrl+e fold")),
            "open in place, with every row the screen has: {rows:?}"
        );
        assert_eq!(reduce(&mut s, Msg::Key(Key::ctrl('e'))), []);
        let (rows, _) = screen(&s);
        assert_eq!(text_rows(&rows), 1, "folded again");
        type_text(&mut s, "x");
        assert_eq!(reduce(&mut s, Msg::Key(Key::ctrl('e'))), []);
        let (rows, _) = screen(&s);
        assert_eq!(text_rows(&rows), 1, "the composer keeps its key");
        assert!(
            !rows.last().is_some_and(|row| row.contains("ctrl+e")),
            "no hint for a key the composer has: {rows:?}"
        );
    }

    #[test]
    fn ctrl_e_expanded_thought_stays_expanded_when_committed() {
        let mut s = state(80, 24);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let line = "a row of the thought, long enough to be a row of its own\n";
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: line.repeat(30),
            },
        );
        at(&mut s, 1_000);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('e'))),
            [],
            "ctrl+e toggles expanded thought locally with no host effect"
        );
        event(&mut s, delta("Answer."));
        let shown = committed(&mut s);
        let body_rows = shown.iter().filter(|row| row.starts_with("  ")).count();
        assert_eq!(
            body_rows, 30,
            "expanded thought commits all 30 rows instead of collapsing to 10: {shown:?}"
        );
        assert!(
            shown[0].starts_with("· thought for 1s") && !shown[0].contains("earlier lines"),
            "expanded thought head reports no cut lines: {:?}",
            shown[0]
        );
    }

    #[test]
    fn short_thought_does_not_flash_live_section_before_delay_and_commits_cleanly() {
        let mut s = state(66, 24);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: "Quick check.\nOnly two rows.".to_owned(),
            },
        );
        at(&mut s, 300);
        let (rows, _) = screen(&s);
        assert!(
            !rows.iter().any(|row| row.contains("· thinking")),
            "1-2 row thought under {LIVE_THOUGHT_DELAY_MS} ms must not flash open the live section: {rows:?}",
        );
        event(&mut s, delta("Done."));
        let shown = committed(&mut s);
        assert!(
            shown.iter().any(|row| row.contains("Quick check.")),
            "short thought still commits cleanly on end: {shown:?}"
        );

        let mut slow = state(66, 24);
        type_text(&mut slow, "q");
        enter(&mut slow);
        committed(&mut slow);
        event(
            &mut slow,
            UiEvent::ReasoningDelta {
                text: "Brief line.".to_owned(),
            },
        );
        at(&mut slow, LIVE_THOUGHT_DELAY_MS);
        let (rows, _) = screen(&slow);
        assert!(
            rows.iter().any(|row| row.contains("· thinking")),
            "short thought reaching {LIVE_THOUGHT_DELAY_MS} ms opens the live section: {rows:?}",
        );

        let mut tall = state(66, 24);
        type_text(&mut tall, "q");
        enter(&mut tall);
        committed(&mut tall);
        event(
            &mut tall,
            UiEvent::ReasoningDelta {
                text: "line 1\nline 2\nline 3".to_owned(),
            },
        );
        at(&mut tall, 100);
        let (rows, _) = screen(&tall);
        assert!(
            rows.iter().any(|row| row.contains("· thinking")),
            "thought exceeding {LIVE_THOUGHT_MIN_ROWS} rows opens immediately without delay: {rows:?}",
        );
    }

    #[test]
    fn ctrl_e_with_no_live_thought_opens_the_inspector_on_the_newest_thought_and_rings_with_none() {
        let mut s = state(80, 24);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('e'))),
            [Effect::Bell],
            "nothing to open"
        );
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: "the older thought".to_owned(),
            },
        );
        let _ = committed(&mut s);
        event(&mut s, delta("Answer."));
        committed(&mut s);
        assert_eq!(reduce(&mut s, Msg::Key(Key::ctrl('e'))), []);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|row| row.contains("the older thought")),
            "the inspector is open on the thought: {rows:?}"
        );
    }

    #[test]
    fn the_meter_asked_for_ends_a_turn_at_its_final_value() {
        let mut s = metered(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Done."));
        event(
            &mut s,
            UiEvent::Usage {
                reused: Some(Tokens(8_800)),
                reread: Some(Tokens(1_200)),
                verdict: Some(UiVerdict::Displaced {
                    why: "branch switch".to_owned(),
                }),
            },
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert!(!s.is_running(), "the turn is over");
        assert_eq!(
            committed(&mut s),
            [
                "Done.",
                "",
                "███████████░  88% cached",
                "8.8k reused · 1.2k reloaded — branch switch",
                ""
            ],
            "the answer, a blank, the meter at its final value, a blank"
        );
    }

    #[test]
    fn a_turn_ends_without_the_meter_unless_its_reuse_fell_below_the_floor() {
        let after = |verdict| {
            let mut s = state(60, 12);
            type_text(&mut s, "q");
            enter(&mut s);
            committed(&mut s);
            event(&mut s, delta("Done."));
            event(
                &mut s,
                UiEvent::Usage {
                    reused: Some(Tokens(8_800)),
                    reread: Some(Tokens(1_200)),
                    verdict,
                },
            );
            event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
            (committed(&mut s), screen(&s).0.join("\n"))
        };
        for verdict in [None, Some(UiVerdict::Met)] {
            let (rows, live) = after(verdict);
            assert_eq!(rows, ["Done.", ""], "the answer and a blank");
            assert!(
                live.contains("88% cached"),
                "the status row has the share: {live}"
            );
        }
        let (rows, _) = after(Some(UiVerdict::Missed));
        assert!(
            rows.iter().any(|row| row.contains("below floor")),
            "a miss is told: {rows:?}"
        );
    }

    #[test]
    fn the_tree_overlay_switches_by_effect() {
        let mut s = state(50, 10);
        let node = |id, parent: Option<u64>, label: &str| TreeNode {
            id: NodeId(id),
            parent: parent.map(NodeId),
            label: label.to_owned(),
            turn: 1,
            tokens: Some(Tokens(1_000)),
            price: Price::default(),
            prompt: None,
        };
        assert!(
            reduce(&mut s, Msg::Key(Key::ctrl('t'))).is_empty() && s.holds_keys(),
            "no tree yet: the overlay opens, empty, without a bell"
        );
        for key in [
            Key::plain(KeyCode::Up),
            Key::char('r'),
            Key::plain(KeyCode::Enter),
        ] {
            assert!(
                reduce(&mut s, Msg::Key(key)).is_empty(),
                "{key:?} on the empty tree goes nowhere"
            );
        }
        assert!(
            !s.holds_keys() && s.composer.is_empty(),
            "Enter closed it, and nothing reached the composer"
        );
        let tree = TreeSnapshot {
            nodes: vec![
                node(1, None, "start"),
                node(2, Some(1), "plan"),
                node(3, Some(1), "alt"),
            ],
            active: NodeId(2),
        };
        event(&mut s, UiEvent::TreeChanged { tree });
        event(
            &mut s,
            UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Some(Tokens(4_000)),
            },
        );
        assert_eq!(
            committed(&mut s).get(1).map(String::as_str),
            Some("  ╰─ branch from turn 1 · 4.0k cached"),
            "the fork rule goes to the scrollback"
        );
        assert!(
            screen(&s).0.iter().any(|r| r.ends_with(" start › plan ─")),
            "the breadcrumb is at the right of the status rule"
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        let (rows, frame) = screen(&s);
        assert!(
            frame.overlay && frame.rows == 10 && frame.cursor.is_none(),
            "the overlay is the whole screen"
        );
        assert!(
            rows.iter().any(|r| r.contains("alt")),
            "and it lists the nodes: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Down)));
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))),
            [Effect::SwitchTo { node: NodeId(3) }],
            "enter asks the core to switch to the selected node"
        );
        assert!(inline(&s), "and closes the overlay");
    }

    #[test]
    fn ticks_are_asked_for_only_while_something_moves() {
        let mut s = state(40, 12);
        assert_eq!(s.tick_interval(), None, "an idle UI needs no clock");
        type_text(&mut s, "q");
        enter(&mut s);
        assert_eq!(
            s.tick_interval(),
            Some(80),
            "a running turn animates the ember every 80 ms"
        );
        reduce(&mut s, Msg::Focus { focused: false });
        assert_eq!(
            s.tick_interval(),
            Some(1000),
            "an unfocused window only needs the elapsed counter"
        );
        let mut calm = State::new(Config {
            cols: 40,
            rows: 12,
            theme: Theme::Light,
            depth: Depth::Ansi16,
            motion: Motion::Reduced,
            keys: Keys::Disambiguated,
        });
        type_text(&mut calm, "q");
        enter(&mut calm);
        assert_eq!(
            calm.tick_interval(),
            Some(1000),
            "reduced motion: once a second"
        );
    }

    #[test]
    fn with_reduced_motion_the_clock_turns_on_the_second_of_a_queued_line_and_of_a_stop_on_its_way()
    {
        let mut queued = state(60, 12);
        queued.motion = Motion::Reduced;
        type_text(&mut queued, "go");
        enter(&mut queued);
        at(&mut queued, 300);
        type_text(&mut queued, "next");
        enter(&mut queued);
        at(&mut queued, 1_100);
        assert_eq!(
            queued.tick_interval(),
            Some(200),
            "the queued line's counter turns at 1300 ms, before the turn's at 2000 ms"
        );
        let mut stopping = state(60, 12);
        stopping.motion = Motion::Reduced;
        type_text(&mut stopping, "go");
        enter(&mut stopping);
        at(&mut stopping, 1_100);
        reduce(&mut stopping, Msg::Key(Key::plain(KeyCode::Esc)));
        assert_eq!(
            stopping.tick_interval(),
            Some(900),
            "a stop on its way counts the turn's seconds, so the clock turns at 2000 ms"
        );
    }

    #[test]
    fn one_clock_drives_every_elapsed_counter() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "shell".to_owned(),
                command: None,
            },
        );
        at(&mut s, 65_000);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.ends_with("shell  1m05s")),
            "tool: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("▗▗ 1m05s ───")),
            "turn: the clock alone, no second ember or word while the tool row has one, behind Gleed's eyes open and still, and a space: {rows:?}"
        );
        at(&mut s, 1_000);
        let (again, _) = screen(&s);
        assert_eq!(
            rows, again,
            "a tick from the past does not move the clock back"
        );
    }

    #[test]
    fn a_tiny_terminal_keeps_the_composer_and_the_status_line() {
        let mut s = state(20, 3);
        type_text(&mut s, "q");
        enter(&mut s);
        type_text(&mut s, "a long line of typed text that wraps");
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: "thinking hard about it".to_owned(),
            },
        );
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "shell".to_owned(),
                command: Some("cargo test --workspace".to_owned()),
            },
        );
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 2,
                tool: "shell".to_owned(),
                ask: Ask::Command {
                    command: "rm -rf target".to_owned(),
                    folder: Some("~/src".to_owned()),
                },
                always: None,
                guard: None,
            },
        );
        let (rows, frame) = screen(&s);
        assert!(
            frame.rows <= 3,
            "the region never exceeds the terminal: {}",
            frame.rows
        );
        assert!(
            rows.last()
                .is_some_and(|r| r.starts_with("  ") || r.starts_with("› ")),
            "the last row is the composer: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("? rm -rf")),
            "the approval card shrinks to one row, which names the command: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("your answer 0s")),
            "and the status line still says what is awaited, with its counter: {rows:?}"
        );
    }

    fn ended(s: &mut State, stop: Stop) {
        event(s, UiEvent::TurnEnded { stop });
    }

    pub(super) fn usage(s: &mut State) {
        event(
            s,
            UiEvent::Usage {
                reused: Some(Tokens(41_200)),
                reread: Some(Tokens(312)),
                verdict: Some(UiVerdict::Met),
            },
        );
    }

    fn reduced(cols: u16, rows: u16) -> State {
        State::new(Config {
            cols,
            rows,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Reduced,
            keys: Keys::Disambiguated,
        })
    }

    fn request(
        s: &mut State,
        reused: Option<u64>,
        reread: Option<u64>,
        verdict: Option<UiVerdict>,
    ) {
        event(
            s,
            UiEvent::Usage {
                reused: reused.map(Tokens),
                reread: reread.map(Tokens),
                verdict,
            },
        );
    }

    #[test]
    fn the_wait_gives_way_at_the_first_token() {
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::FirstToken,
                since: Mono(0),
            },
        );
        assert_eq!(
            ember(&s),
            Some(Ember::Status),
            "before any output the run's indicator is lit"
        );
        event(&mut s, delta("Hel"));
        assert!(
            waiting(&s).is_none(),
            "the first token ends the wait, with no event of its own"
        );
        assert_eq!(
            ember(&s),
            Some(Ember::Tail),
            "and the output takes the ember"
        );
        let (rows, _) = screen(&s);
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("waiting") || r.contains("working")),
            "the word gives way to the output: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("▗▗ 0s ")),
            "a quiet clock stays in its column, after Gleed's eyes, open and still, and a space: {rows:?}"
        );
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::Retry {
                    attempt: 2,
                    of: 5,
                    after_ms: 2_000,
                    why: RetryWhy::RateLimited,
                },
                since: Mono(0),
            },
        );
        event(&mut s, UiEvent::WaitEnded);
        assert!(waiting(&s).is_none(), "a wait the core ends goes");
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::Engine {
                    reread: Tokens(9_000),
                },
                since: Mono(0),
            },
        );
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "read".to_owned(),
                command: None,
            },
        );
        assert!(waiting(&s).is_none(), "a tool call is output too");
        assert_eq!(
            ember(&s),
            Some(Ember::Tool),
            "the running tool carries the ember"
        );
        event(
            &mut s,
            UiEvent::ToolFinished {
                id: 1,
                outcome: ToolOutcome::Done { exit: None },
                took_ms: Some(5),
                images: Vec::new(),
                reason: Reason::Unsaid,
                change: None,
                read: None,
            },
        );
        assert_eq!(
            ember(&s),
            Some(Ember::Status),
            "between requests nothing else is alive, so the run's indicator is lit again"
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.starts_with("▗▗ working (0s) ─")),
            "the rule's indicator is lit again: the eyes wink and the word is back (the clock has read no tick since the turn began, so they are on their first frame): {rows:?}"
        );
    }

    #[test]
    fn a_turn_s_end_sends_the_queue_only_when_the_person_let_it_run_and_the_core_did_not_stop_it() {
        let ends = || {
            [
                Stop::Done,
                Stop::Cut {
                    why: "length limit".to_owned(),
                },
                Stop::Cancelled,
            ]
        };
        for stopped in [false, true] {
            for stop in ends() {
                let mut s = state(60, 12);
                type_text(&mut s, "first");
                enter(&mut s);
                type_text(&mut s, "second");
                enter(&mut s);
                if stopped {
                    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
                }
                let sends = !stopped && stop != Stop::Cancelled;
                let effects = event(&mut s, UiEvent::TurnEnded { stop: stop.clone() });
                let expected = if sends {
                    vec![Effect::Submit {
                        text: "second".to_owned(),
                    }]
                } else {
                    Vec::new()
                };
                assert_eq!(
                    effects, expected,
                    "stopped {stopped}, the core's end {stop:?}"
                );
                if !sends {
                    let (rows, _) = screen(&s);
                    assert_eq!(
                        rows.get(composer_row(&rows)).map(String::as_str),
                        Some("› second"),
                        "the queue is the person's again (stopped {stopped}, {stop:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn ctrl_d_quits_on_an_empty_composer_and_ctrl_c_only_with_no_turn_or_edit_open() {
        let ctrl_d = Key::ctrl('d');
        let ctrl_c = Key::ctrl('c');
        let mut s = state(60, 12);
        assert!(s.quits(ctrl_d), "an idle, empty composer");
        assert!(
            !s.quits(ctrl_c),
            "ctrl+c needs a first press that shows the question"
        );
        reduce(&mut s, Msg::Key(ctrl_c));
        assert!(s.quits(ctrl_c), "and quits on the second");
        assert!(!s.quits(Key::char('d')), "a plain d is typing");
        type_text(&mut s, "x");
        assert!(!s.quits(ctrl_d) && !s.quits(ctrl_c), "a composer with text");
        enter(&mut s);
        assert!(s.is_running(), "a turn runs");
        assert!(s.quits(ctrl_d), "ctrl+d quits during a turn too");
        assert!(!s.quits(ctrl_c), "ctrl+c stops the turn instead");
        assert_eq!(
            reduce(&mut s, Msg::Key(ctrl_d)),
            [Effect::Quit],
            "the composer quits by the same rule"
        );
    }

    #[test]
    fn a_stop_returns_the_queue_and_a_cut_sends_it() {
        let mut s = state(60, 12);
        type_text(&mut s, "first");
        enter(&mut s);
        type_text(&mut s, "second");
        enter(&mut s);
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        assert_eq!(
            event(
                &mut s,
                UiEvent::TurnEnded {
                    stop: Stop::Cancelled
                }
            ),
            [],
            "the person stopped the run: nothing starts behind their back"
        );
        assert!(!s.is_running(), "the stopped run's end ends the turn");
        assert!(queued(&s).is_empty(), "and nothing stays queued behind it");
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.get(composer_row(&rows)).map(String::as_str),
            Some("› second"),
            "the queued message is back in the composer"
        );
        enter(&mut s);
        type_text(&mut s, "third");
        enter(&mut s);
        assert_eq!(
            event(
                &mut s,
                UiEvent::TurnEnded {
                    stop: Stop::Cut {
                        why: "length limit".to_owned()
                    }
                }
            ),
            [Effect::Submit {
                text: "third".to_owned()
            }],
            "a run the model ended sends the next one"
        );
    }

    #[test]
    fn an_unknown_priced_node_is_still_reachable() {
        let mut s = state(80, 20);
        let mut tree = tree_with_prompts();
        for node in &mut tree.nodes {
            node.price.reread = None;
        }
        let target = tree
            .nodes
            .iter()
            .find(|n| n.id != tree.active)
            .map(|n| n.id);
        event(&mut s, UiEvent::TreeChanged { tree });
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        let mut effects = Vec::new();
        for _ in 0..4 {
            effects = reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
            if s.tree.selected_node().map(|n| n.id) == target {
                break;
            }
        }
        assert!(effects.is_empty());
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.contains("start") && r.contains("1.2k")),
            "listed, not left out: {rows:?}"
        );
        assert!(
            rows.iter()
                .all(|r| !r.contains("reload") && !r.contains("price")),
            "a price the engine did not state is not said in the list or in the footer: {rows:?}"
        );
        assert!(
            rows.last()
                .is_some_and(|r| r.trim_end().ends_with("switches to turn 1 · start")),
            "{rows:?}"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))),
            [Effect::SwitchTo {
                node: target.unwrap_or(NodeId(0))
            }],
            "and Enter still moves there"
        );
    }

    fn move_read(s: &mut State, what: MoveKind, reread: u64, quoted: Option<u64>) {
        event(
            s,
            UiEvent::MoveRead {
                what,
                reread: Tokens(reread),
                quoted: quoted.map(Tokens),
            },
        );
    }

    #[test]
    fn a_move_s_first_request_is_drawn_under_the_meter_of_the_last() {
        let mut s = reduced(100, 20);
        ask_meter(&mut s);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        request(&mut s, Some(3_163), Some(21), Some(UiVerdict::Met));
        move_read(&mut s, MoveKind::Switch, 21, Some(874));
        request(&mut s, Some(3_900), Some(128), None);
        event(&mut s, delta("Done.\n\n"));
        let mid = committed(&mut s);
        assert!(
            !mid.iter().any(|l| l.contains('↪')),
            "held for the turn's end: {mid:?}"
        );
        ended(&mut s, Stop::Done);
        let end = committed(&mut s);
        let meter = end
            .iter()
            .position(|l| l.ends_with("request 2 of 2"))
            .unwrap_or(end.len());
        assert_eq!(
            end.get(meter + 1).map(String::as_str),
            Some("↪ the switch reloaded 21 · quoted up to 874"),
            "the row under the meter: the first request's count, the meter's are the last's: {end:?}"
        );
        assert_eq!(
            end.get(meter + 2).map(String::as_str),
            Some(""),
            "spaced as the meter: {end:?}"
        );
        type_text(&mut s, "again");
        enter(&mut s);
        request(&mut s, Some(40_000), Some(100), None);
        event(&mut s, delta("Done."));
        ended(&mut s, Stop::Done);
        let next = committed(&mut s);
        assert!(
            !next.iter().any(|l| l.contains('↪')),
            "the next run owes nothing: {next:?}"
        );
    }

    #[test]
    fn a_move_s_row_stands_without_a_meter_above_a_refusal_and_outside_a_turn() {
        let mut s = reduced(100, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        request(&mut s, Some(3_163), Some(21), None);
        move_read(&mut s, MoveKind::Branch, 21, None);
        request(&mut s, None, None, None);
        event(&mut s, delta("Done."));
        ended(&mut s, Stop::Done);
        let alone = committed(&mut s);
        assert!(
            !alone.iter().any(|l| l.contains("cached ·")),
            "the last request came without counts: no meter: {alone:?}"
        );
        let row = alone
            .iter()
            .position(|l| l == "↪ the branch reloaded 21")
            .ok_or_else(|| format!("{alone:?}"));
        assert!(
            row.is_ok_and(|row| {
                alone.get(row.wrapping_sub(1)).is_some_and(String::is_empty)
                    && alone.get(row + 1).is_some_and(String::is_empty)
            }),
            "the row alone, spaced as a meter: {alone:?}"
        );

        type_text(&mut s, "again");
        enter(&mut s);
        committed(&mut s);
        request(&mut s, Some(3_163), Some(21), None);
        move_read(&mut s, MoveKind::Retry, 21, None);
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "unreadable_call: x".to_owned(),
                next_step: "y".to_owned(),
            },
        );
        let refused = committed(&mut s);
        let row = refused.iter().position(|l| l == "↪ the retry reloaded 21");
        let refusal = refused.iter().position(|l| l.contains("unreadable_call"));
        assert!(
            row.zip(refusal).is_some_and(|(row, refusal)| row < refusal),
            "a refusal ends the turn: the row stands above it: {refused:?}"
        );

        move_read(&mut s, MoveKind::Resume, 9, Some(0));
        let idle = committed(&mut s);
        assert_eq!(
            idle,
            ["↪ the resume reloaded 9 · quoted cached", ""],
            "outside a turn, at once"
        );
    }

    #[test]
    fn one_meter_per_run_with_the_last_request_and_their_count() {
        let mut s = reduced(100, 20);
        ask_meter(&mut s);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        request(&mut s, Some(1_000), Some(9_000), Some(UiVerdict::Missed));
        event(
            &mut s,
            UiEvent::ToolStarted {
                id: 1,
                name: "read".to_owned(),
                command: None,
            },
        );
        event(
            &mut s,
            UiEvent::ToolFinished {
                id: 1,
                outcome: ToolOutcome::Done { exit: None },
                took_ms: Some(12),
                images: Vec::new(),
                reason: Reason::Unsaid,
                change: None,
                read: None,
            },
        );
        request(&mut s, Some(9_000), Some(400), Some(UiVerdict::Met));
        request(&mut s, Some(30_000), Some(14_000), None);
        event(&mut s, delta("Done.\n\n"));
        let mid = committed(&mut s);
        assert!(
            !mid.iter().any(|l| l.contains("cached ·")),
            "no meter between the requests: {mid:?}"
        );
        assert!(mid.iter().any(|l| l == "✓ read  12 ms"), "{mid:?}");
        ended(&mut s, Stop::Done);
        let end = committed(&mut s);
        let meters: Vec<&String> = end.iter().filter(|l| l.contains("cached ·")).collect();
        assert_eq!(
            meters,
            ["██████████████░░░░░░  68% cached · 30k reused · 14k reloaded · request 3 of 3"],
            "one meter, after the answer: the last request's counts, no verdict word: {end:?}"
        );
        type_text(&mut s, "again");
        enter(&mut s);
        request(&mut s, Some(40_000), Some(100), None);
        event(&mut s, delta("Done."));
        ended(&mut s, Stop::Done);
        let next = committed(&mut s);
        assert!(
            next.iter().any(|l| l.ends_with("100 reloaded")),
            "the next run counts from zero: one request, no count: {next:?}"
        );
    }

    #[test]
    fn usage_without_counts_draws_no_meter() {
        let mut s = reduced(80, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Done."));
        request(&mut s, None, None, None);
        ended(&mut s, Stop::Done);
        assert_eq!(
            committed(&mut s),
            ["Done.", ""],
            "the answer and its blank, nothing more"
        );
        assert!(s.last_usage.is_none(), "and no gauge");
    }

    #[test]
    fn a_cut_answer_is_marked_calmly() {
        let mut s = state(80, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Half of it"));
        at(&mut s, 3_100);
        ended(
            &mut s,
            Stop::Cut {
                why: "length limit".to_owned(),
            },
        );
        assert_eq!(
            committed(&mut s),
            [
                "Half of it",
                "",
                "◌ cut short after 3s · length limit · the answer above is partial",
                ""
            ],
            "a blank row, then what cut it and what the text above is; no refusal"
        );
    }

    #[test]
    fn a_user_message_restores_a_prompt_without_starting_a_turn() {
        let mut s = state(40, 12);
        assert_eq!(
            event(
                &mut s,
                UiEvent::UserMessage {
                    text: "fix the parser".to_owned(),
                },
            ),
            [],
            "nothing is sent"
        );
        assert!(!s.is_running(), "no turn runs");
        assert_eq!(
            committed(&mut s),
            ["› fix the parser", ""],
            "the prompt as it was typed"
        );
        event(&mut s, delta("an answer whose end never came"));
        event(
            &mut s,
            UiEvent::UserMessage {
                text: "next".to_owned(),
            },
        );
        assert_eq!(
            committed(&mut s),
            ["an answer whose end never came", "› next", ""],
            "a restored message goes below what streamed before it"
        );
    }

    #[test]
    fn the_model_and_the_context_fill_the_status_line() {
        let mut s = reduced(100, 12);
        event(
            &mut s,
            UiEvent::Opened {
                model: "qwen3.8-27b".to_owned(),
                engine: "bloomery".to_owned(),
                folder: "~/src/parser".to_owned(),
                held: Held::Empty,
            },
        );
        let hint = |s: &State| screen(s).0.last().cloned().unwrap_or_default();
        assert!(hint(&s).ends_with("qwen3.8-27b"), "{:?}", hint(&s));
        event(
            &mut s,
            UiEvent::Context {
                used: Tokens(44_000),
                window: Some(Tokens(131_072)),
                images: 0,
            },
        );
        assert!(
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx (33%)"),
            "{:?}",
            hint(&s)
        );
        type_text(&mut s, "q");
        enter(&mut s);
        request(&mut s, Some(30_000), Some(14_000), Some(UiVerdict::Met));
        ended(&mut s, Stop::Done);
        assert!(
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx (33%) · 68% cached"),
            "{:?}",
            hint(&s)
        );
        event(
            &mut s,
            UiEvent::SessionTitled {
                title: "fix parser".to_owned(),
            },
        );
        // RE-PIN(2026-12-16): the title ended the row (`… · 68% cached · fix parser`) at 130 columns and up, and the status rule
        // above says it too. FAIL-first: red against the old row at 130 and 200 columns.
        for cols in [100, 130, 200] {
            s.cols = cols;
            assert!(
                hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx (33%) · 68% cached"),
                "the row says the model and the meters; the title is the status rule's, at {cols} columns: {:?}",
                hint(&s)
            );
        }
        event(
            &mut s,
            UiEvent::SessionTitled {
                title: "cargo test가 실패해. 원인을 찾아 고쳐 줘".to_owned(),
            },
        );
        s.cols = 80;
        let row = hint(&s);
        assert!(
            row.ends_with("qwen3.8-27b · 44k/131k ctx (33%) · 68% cached")
                && !row.contains("ctrl+o"),
            "the status keeps its room before the last keys do: {row:?}"
        );
        // RE-PIN(2026-12-11): the meter yields to the model name, where the
        // pin above made the model go first ("narrower, the model goes first": `  44k/131k ctx · 68% cached`). The
        // derivation: at 50 columns the keys' left side takes 20 cells (`  / commands  ? keys`), leaving 30 for the status
        // line. `qwen3.8-27b · 44k/131k ctx (33%) · 68% cached` is 43 cells, `… · 44k ctx (33%) · …` 38 (11 + 3 + 13 + 3 + 8; the review's S9 found 39 here) and
        // `… · 44k ctx · …` 32: none is within 30, and `qwen3.8-27b · 68% cached` (22) does, so the meter goes whole and the model
        // stays. (FAIL-first: with the old order of forms this line reads `44k/131k ctx · 68% cached` and the assertion fails.)
        s.cols = 50;
        assert!(
            hint(&s).ends_with("  qwen3.8-27b · 68% cached"),
            "narrower, the meter goes before the model: {:?}",
            hint(&s)
        );
    }

    #[test]
    fn an_overlay_or_a_waiting_call_holds_the_keys() {
        let mut s = state(60, 20);
        assert!(!s.holds_keys(), "the composer has them");
        event(
            &mut s,
            UiEvent::ApprovalRequested {
                id: 1,
                tool: "shell".to_owned(),
                ask: Ask::Other {
                    summary: "x".to_owned(),
                },
                always: None,
                guard: None,
            },
        );
        assert!(s.holds_keys(), "a waiting call takes them");
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "r".to_owned(),
                next_step: "n".to_owned(),
            },
        );
        assert!(!s.holds_keys(), "and gives them back when it goes");
        event(
            &mut s,
            UiEvent::SessionsListed {
                sessions: Vec::new(),
                left_out: LeftOut::default(),
            },
        );
        assert!(s.holds_keys(), "an overlay takes them");
    }

    #[test]
    fn the_tree_selection_is_read_while_the_tree_is_open_and_an_unknown_count_says_nothing_made_up()
    {
        let mut s = state(60, 20);
        let mut tree = tree_with_prompts();
        for node in &mut tree.nodes {
            node.tokens = None;
        }
        event(&mut s, UiEvent::TreeChanged { tree });
        assert_eq!(s.tree_selection(), None, "no tree open, no selection");
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        assert_eq!(
            s.tree_selection(),
            Some(NodeId(3)),
            "the tree opens on the active node"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        assert_eq!(
            s.tree_selection(),
            Some(NodeId(2)),
            "and follows the selection"
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.contains("fix parser") && r.contains("reload")),
            "the node is listed with its price: {rows:?}"
        );
        assert!(
            rows.iter()
                .all(|r| !(r.contains("fix parser") && r.contains('?'))),
            "an unknown count says nothing: no number and no question mark: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert_eq!(s.tree_selection(), None, "an edit closes the tree");
        let effects = reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter)));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Edit {
                    node: NodeId(2),
                    ..
                }]
            ),
            "{effects:?}"
        );
        let lines = committed(&mut s);
        assert!(
            lines.iter().any(|l| l.ends_with("branch from turn 1")),
            "the rule names the turn: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("shares")),
            "and says nothing of a count it does not have: {lines:?}"
        );
    }

    #[test]
    fn one_blank_between_groups_and_none_inside_one() {
        let mut s = reduced(80, 24);
        ask_meter(&mut s);
        type_text(&mut s, "fix the parser");
        enter(&mut s);
        let mut all = committed(&mut s);
        event(&mut s, delta("Let me look."));
        for (id, name) in [(1, "read"), (2, "shell")] {
            if id == 2 {
                event(
                    &mut s,
                    UiEvent::ReasoningDelta {
                        text: "now run it".to_owned(),
                    },
                );
            }
            event(
                &mut s,
                UiEvent::ToolStarted {
                    id,
                    name: name.to_owned(),
                    command: None,
                },
            );
            event(
                &mut s,
                UiEvent::ToolFinished {
                    id,
                    outcome: ToolOutcome::Done { exit: None },
                    took_ms: Some(12),
                    images: Vec::new(),
                    reason: Reason::Unsaid,
                    change: None,
                    read: None,
                },
            );
        }
        request(&mut s, Some(9_000), Some(400), None);
        event(
            &mut s,
            delta("The parser drops the last token.\n\nFixed it."),
        );
        request(&mut s, Some(30_000), Some(14_000), None);
        ended(&mut s, Stop::Done);
        all.extend(committed(&mut s));
        assert_eq!(
            all,
            [
                "› fix the parser",
                "",
                "Let me look.",
                "",
                "✓ read  12 ms",
                "· thought · ~3 tokens: now run it",
                "✓ shell  12 ms",
                "",
                "The parser drops the last token.",
                "",
                "Fixed it.",
                "",
                "██████████████░░░░░░  68% cached · 30k reused · 14k reloaded · request 2 of 2",
                "",
            ],
            "prompt, work, answer, meter: one blank between, none inside"
        );
    }

    #[test]
    fn with_reduced_motion_nothing_waits_to_be_final() {
        let mut s = State::new(Config {
            cols: 80,
            rows: 20,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Reduced,
            keys: Keys::Disambiguated,
        });
        event(
            &mut s,
            UiEvent::Opened {
                model: "m".to_owned(),
                engine: "e".to_owned(),
                folder: "f".to_owned(),
                held: Held::Warm,
            },
        );
        assert_eq!(
            committed(&mut s),
            [
                "",
                "     ▗",
                "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
                "  ▟ ╺╺▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
                "  ▜   ▛   m ∙ e ∙ f",
                ""
            ],
            "the opening is final at once, settled"
        );
        ask_meter(&mut s);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        usage(&mut s);
        ended(&mut s, Stop::Done);
        assert_eq!(
            committed(&mut s).len(),
            3,
            "the meter is final at once, between its blanks"
        );
        assert_eq!(s.tick_interval(), None, "and nothing asks for the clock");
    }

    #[test]
    fn escape_stops_the_turn_and_marks_the_partial_answer() {
        let mut s = state(80, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        event(&mut s, delta("Half of an ans"));
        at(&mut s, 2_400);
        assert!(
            screen(&s).0.iter().any(|r| r == "Half of an ans▍"),
            "the answer streams with a cursor at its end"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc))),
            [Effect::Interrupt],
            "escape asks the harness to stop"
        );
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.starts_with("╺╺ stopping…")),
            "the status line says the stop is on its way, its eyes shut: {rows:?}"
        );
        assert!(
            !rows.iter().any(|r| r.contains('▍')),
            "and the cursor stops at once: {rows:?}"
        );
        ended(&mut s, Stop::Cancelled);
        assert_eq!(
            committed(&mut s),
            [
                "Half of an ans",
                "",
                "◌ stopped after 2s · the answer above is partial",
                ""
            ],
            "the partial answer stays, then a blank row and its mark, with a clean end"
        );
        assert!(!s.is_running(), "and the turn is over, its stop with it");
    }

    pub(super) fn tree_with_prompts() -> TreeSnapshot {
        let node = |id, parent: Option<u64>, label: &str, turn, tokens| TreeNode {
            id: NodeId(id),
            parent: parent.map(NodeId),
            label: label.to_owned(),
            turn,
            tokens: Some(Tokens(tokens)),
            price: Price {
                reread: Some(Tokens(if id == 1 { 0 } else { 2_000 })),
                kept: None,
                seconds: None,
            },
            prompt: Some(format!("{label} please")),
        };
        TreeSnapshot {
            nodes: vec![
                node(1, None, "start", 1, 1_200),
                node(2, Some(1), "fix parser", 2, 4_800),
                node(3, Some(2), "add test", 3, 8_800),
            ],
            active: NodeId(3),
        }
    }

    #[test]
    fn an_edit_s_breadcrumb_follows_its_branch_when_sent_and_glows_once() {
        let mut s = state(80, 20);
        let tree = tree_with_prompts();
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        let crumb = |s: &State| {
            let (rows, _) = screen(s);
            rows.into_iter()
                .find(|r| r.ends_with(" ─") && r.contains(" › "))
                .unwrap_or_default()
        };
        assert_eq!(crumb(&s), "", "with no branch the path says nothing");
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        reduce(&mut s, Msg::Key(Key::char('e')));
        type_text(&mut s, " with nom\nand a test");
        enter(&mut s);
        assert!(
            crumb(&s).ends_with("start › fix parser please with nom ─"),
            "on the new branch from the send, the message's first line: {}",
            crumb(&s)
        );
        assert_eq!(s.crumb_heat(), Some(6), "the move glows when it is drawn");
        at(&mut s, 3_000);
        assert_eq!(s.crumb_heat(), None, "and cools");
        let mut after = tree;
        after.nodes.push(TreeNode {
            id: NodeId(4),
            parent: Some(NodeId(1)),
            label: "fix parser please with nom".to_owned(),
            turn: 2,
            tokens: Some(Tokens(5_000)),
            price: Price::default(),
            prompt: None,
        });
        after.active = NodeId(4);
        event(&mut s, UiEvent::TreeChanged { tree: after });
        assert_eq!(
            s.crumb_heat(),
            None,
            "the tree read after the run is no second move"
        );
        assert!(crumb(&s).ends_with("start › fix parser please with nom ─"));
    }

    #[test]
    fn a_check_line_keeps_its_verdict_where_a_note_of_the_same_length_loses_it() {
        let line =
            "checked: index.html opened in Chrome 160 headless: no errors, 240 frames in 4 s";
        for cols in [100u16, 72, 60, 40] {
            let mut s = state(cols, 20);
            event(
                &mut s,
                UiEvent::Checked {
                    line: line.to_owned(),
                },
            );
            let rows = committed(&mut s);
            let shown = rows
                .iter()
                .flat_map(|row| row.split_whitespace())
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                shown.ends_with("no errors, 240 frames in 4 s"),
                "{cols} columns: the verdict is on screen: {rows:?}"
            );
            assert!(
                rows.iter()
                    .all(|row| row.chars().count() <= usize::from(cols)),
                "{cols} columns: every row fits: {rows:?}"
            );
        }
        let mut s = state(60, 20);
        event(
            &mut s,
            UiEvent::Noted {
                text: line.to_owned(),
            },
        );
        let noted = committed(&mut s).join(" ");
        assert!(
            !noted.contains("240 frames"),
            "a note of that length is cut at 60 columns, which is why a check line is its own kind: {noted:?}"
        );
    }

    #[test]
    fn a_check_line_is_a_note_for_the_notes_setting_and_follows_what_streamed() {
        let mut s = state(60, 20);
        event(&mut s, UiEvent::TurnStarted);
        event(&mut s, delta("Done."));
        event(
            &mut s,
            UiEvent::Checked {
                line: "failing: a.html opened in Chrome 160 headless: 1 console error".to_owned(),
            },
        );
        let rows = committed(&mut s);
        let answer = rows.iter().position(|row| row == "Done.");
        let note = rows
            .iter()
            .position(|row| row.starts_with("· note: failing: "));
        assert!(
            answer.is_some() && note > answer,
            "the answer first, then the line: {rows:?}"
        );
        assert!(
            rows.last()
                .is_some_and(|row| row.ends_with("console error")),
            "and the end of its verdict on its last row: {rows:?}"
        );
    }

    #[test]
    fn a_note_is_one_quiet_row_cut_to_the_width_and_a_second_is_a_second_row() {
        let mut s = state(40, 20);
        event(
            &mut s,
            UiEvent::Noted {
                text: "the work folder is /work; the system is linux x86_64; commands run with sh"
                    .to_owned(),
            },
        );
        event(
            &mut s,
            UiEvent::Noted {
                text: "this run is unattended.".to_owned(),
            },
        );
        let rows = committed(&mut s);
        let noted: Vec<&String> = rows
            .iter()
            .filter(|row| row.starts_with("· note: "))
            .collect();
        assert_eq!(noted.len(), 2, "one row each: {rows:?}");
        assert!(
            noted[0].ends_with('…') && noted[0].chars().count() <= 40,
            "a long note is cut to the width with an ellipsis: {:?}",
            noted[0]
        );
        assert_eq!(noted[1].as_str(), "· note: this run is unattended.");
    }

    #[test]
    fn an_information_row_with_a_next_step_is_marked_and_says_the_step_under_it() {
        let mut s = state(40, 20);
        event(
            &mut s,
            UiEvent::Info {
                text: "the size is unknown, so nothing compacts\nset `context` in the file"
                    .to_owned(),
            },
        );
        let lines: Vec<Line> = commit(&mut s)
            .into_iter()
            .filter(|line| !line.plain().is_empty())
            .collect();
        let rows: Vec<String> = lines.iter().map(Line::plain).collect();
        assert_eq!(
            rows,
            [
                "! the size is unknown, so nothing",
                "  compacts",
                "  set `context` in the file",
            ]
        );
        let palette = Palette::new(Theme::Dark, Depth::TrueColor);
        assert_eq!(
            lines[0].spans()[0].style(),
            palette.style(crate::style::Role::Warn)
        );
    }

    #[test]
    fn what_the_model_was_told_is_in_the_inspector_and_draws_no_row() {
        let mut s = state(60, 20);
        event(
            &mut s,
            UiEvent::Told {
                title: "told the model the folder".to_owned(),
                text: "the work folder is /w.".to_owned(),
            },
        );
        assert_eq!(committed(&mut s), Vec::<String>::new());
        s.update(Msg::Key(Key::ctrl('x')), Mono(1));
        let shown = screen(&s).0.join("\n");
        assert!(
            shown.contains("told the model the folder") && shown.contains("the work folder is /w."),
            "{shown}"
        );
    }

    #[test]
    fn an_information_row_is_dim_wrapped_whole_and_no_refusal() {
        let mut s = state(40, 20);
        let text = "the server declares a context window of 8192 tokens (at /props), and the chat compacts on its own at 75 % of it";
        event(
            &mut s,
            UiEvent::Info {
                text: text.to_owned(),
            },
        );
        let lines: Vec<Line> = commit(&mut s)
            .into_iter()
            .filter(|line| !line.plain().is_empty())
            .collect();
        let rows: Vec<String> = lines.iter().map(Line::plain).collect();
        assert!(rows.len() >= 3, "wrapped to the width: {rows:?}");
        assert!(
            rows.iter().all(|row| row.chars().count() <= 40),
            "no row is wider than the screen: {rows:?}"
        );
        assert_eq!(rows.join(" "), text, "nothing is cut or labelled");
        let dim = Palette::new(Theme::Dark, Depth::TrueColor).style(crate::style::Role::Dim);
        for line in &lines {
            for span in line.spans() {
                assert!(
                    span.text().trim().is_empty() || span.style() == dim,
                    "every word is dim: {span:?}"
                );
            }
        }
    }

    #[test]
    fn the_edit_rule_uses_the_row_before_the_breadcrumb_takes_what_is_left() {
        let mut s = state(100, 20);
        let mut tree = tree_with_prompts();
        for node in &mut tree.nodes {
            node.label = format!("{} and then a good deal more and more", node.label);
            node.price.reread = None;
        }
        let mut aside = tree.nodes[2].clone();
        aside.id = NodeId(9);
        tree.nodes.insert(2, aside);
        event(&mut s, UiEvent::TreeChanged { tree });
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        reduce(&mut s, Msg::Key(Key::char('e')));
        let (rows, _) = screen(&s);
        let rule = rows
            .iter()
            .find(|r| r.starts_with("editing "))
            .cloned()
            .unwrap_or_default();
        // RE-PIN(2026-12-16): the rule read `… branch from turn 1 · price unknown ─`, a word on every edit of an engine that
        // states no reuse rule. FAIL-first: red against `price unknown` (the rule held it where this holds the dash).
        assert!(
            rule.starts_with("editing turn 2 · branch from turn 1 ─"),
            "no price is said where the engine stated none: {rule}"
        );
        assert!(
            rule.ends_with(" add test and then a good deal more and more ─"),
            "and the breadcrumb in what is left (44 cells: its last label whole, the path before it gone): {rule}"
        );
    }

    #[test]
    fn editing_an_earlier_turn_sends_a_branch_with_its_rule() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        assert!(
            reduce(&mut s, Msg::Key(Key::char('e'))).is_empty(),
            "e edits the selected turn's message"
        );
        assert!(inline(&s), "back inline to edit");
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r == "› fix parser please"),
            "the composer holds the old message: {rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.starts_with("editing turn 2 · branch from turn 1 · cached ─")),
            "the status rule says what sending will do: {rows:?}"
        );
        type_text(&mut s, " with nom");
        assert_eq!(
            enter(&mut s),
            [Effect::Edit {
                node: NodeId(2),
                text: "fix parser please with nom".to_owned()
            }],
            "enter sends the edit as a branch of that turn"
        );
        let lines = committed(&mut s);
        assert_eq!(
            lines.get(1..3),
            Some(
                &[
                    "  ╰─ branch from turn 1 · shares 1.2k tokens".to_owned(),
                    "› fix parser please with nom".to_owned()
                ][..]
            ),
            "the rule, then the edited message: {lines:?}"
        );
        event(
            &mut s,
            UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Some(Tokens(1_200)),
            },
        );
        assert!(
            committed(&mut s).is_empty(),
            "the core's fork event for the edit draws no second rule"
        );
        event(
            &mut s,
            UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Some(Tokens(1_200)),
            },
        );
        assert_eq!(
            committed(&mut s).len(),
            2,
            "a fork the person did not start here is drawn"
        );
    }

    #[test]
    fn a_fork_the_core_never_confirmed_does_not_swallow_the_next() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        reduce(&mut s, Msg::Key(Key::char('e')));
        enter(&mut s);
        committed(&mut s);
        event(&mut s, UiEvent::TurnStarted);
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        committed(&mut s);
        event(
            &mut s,
            UiEvent::Forked {
                from_turn: 1,
                kept_tokens: Some(Tokens(1_200)),
            },
        );
        assert_eq!(
            committed(&mut s).len(),
            2,
            "after the turn ends, a fork from the same turn is a new one and is drawn"
        );
    }

    fn long_diff_approval(s: &mut State) {
        let diff = (0..40)
            .map(|i| format!("+    let t{i} = {i};\n"))
            .collect::<Vec<_>>()
            .concat();
        event(
            s,
            UiEvent::ApprovalRequested {
                id: 9,
                tool: "edit".to_owned(),
                ask: Ask::Diff {
                    path: "src/lexer.rs".to_owned(),
                    diff,
                },
                always: None,
                guard: None,
            },
        );
    }

    #[test]
    fn v_shows_the_whole_call_and_its_keys_still_decide() {
        // RE-PIN(2026-12-12): The range in the view's last row is `1-9 of 40`: a hyphen where it was an en dash, which
        // is East Asian Ambiguous. The numbers are the same, and the row keeps its width.
        let mut s = state(60, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        long_diff_approval(&mut s);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter()
                .any(|r| r.starts_with("│  … ") && r.ends_with("more lines · v shows all")),
            "a cut card says how much is hidden and how to see it: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::char('v')));
        let (rows, frame) = screen(&s);
        assert!(frame.overlay, "the whole call is on the alternate screen");
        assert!(
            rows.first()
                .is_some_and(|r| r.starts_with("Change this file?  src/lexer.rs  +40")
                    && r.ends_with("↑↓ scroll  esc back")),
            "what the call wants, and the way back before the wordmark: {rows:?}"
        );
        assert_eq!(rows.get(2).map(String::as_str), Some("  +    let t0 = 0;"));
        assert!(
            rows.last().is_some_and(
                |r| r.starts_with("y allow once   n reject") && r.ends_with("1-9 of 40")
            ),
            "the choices and how far down the view is: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::End)));
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.get(10).map(String::as_str),
            Some("  +    let t39 = 39;")
        );
        assert!(rows.last().is_some_and(|r| r.ends_with("32-40 of 40")));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::PageDown)));
        assert_eq!(
            card(&s).map(|(_, view)| view),
            Some(CardView::Whole { top: 31 }),
            "the view stops at its last row"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        assert!(
            card(&s).is_some_and(|(_, view)| view == CardView::Inline),
            "esc goes back to the card, deciding nothing"
        );
        reduce(&mut s, Msg::Key(Key::char('v')));
        at(&mut s, crate::approval::ARM_MS);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::char('y'))),
            [Effect::Decide {
                id: 9,
                decision: Decision::AllowOnce
            }],
            "y allows from the whole view"
        );
        assert!(
            inline(&s) && card(&s).is_none(),
            "a decision takes the card and its view"
        );
        long_diff_approval(&mut s);
        reduce(&mut s, Msg::Key(Key::char('v')));
        event(
            &mut s,
            UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            },
        );
        assert!(
            inline(&s),
            "a call that stops waiting takes its whole view with it"
        );
    }

    #[test]
    fn a_waiting_card_keeps_the_clock_running_until_it_arms() {
        for (motion, focused, whole) in [
            (Motion::Full, true, false),
            (Motion::Reduced, true, false),
            (Motion::Full, false, false),
            (Motion::Full, true, true),
            (Motion::Reduced, false, true),
        ] {
            let mut s = state(60, 12);
            s.motion = motion;
            s.window = Window::Seen.focus(focused);
            type_text(&mut s, "go");
            enter(&mut s);
            long_diff_approval(&mut s);
            if whole {
                reduce(&mut s, Msg::Key(Key::char('v')));
            }
            let mut now = s.now.0;
            while let Some(interval) = s.tick_interval() {
                if card(&s).is_some_and(|(card, _)| card.arm == Arm::Armed) {
                    break;
                }
                assert_eq!(
                    interval, TICK_MS,
                    "{motion:?} {focused} {whole}: the tick, not a second"
                );
                now += interval;
                at(&mut s, now);
            }
            assert_eq!(
                reduce(&mut s, Msg::Key(Key::char('y'))),
                [Effect::Decide {
                    id: 9,
                    decision: Decision::AllowOnce
                }],
                "{motion:?} focused {focused} whole {whole}: the card arms on the asked-for ticks"
            );
        }
    }

    #[test]
    fn an_armed_card_asks_for_the_clock_only_for_its_counter() {
        for (motion, focused) in [
            (Motion::Full, true),
            (Motion::Reduced, true),
            (Motion::Full, false),
        ] {
            let mut s = state(60, 12);
            s.motion = motion;
            s.window = Window::Seen.focus(focused);
            type_text(&mut s, "go");
            enter(&mut s);
            long_diff_approval(&mut s);
            let mut now = s.now.0;
            while card(&s).is_some_and(|(card, _)| card.arm != Arm::Armed) {
                now += TICK_MS;
                at(&mut s, now);
            }
            assert_eq!(
                s.tick_interval(),
                Some(600),
                "{motion:?} focused {focused}: an armed card moves nothing but its counter, which turns on its second"
            );
        }
    }

    #[test]
    fn a_resumed_session_starts_from_a_fresh_tree_and_gauge() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        event(&mut s, UiEvent::TurnStarted);
        usage(&mut s);
        ended(&mut s, Stop::Done);
        assert!(s.last_usage.is_some());
        let mut moved = tree_with_prompts();
        moved.active = NodeId(2);
        event(&mut s, UiEvent::TreeChanged { tree: moved });
        committed(&mut s);
        assert!(
            s.crumb_heat().is_some(),
            "the conversation moved within the old session, so its breadcrumb glows"
        );
        event(
            &mut s,
            UiEvent::Resumed {
                turns: 4,
                warm: Some(Tokens(0)),
                will_reread: Some(Tokens(9_000)),
                seconds: Some(4),
            },
        );
        assert!(s.last_usage.is_none(), "the old session's gauge goes");
        let mut other = tree_with_prompts();
        other.active = NodeId(2);
        event(&mut s, UiEvent::TreeChanged { tree: other });
        let lines = committed(&mut s);
        assert!(
            !lines.iter().any(|l| l.contains("switched")),
            "the new session's tree is no move within the old one: {lines:?}"
        );
        assert_eq!(
            s.crumb,
            Crumb::Cool,
            "and the old session's glow is out, the new tree's first move included"
        );
    }

    #[test]
    fn escape_cancels_an_edit() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert!(editing(&s).is_some(), "editing the active turn");
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        assert!(
            editing(&s).is_none() && s.composer.is_empty(),
            "escape leaves the edit and its text"
        );
    }

    #[test]
    fn the_session_list_resumes_by_effect() {
        let mut s = state(80, 20);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('o'))),
            [Effect::ListSessions],
            "control-o asks the core for the list"
        );
        let card = |id: u64| SessionCard {
            id: SessionId(id),
            title: format!("session {id}"),
            folder: "~/src".to_owned(),
            model: "m".to_owned(),
            age_secs: 60,
            turns: 2,
            tokens: Some(Tokens(900)),
            price: Price::default(),
        };
        event(
            &mut s,
            UiEvent::SessionsListed {
                sessions: vec![card(1), card(2)],
                left_out: LeftOut::default(),
            },
        );
        let (rows, frame) = screen(&s);
        assert!(
            frame.overlay && rows.iter().any(|r| r.starts_with("▸ session 1")),
            "the list opens on the newest: {rows:?}"
        );
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Down)));
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))),
            [Effect::Resume {
                session: SessionId(2)
            }],
            "enter resumes the selected session"
        );
        assert!(inline(&s), "and closes the list");
        type_text(&mut s, "q");
        enter(&mut s);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('o'))),
            [Effect::Bell],
            "not while a turn runs"
        );
    }

    #[test]
    fn a_glow_is_lit_by_a_move_cools_by_the_clock_and_never_lights_itself() {
        let moved = Crumb::moved(Mono(1_000), Motion::Full);
        assert_eq!(
            moved,
            Crumb::Glowing {
                since: Mono(1_000),
                heat: 6
            },
            "a move starts white-hot"
        );
        assert_eq!(
            Crumb::moved(Mono(1_000), Motion::Reduced),
            Crumb::Cool,
            "reduced motion has no glow to show"
        );
        let heats: Vec<Option<u8>> = (0..=CRUMB_GLOW_TICKS)
            .map(|ticks| moved.tick(Mono(1_000 + ticks * TICK_MS)).heat())
            .collect();
        assert_eq!(
            heats.first(),
            Some(&Some(6)),
            "no time has passed at the move's own tick"
        );
        assert_eq!(
            heats.last(),
            Some(&None),
            "after its ticks the glow is out: {heats:?}"
        );
        assert!(
            heats.iter().flatten().all(|heat| (5..=6).contains(heat)),
            "and until then it is between the ember's edge and white-hot: {heats:?}"
        );
        assert!(
            heats.windows(2).all(|pair| pair[0] >= pair[1]),
            "it only cools: {heats:?}"
        );
        assert_eq!(
            Crumb::Cool.tick(Mono(5_000)),
            Crumb::Cool,
            "the clock does not light a cool crumb"
        );
        assert_eq!(Crumb::Cool.heat(), None, "a cool crumb shows the ember");
    }

    fn moved_tree() -> TreeSnapshot {
        let mut tree = tree_with_prompts();
        tree.active = NodeId(2);
        tree
    }

    #[test]
    fn a_move_and_a_tick_in_either_order_differ_by_the_rule_that_time_enters_with_the_tick() {
        let nine = 9 * TICK_MS;
        let mut move_first = state(80, 20);
        event(
            &mut move_first,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        event(&mut move_first, UiEvent::TreeChanged { tree: moved_tree() });
        at(&mut move_first, nine);
        assert_eq!(
            move_first.crumb_heat(),
            Some(5),
            "a move, then nine ticks: it has cooled for nine ticks"
        );
        let mut tick_first = state(80, 20);
        event(
            &mut tick_first,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        at(&mut tick_first, nine);
        event(&mut tick_first, UiEvent::TreeChanged { tree: moved_tree() });
        assert_eq!(
            tick_first.crumb_heat(),
            Some(6),
            "nine ticks, then a move: it starts white-hot at the clock's last reading, since an event carries no time"
        );
    }

    #[test]
    fn a_second_move_while_the_glow_cools_lights_it_again() {
        let mut s = state(80, 20);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        let mut tree = moved_tree();
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        at(&mut s, 9 * TICK_MS);
        assert_eq!(s.crumb_heat(), Some(5), "the first move has cooled");
        tree.nodes.push(TreeNode {
            id: NodeId(9),
            parent: Some(NodeId(1)),
            label: "branch".to_owned(),
            turn: 2,
            tokens: Some(Tokens(1_500)),
            price: Price::default(),
            prompt: None,
        });
        tree.active = NodeId(9);
        event(&mut s, UiEvent::TreeChanged { tree });
        assert_eq!(
            s.crumb_heat(),
            Some(6),
            "a move to another branch glows white-hot again from this tick"
        );
    }

    #[test]
    fn a_resume_and_a_move_in_either_order() {
        let resumed = UiEvent::Resumed {
            turns: 4,
            warm: Some(Tokens(0)),
            will_reread: Some(Tokens(9_000)),
            seconds: Some(4),
        };
        let mut move_first = state(80, 20);
        event(
            &mut move_first,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        event(&mut move_first, UiEvent::TreeChanged { tree: moved_tree() });
        event(&mut move_first, resumed.clone());
        assert_eq!(
            move_first.crumb,
            Crumb::Cool,
            "a move, then another session: the old session's glow goes"
        );
        let mut resume_first = state(80, 20);
        event(&mut resume_first, resumed);
        event(
            &mut resume_first,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        assert_eq!(
            resume_first.crumb,
            Crumb::Cool,
            "another session, then its first tree: no move"
        );
        event(
            &mut resume_first,
            UiEvent::TreeChanged { tree: moved_tree() },
        );
        assert_eq!(
            resume_first.crumb_heat(),
            Some(6),
            "and a move within the new session glows"
        );
    }

    #[test]
    fn the_breadcrumb_glows_after_a_move_and_cools() {
        let mut s = state(80, 20);
        let mut tree = tree_with_prompts();
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        assert_eq!(s.crumb_heat(), None, "the first tree is no move");
        let mut stepped = tree.clone();
        stepped.nodes.push(TreeNode {
            id: NodeId(4),
            parent: Some(NodeId(3)),
            label: "next".to_owned(),
            turn: 4,
            tokens: Some(Tokens(9_000)),
            price: Price::default(),
            prompt: None,
        });
        stepped.active = NodeId(4);
        event(&mut s, UiEvent::TreeChanged { tree: stepped });
        assert_eq!(s.crumb_heat(), None, "a turn that steps forward is no move");
        assert!(committed(&mut s).is_empty(), "and leaves no mark");
        tree.active = NodeId(2);
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        assert_eq!(s.crumb_heat(), Some(6), "a move starts white-hot");
        assert_eq!(
            committed(&mut s),
            [
                "↪ switched to turn 2 · fix parser · next turn reloads up to 2.0k",
                ""
            ],
            "and the transcript says where it went and what the next turn reloads"
        );
        tree.nodes.push(TreeNode {
            id: NodeId(9),
            parent: Some(NodeId(1)),
            label: "branch".to_owned(),
            turn: 2,
            tokens: Some(Tokens(1_500)),
            price: Price::default(),
            prompt: None,
        });
        tree.active = NodeId(9);
        event(&mut s, UiEvent::TreeChanged { tree: tree.clone() });
        assert!(
            committed(&mut s).is_empty(),
            "a move to a new node is a branch: its fork rule speaks, not a switch line"
        );
        tree.active = NodeId(2);
        event(&mut s, UiEvent::TreeChanged { tree });
        assert_eq!(
            s.tick_interval(),
            Some(80),
            "and wants the clock while it cools"
        );
        at(&mut s, CRUMB_GLOW_TICKS * TICK_MS);
        assert_eq!(s.crumb_heat(), None, "cooled back to the ember");
        assert_eq!(s.tick_interval(), None, "and the clock can stop");
    }

    fn random_msg(rng: &mut Lcg) -> Msg {
        let words = [
            "alpha",
            "한글",
            "beta gamma",
            "e\u{301}",
            "```",
            "- x",
            "**b**",
            "a\nb",
            "\n\n",
            "`c`",
            "0123456789",
        ];
        let word = |rng: &mut Lcg| {
            words
                .get(rng.below(words.len()))
                .copied()
                .unwrap_or("x")
                .to_owned()
        };
        match rng.below(16) {
            0..=2 => Msg::Event(UiEvent::TextDelta { text: word(rng) }),
            3 => Msg::Event(UiEvent::ReasoningDelta { text: word(rng) }),
            4 => Msg::Event(UiEvent::ToolStarted {
                id: rng.below(3) as u64,
                name: "shell".to_owned(),
                command: Some(word(rng)),
            }),
            5 => Msg::Event(UiEvent::ToolFinished {
                id: rng.below(3) as u64,
                outcome: ToolOutcome::Done { exit: Some(0) },
                took_ms: None,
                images: Vec::new(),
                reason: Reason::Unsaid,
                change: None,
                read: None,
            }),
            6 => Msg::Event(UiEvent::ApprovalRequested {
                id: 1,
                tool: "t".to_owned(),
                ask: Ask::Other { summary: word(rng) },
                always: (rng.below(2) == 0).then(|| word(rng)),
                guard: None,
            }),
            7 => Msg::Event(UiEvent::TurnEnded {
                stop: if rng.below(2) == 0 {
                    Stop::Done
                } else {
                    Stop::Cancelled
                },
            }),
            8 => Msg::Event(UiEvent::Wait {
                kind: WaitKind::FirstToken,
                since: Mono(0),
            }),
            9 => Msg::Key(Key::char(word(rng).chars().next().unwrap_or('x'))),
            10 => Msg::Key(Key {
                code: KeyCode::Enter,
                mods: Mods {
                    shift: rng.below(2) == 0,
                    ctrl: false,
                    alt: false,
                },
            }),
            11 => Msg::Paste { text: word(rng) },
            12 => Msg::Resize {
                cols: u16::try_from(1 + rng.below(40)).unwrap_or(1),
                rows: u16::try_from(1 + rng.below(14)).unwrap_or(1),
            },
            13 => Msg::Tick {
                at: Mono(rng.below(100_000) as u64),
            },
            14 => Msg::Key(Key::plain(KeyCode::Backspace)),
            _ => Msg::Event(UiEvent::Refusal {
                reason: word(rng),
                next_step: word(rng),
            }),
        }
    }

    #[test]
    fn whatever_arrives_the_region_fits_the_terminal() {
        for seed in 1..=60u64 {
            let mut rng = Lcg(seed);
            let mut s = state(24, 8);
            for step in 0..150 {
                reduce(&mut s, random_msg(&mut rng));
                let (rows, frame) = screen(&s);
                assert!(
                    frame.rows <= s.rows,
                    "seed {seed} step {step}: region {} rows in a {} row terminal",
                    frame.rows,
                    s.rows
                );
                if let Some((x, y)) = frame.cursor {
                    assert!(
                        x < s.cols && y < frame.rows,
                        "seed {seed} step {step}: cursor ({x},{y}) outside the region {}x{}",
                        s.cols,
                        frame.rows
                    );
                }
                assert!(
                    rows.iter()
                        .all(|r| crate::width::display_width(r) <= s.cols),
                    "seed {seed} step {step}: a row is wider than the terminal: {rows:?}"
                );
            }
        }
    }

    fn armed_card(s: &mut State) {
        event(
            s,
            UiEvent::ApprovalRequested {
                id: 7,
                tool: "shell".to_owned(),
                ask: Ask::Command {
                    command: "cargo test".to_owned(),
                    folder: None,
                },
                always: None,
                guard: None,
            },
        );
        let armed = s.now.0 + crate::approval::ARM_MS;
        at(s, armed);
    }

    #[test]
    fn control_c_on_a_card_stops_the_turn_and_takes_the_card() {
        let mut s = state(60, 12);
        type_text(&mut s, "run");
        enter(&mut s);
        armed_card(&mut s);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            [Effect::Interrupt],
            "ctrl+c on the card asks the core to stop"
        );
        let (rows, frame) = screen(&s);
        assert!(
            !rows.iter().any(|r| r == "│  $ cargo test"),
            "the card goes: the core cancels the call it asked about: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("╺╺ stopping…")),
            "the status rule says the stop: {rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("choose") || r.contains("confirm")),
            "and no hint offers a choice: {rows:?}"
        );
        assert!(
            frame.cursor.is_some() && !s.holds_keys(),
            "the composer has the keys again"
        );
        assert!(
            reduce(&mut s, Msg::Key(Key::char('y'))).is_empty(),
            "y decides nothing: it is typed"
        );
    }

    #[test]
    fn a_call_asked_about_after_a_stop_shows_no_card() {
        let mut s = state(60, 12);
        type_text(&mut s, "run");
        enter(&mut s);
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc))),
            [Effect::Interrupt],
            "esc asks the core to stop"
        );
        armed_card(&mut s);
        let (rows, _) = screen(&s);
        assert!(
            !rows.iter().any(|r| r == "│  $ cargo test"),
            "a call the stop cancels asks nothing of the person: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("╺╺ stopping…")),
            "the stop is what the status rule says: {rows:?}"
        );
        assert!(!s.holds_keys(), "no card holds the keys");
    }

    #[test]
    fn a_card_closes_an_open_overlay_so_its_keys_decide() {
        for listed in [false, true] {
            let mut s = state(60, 12);
            event(
                &mut s,
                UiEvent::TreeChanged {
                    tree: tree_with_prompts(),
                },
            );
            type_text(&mut s, "run");
            enter(&mut s);
            if listed {
                event(
                    &mut s,
                    UiEvent::SessionsListed {
                        sessions: Vec::new(),
                        left_out: LeftOut::default(),
                    },
                );
            } else {
                reduce(&mut s, Msg::Key(Key::ctrl('t')));
                assert!(
                    s.tree_selection().is_some(),
                    "the tree opens over a running turn"
                );
            }
            assert!(screen(&s).1.overlay, "listed {listed}: the overlay is up");
            armed_card(&mut s);
            let (rows, frame) = screen(&s);
            assert!(
                !frame.overlay && rows.iter().any(|r| r == "│  $ cargo test"),
                "listed {listed}: the card closes the overlay and is in view: {rows:?}"
            );
            assert_eq!(s.tree_selection(), None, "listed {listed}: no tree is open");
            assert_eq!(
                reduce(&mut s, Msg::Key(Key::char('y'))),
                [Effect::Decide {
                    id: 7,
                    decision: Decision::AllowOnce
                }],
                "listed {listed}: y decides the call"
            );
            assert!(
                !s.holds_keys(),
                "listed {listed}: after it the composer has the keys"
            );
        }
    }

    #[test]
    fn a_turn_the_core_starts_ends_an_edit_in_progress() {
        let mut s = state(60, 12);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert!(
            screen(&s).0.iter().any(|r| r.starts_with("editing turn")),
            "editing the active turn"
        );
        event(&mut s, UiEvent::TurnStarted);
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        let (rows, _) = screen(&s);
        assert!(
            !rows.iter().any(|r| r.starts_with("editing turn")),
            "the edit ended with the turn that began over it: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r == "› add test please"),
            "its text stays in the composer: {rows:?}"
        );
        let effects = enter(&mut s);
        assert!(
            matches!(effects.as_slice(), [Effect::Submit { text }] if text == "add test please"),
            "and goes as a new message, not as an edit of a turn the conversation has moved past: {effects:?}"
        );
    }

    #[test]
    fn control_y_copies_the_answer_so_far_or_the_last_one() {
        let mut s = state(60, 12);
        let copy = |s: &mut State| reduce(s, Msg::Key(Key::ctrl('y')));
        assert_eq!(copy(&mut s), [Effect::Bell], "no answer yet: the bell");
        type_text(&mut s, "go");
        enter(&mut s);
        event(&mut s, delta("Hel"));
        assert_eq!(
            copy(&mut s),
            [Effect::Copy {
                text: "Hel".to_owned()
            }],
            "while a turn runs, its answer so far"
        );
        event(&mut s, delta("lo"));
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert_eq!(
            copy(&mut s),
            [Effect::Copy {
                text: "Hello".to_owned()
            }],
            "after it, the last answer"
        );
        type_text(&mut s, "again");
        enter(&mut s);
        assert_eq!(
            copy(&mut s),
            [Effect::Bell],
            "a new turn has no answer until its text comes"
        );
        event(
            &mut s,
            UiEvent::Refusal {
                reason: "context_full".to_owned(),
                next_step: "compact".to_owned(),
            },
        );
        assert_eq!(
            copy(&mut s),
            [Effect::Bell],
            "a refused turn leaves its own (empty) answer, not the one before it"
        );
    }

    #[test]
    fn a_stop_outlasts_whatever_the_core_sends_before_the_turn_ends() {
        let mut s = state(60, 12);
        type_text(&mut s, "run");
        enter(&mut s);
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        for (what, sent) in [
            (
                "a wait",
                UiEvent::Wait {
                    kind: WaitKind::FirstToken,
                    since: Mono(0),
                },
            ),
            ("output", delta("x")),
            (
                "a finished tool",
                UiEvent::ToolFinished {
                    id: 3,
                    outcome: ToolOutcome::Interrupted,
                    took_ms: None,
                    images: Vec::new(),
                    reason: Reason::Unsaid,
                    change: None,
                    read: None,
                },
            ),
            ("a wait's end", UiEvent::WaitEnded),
        ] {
            event(&mut s, sent);
            let (rows, _) = screen(&s);
            assert!(
                rows.iter().any(|r| r.starts_with("╺╺ stopping…")),
                "after {what} the status rule still says the stop: {rows:?}"
            );
        }
    }

    fn editing_from_the_tree() -> State {
        let mut s = state(60, 12);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert!(
            screen(&s).0.iter().any(|r| r.starts_with("editing turn")),
            "editing the active turn"
        );
        s
    }

    #[test]
    fn a_turn_restored_from_the_journal_leaves_an_edit_in_progress_as_it_was() {
        let mut s = editing_from_the_tree();
        event(
            &mut s,
            UiEvent::UserMessage {
                text: "other".to_owned(),
            },
        );
        event(&mut s, UiEvent::TurnRestored);
        event(&mut s, delta("An old answer."));
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.starts_with("editing turn")),
            "the status rule still names the edit: {rows:?}"
        );
        let effects = enter(&mut s);
        assert!(
            matches!(effects.as_slice(), [Effect::Edit { text, .. }] if text == "add test please"),
            "and Enter sends the edit as its branch: {effects:?}"
        );
    }

    fn editing_a_command_shaped_message() -> State {
        let mut s = state(60, 12);
        let mut tree = tree_with_prompts();
        tree.nodes[2].prompt = Some("/new topic".to_owned());
        event(&mut s, UiEvent::TreeChanged { tree });
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::char('e')));
        assert!(editing(&s).is_some(), "editing the active turn");
        s
    }

    fn play_a_restored_turn(s: &mut State) {
        event(
            s,
            UiEvent::UserMessage {
                text: "other".to_owned(),
            },
        );
        event(s, UiEvent::TurnRestored);
        event(s, delta("An old answer."));
        event(s, UiEvent::TurnEnded { stop: Stop::Done });
    }

    #[test]
    fn an_edit_s_status_rule_says_warm_where_the_session_list_does_for_every_price() {
        for reread in [None, Some(0), Some(1_000), Some(5_000)] {
            for kept in [None, Some(0), Some(1_000), Some(5_000), Some(9_000)] {
                let price = Price {
                    reread: reread.map(Tokens),
                    kept: kept.map(Tokens),
                    seconds: Some(3),
                };
                let mut s = state(80, 12);
                let mut tree = tree_with_prompts();
                tree.nodes[1].price = price;
                event(&mut s, UiEvent::TreeChanged { tree });
                reduce(&mut s, Msg::Key(Key::ctrl('t')));
                reduce(&mut s, Msg::Key(Key::char('e')));
                let (rows, _) = screen(&s);
                let rule = rows
                    .iter()
                    .find(|r| r.starts_with("editing turn"))
                    .cloned()
                    .unwrap_or_default();
                assert_eq!(
                    rule.contains("cached"),
                    price.held() == crate::event::Held::Warm,
                    "{price:?}: the rule says `{rule}`, the price is {:?}",
                    price.held()
                );
            }
        }
    }

    #[test]
    fn a_restored_turn_over_a_command_shaped_edit_keeps_its_text() {
        let mut s = editing_a_command_shaped_message();
        play_a_restored_turn(&mut s);
        assert!(editing(&s).is_some(), "the edit came back");
        assert_eq!(
            s.composer.text(),
            "/new topic",
            "the restored turn held the edit; it did not end it, so its text is not rewritten as a draft"
        );
        let effects = enter(&mut s);
        assert!(
            matches!(effects.as_slice(), [Effect::Edit { text, .. }] if text == "/new topic"),
            "and Enter sends the edit's text as it is: {effects:?}"
        );
    }

    #[test]
    fn a_session_opened_while_a_restored_turn_holds_an_edit_ends_it_and_its_text_is_a_draft() {
        let mut s = editing_a_command_shaped_message();
        event(
            &mut s,
            UiEvent::UserMessage {
                text: "other".to_owned(),
            },
        );
        event(&mut s, UiEvent::TurnRestored);
        event(
            &mut s,
            UiEvent::Resumed {
                turns: 1,
                warm: Some(Tokens(0)),
                will_reread: Some(Tokens(0)),
                seconds: None,
            },
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert!(
            editing(&s).is_none(),
            "another session's open ended the edit"
        );
        assert_eq!(
            s.composer.text(),
            "//new topic",
            "its text is a draft now, written so that Enter sends it as the message it was"
        );
        let effects = enter(&mut s);
        assert!(
            matches!(effects.as_slice(), [Effect::Submit { text }] if text == "/new topic"),
            "{effects:?}"
        );
    }

    #[test]
    fn a_turn_the_core_starts_over_a_command_shaped_edit_leaves_it_as_a_draft_that_sends_as_itself()
    {
        let mut s = editing_a_command_shaped_message();
        event(&mut s, UiEvent::TurnStarted);
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert!(
            editing(&s).is_none(),
            "the edit ended with the turn that began over it"
        );
        assert_eq!(s.composer.text(), "//new topic");
        let effects = enter(&mut s);
        assert!(
            matches!(effects.as_slice(), [Effect::Submit { text }] if text == "/new topic"),
            "{effects:?}"
        );
    }

    #[test]
    fn control_c_leaves_an_edit_and_takes_its_text_and_quits_only_after() {
        let mut s = editing_from_the_tree();
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            [],
            "ctrl+c on an edit leaves it; it does not quit"
        );
        let (rows, _) = screen(&s);
        assert!(
            !rows.iter().any(|r| r.starts_with("editing turn")),
            "the edit ended: {rows:?}"
        );
        assert!(s.composer.is_empty(), "and its text went with it");
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            Vec::<Effect>::new(),
            "on the empty composer that is left, the first ctrl+c asks for a second"
        );
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            [Effect::Quit],
            "and the second ctrl+c quits"
        );
    }

    #[test]
    fn a_wait_with_no_turn_running_starts_one() {
        let mut s = state(60, 12);
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::FirstToken,
                since: Mono(0),
            },
        );
        assert!(s.is_running(), "a wait is a turn's: one runs");
        assert_eq!(waiting(&s), Some(&WaitKind::FirstToken), "waiting for it");
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert!(!s.is_running(), "and the turn's end ends the wait with it");
    }

    #[test]
    fn a_card_outranks_the_core_s_wait_in_the_status_rule() {
        let mut s = state(60, 20);
        type_text(&mut s, "go");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::Wait {
                kind: WaitKind::Tool {
                    name: "shell".to_owned(),
                },
                since: Mono(0),
            },
        );
        armed_card(&mut s);
        let (rows, _) = screen(&s);
        assert!(
            rows.iter().any(|r| r.contains("waiting for your answer"))
                && !rows.iter().any(|r| r.contains("tool shell")),
            "the person is what the turn waits for now: {rows:?}"
        );
    }

    #[test]
    fn a_second_card_takes_the_first_one_s_place_inline() {
        let mut s = state(60, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        long_diff_approval(&mut s);
        reduce(&mut s, Msg::Key(Key::char('v')));
        assert!(!inline(&s), "the first card is shown whole");
        armed_card(&mut s);
        assert!(
            inline(&s) && card(&s).is_some_and(|(card, _)| card.id == 7),
            "the second card is up in its place, inline"
        );
    }

    #[test]
    fn a_session_list_that_arrives_over_a_card_rings_the_bell_and_the_card_keeps_the_keys() {
        let mut s = state(60, 12);
        type_text(&mut s, "go");
        enter(&mut s);
        armed_card(&mut s);
        assert_eq!(
            event(
                &mut s,
                UiEvent::SessionsListed {
                    sessions: Vec::new(),
                    left_out: LeftOut::default()
                }
            ),
            [Effect::Bell],
            "the list does not open over the card"
        );
        assert!(
            matches!(
                reduce(&mut s, Msg::Key(Key::char('y'))).as_slice(),
                [Effect::Decide { id: 7, .. }]
            ),
            "y still decides the card"
        );
    }

    #[test]
    fn messages_queued_behind_a_turn_go_one_turn_at_a_time() {
        let mut s = state(60, 12);
        type_text(&mut s, "first");
        enter(&mut s);
        for text in ["second", "third"] {
            type_text(&mut s, text);
            assert_eq!(enter(&mut s), [], "{text} waits behind the turn");
        }
        assert_eq!(
            event(&mut s, UiEvent::TurnEnded { stop: Stop::Done }),
            [Effect::Submit {
                text: "second".to_owned()
            }],
            "the turn's end sends the next one"
        );
        assert!(s.is_running(), "its turn runs");
        assert_eq!(queued(&s), ["third"], "and the rest waits behind it");
    }

    #[test]
    fn another_session_opening_ends_an_edit_before_its_transcript_is_drawn() {
        let mut s = editing_from_the_tree();
        event(
            &mut s,
            UiEvent::Opened {
                model: "m".to_owned(),
                engine: "e".to_owned(),
                folder: "~/w".to_owned(),
                held: Held::Empty,
            },
        );
        let (rows, _) = screen(&s);
        assert!(
            !rows.iter().any(|r| r.starts_with("editing turn")),
            "the edit was of the session left: {rows:?}"
        );
        assert!(
            matches!(enter(&mut s).as_slice(), [Effect::Submit { text }] if text == "add test please"),
            "its text goes as a message"
        );
    }

    fn opened() -> UiEvent {
        UiEvent::Opened {
            model: "m".to_owned(),
            engine: "e".to_owned(),
            folder: "~/w".to_owned(),
            held: Held::Empty,
        }
    }

    #[test]
    fn another_session_opening_takes_the_tree_away_and_an_open_tree_shows_the_new_one_once_read() {
        for open_first in [false, true] {
            let mut s = state(80, 24);
            event(
                &mut s,
                UiEvent::TreeChanged {
                    tree: tree_with_prompts(),
                },
            );
            if open_first {
                reduce(&mut s, Msg::Key(Key::ctrl('t')));
            }
            event(&mut s, opened());
            if !open_first {
                reduce(&mut s, Msg::Key(Key::ctrl('t')));
            }
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
            assert_eq!(
                s.tree_selection(),
                None,
                "the left session's tree is gone, open or not (open first: {open_first})"
            );
            assert!(
                reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter))).is_empty(),
                "Enter picks nothing of it (open first: {open_first})"
            );
            reduce(&mut s, Msg::Key(Key::ctrl('t')));
            event(
                &mut s,
                UiEvent::TreeChanged {
                    tree: tree_with_prompts(),
                },
            );
            assert_eq!(
                s.tree_selection(),
                Some(NodeId(3)),
                "the tree read for the opened session shows in the overlay up, on where it is"
            );
        }
    }

    #[test]
    fn the_keys_that_edit_and_the_enter_that_sends_are_told_apart_as_the_composer_takes_them() {
        for (key, edits) in [
            (Key::char('a'), true),
            (Key::plain(KeyCode::Enter), true),
            (Key::plain(KeyCode::Backspace), true),
            (Key::plain(KeyCode::Delete), true),
            (Key::ctrl('j'), true),
            (Key::ctrl('w'), true),
            (Key::ctrl('c'), false),
            (Key::ctrl('d'), false),
            (Key::ctrl('t'), false),
            (Key::plain(KeyCode::Esc), false),
            (Key::plain(KeyCode::Up), false),
            (Key::plain(KeyCode::Home), false),
            (Key::plain(KeyCode::Left), false),
        ] {
            assert_eq!(State::edits(key), edits, "{key:?} edits the text: {edits}");
        }
        let mut s = state(80, 24);
        let enter = Key::plain(KeyCode::Enter);
        assert!(!s.sends(enter), "an empty composer sends nothing");
        type_text(&mut s, "hi");
        assert!(s.sends(enter), "Enter sends the text");
        let newline = Key {
            code: KeyCode::Enter,
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
        };
        assert!(!s.sends(newline), "alt+enter makes a new line");
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        assert!(!s.sends(enter), "with the tree up, Enter is the tree's");
    }

    #[test]
    fn cache_break_draws_dim_rows_and_wraps_the_cause_on_narrow_terminals() {
        let mut s = state(100, 24);
        event(
            &mut s,
            UiEvent::CacheBreak {
                line: "prefix_break: request field reasoning_effort changed".to_owned(),
            },
        );
        let rows = committed(&mut s);
        assert!(
            rows.iter()
                .any(|row| row.contains("· prefix_break: request field reasoning_effort changed")),
            "wide terminal keeps the short break on one dim row: {rows:?}"
        );
        let mut narrow = state(66, 24);
        let long = "prefix_break: request prefix identical through 14 messages (48.2 KiB); reread happened on the server";
        event(
            &mut narrow,
            UiEvent::CacheBreak {
                line: long.to_owned(),
            },
        );
        let wrapped = committed(&mut narrow);
        assert!(
            wrapped.len() >= 2,
            "66 columns must wrap a long server-drop break instead of clipping it: {wrapped:?}"
        );
        assert!(
            wrapped.iter().all(|row| row.chars().count() <= 66),
            "every wrapped row must fit within 66 columns: {wrapped:?}"
        );
        let joined = wrapped
            .iter()
            .map(|row| row.trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            joined.contains("reread happened on the server"),
            "the wrapped dim rows must keep the full cause visible: {wrapped:?}"
        );
    }

    mod compaction;
    mod copy;
    mod edit_diff;
    mod editor;
    mod fold;
    mod keys;
    mod leftover;
    mod mcp;
    mod memory;
    mod mention;
    mod menu;
    mod modes;
    mod quiet;
    mod sandbox;
    mod show;
    mod stats;
    mod way_out;
}
