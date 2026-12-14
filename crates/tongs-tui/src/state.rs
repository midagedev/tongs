//! The state of the UI and the one function that changes it.
//!
//! `reduce(&mut State, Msg) -> Vec<Effect>` reads no clock and does no I/O: time is whatever the latest
//! [`Msg::Tick`] said, so a recorded log of messages gives the same state and the same frames every time. Lines that
//! became final while reducing wait in the state until [`commit`] hands them to the presenter, which writes each once
//! into the terminal's scrollback.
//!
//! What the UI is doing (a turn running, waiting, stopping or holding a tool call for the person, an edit, an open
//! overlay) is one value, [`Mode`], whose transitions are in [`mode`]; everything else here is what the screen shows
//! whatever the mode (the transcript's tail, the composer, the tree, the gauge).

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
use crate::approval::{Approval, Arm, CardView, transcript_diff_rows};
use crate::cards::{
    ForkNote, HookTags, MoveRead, Opening, THOUGHT_ROWS, Took, ToolEnd, apply_read_range,
    check_rows, compaction_rows, fold_row, fork_rows, header, hook_action_rows, hook_failed_rows,
    hook_note_row, info_rows, is_open_ended_read_range, move_read_row, note_row, opening_form,
    prompt_echo, reasoning_done, refusal_rows, resume_card, splash, split_read_range, stopped_line,
    switched_line, thought_head, thought_room, thought_rows, tool_done, tool_done_annotated,
    tool_done_read, tool_done_sized, tool_reason,
};
use crate::composer::{
    Composer, Earlier, KeyUse, Outcome, is_interrupt_key, key_use, opens_editor,
};
use crate::esc::Keys;
use crate::event::{
    Edited, Engine, Held, HookListing, HookRowKind, KeptTurn, McpListing, Mono, NodeId, ReadSpan,
    Reason, ShellEnd, SkillCommand, SkillListing, Stop, Tokens, ToolFilter, ToolOutcome,
    TreeSnapshot, UiEvent, UiImage, UiVerdict,
};
use crate::inspect::{InspectLog, InspectView};
use crate::mention::{Arrival, Files, Mention};
use crate::menu::OpenMenu;
use crate::meter::meter_rows;
use crate::msg::{Effect, Key, KeyCode, Msg, Notice};
use crate::permission::{ModeShown, SandboxShown, cycles_mode};
use crate::sessions::SessionsModel;
use crate::settle::{Settle, Settling};
use crate::shell::shell_rows;
use crate::show::{Row, Show, ShowKey, Thinking};
use crate::slash;
use crate::slash::rows::{engine_rows, hooks_rows, mcp_rows, memory_rows, skills_rows, stats_rows};
use crate::speed::{Figures, StatsCard};
use crate::status::{Motion, TICK_MS};
use crate::stream::{Layout, Stream};
use crate::style::{Depth, Palette, Theme};
use crate::text::Line;
use crate::todo::{End, TodoList};
use crate::tree::TreeModel;
use crate::view::{needed, plan};
pub(crate) use mode::{
    Activity, After, Compose, Editing, Ember, Mode, Overlay, Queued, Reasoning, Run, RunningTool,
    Stage, Work,
};
use mode::{Asked, EditFate, Ending, Finished, Keyed, Opened, Rule, Sent, Wanted};

/// What the UI needs to know before the first message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Terminal width in columns.
    pub cols: u16,
    /// Terminal height in rows.
    pub rows: u16,
    /// The colour theme.
    pub theme: Theme,
    /// How many colours the terminal has.
    pub depth: Depth,
    /// Whether things move.
    pub motion: Motion,
    /// How the terminal reports keys: the hint row names the key that adds a line from it.
    pub keys: Keys,
}

/// What the transcript's last committed piece was, for the blank row between prose and cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    /// Anything that brings its own spacing (a prompt, a meter, a card that ends with a blank).
    Spaced,
    /// The model's prose.
    Prose,
    /// A one-row card: a tool, a thought.
    Card,
}

/// Explicit state machine for stepping through the inline `/` command completion popup.
///
/// Storing the exact composer text (`for_text`) the pick belongs to makes stale selections across composer edits
/// statically impossible even if a caller does not explicitly reset it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum SlashPick {
    /// No row highlighted; bare `/` Tab remains a choice.
    #[default]
    Idle,
    /// Highlighted row `index` for exact composer text `for_text`.
    Picked { for_text: String, index: usize },
}

impl SlashPick {
    /// Returns the highlighted index when it matches the current composer `text` and fits in `0..count`.
    pub(crate) fn index_for(&self, text: &str, count: usize) -> Option<usize> {
        match self {
            Self::Picked { for_text, index } if for_text == text && *index < count => Some(*index),
            Self::Idle | Self::Picked { .. } => None,
        }
    }

    /// Moves down one entry (entering at 0 when [`SlashPick::Idle`] or stale for `text`).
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

    /// Moves up one entry (clamping at 0).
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

    /// Resets back to [`SlashPick::Idle`].
    pub(crate) fn reset(&mut self) {
        *self = Self::Idle;
    }
}

/// Milliseconds between ticks while only an elapsed counter changes: it shows whole seconds.
const COUNTER_MS: u64 = 1_000;

/// Ticks a breadcrumb glows after the conversation moves to another node.
pub(crate) const CRUMB_GLOW_TICKS: u64 = 12;

/// Ticks a theme-switch horizon shimmer lasts before settling back to idle (`8 * 80 ms = 640 ms`).
pub(crate) const THEME_PULSE_TICKS: u64 = 8;

/// Explicit one-shot state machine for the horizon shimmer played on interactive theme changes.
///
/// Self-terminates back to [`ThemePulse::Still`] after [`THEME_PULSE_TICKS`] ticks so an idle UI returns to zero
/// clock wakeups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ThemePulse {
    /// Quiet; no clock needed.
    #[default]
    Still,
    /// Sweep across the status rule started at `since`.
    Shimmer { since: Mono },
}

impl ThemePulse {
    /// Starts a one-shot shimmer at `now` under full motion; reduced motion stays [`ThemePulse::Still`].
    pub(crate) const fn start(now: Mono, motion: Motion) -> Self {
        match motion {
            Motion::Full => Self::Shimmer { since: now },
            Motion::Reduced => Self::Still,
        }
    }

    /// Advances to `now`, settling back to [`ThemePulse::Still`] once [`THEME_PULSE_TICKS`] have elapsed.
    pub(crate) fn tick(self, now: Mono) -> Self {
        match self {
            Self::Still => Self::Still,
            Self::Shimmer { since } if now.since(since) / TICK_MS >= THEME_PULSE_TICKS => {
                Self::Still
            }
            Self::Shimmer { since } => Self::Shimmer { since },
        }
    }

    /// Whether the shimmer is still moving.
    pub(crate) const fn is_active(self) -> bool {
        matches!(self, Self::Shimmer { .. })
    }

    /// Current sweep step in `1..=THEME_PULSE_TICKS`, or `None` when still.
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

/// The breadcrumb's glow: white-hot when the conversation moves to another node, then cooling back to the ember.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Crumb {
    /// At the ember.
    #[default]
    Cool,
    /// Glowing since the move.
    Glowing {
        /// When the conversation moved.
        since: Mono,
        /// The glow's step of the heat scale as of the last clock reading.
        heat: u8,
    },
}

impl Crumb {
    /// The conversation moved at `now`: it glows, except with reduced motion, whose animations are all end states.
    fn moved(now: Mono, motion: Motion) -> Crumb {
        match motion {
            Motion::Full => Crumb::lit(now, now),
            Motion::Reduced => Crumb::Cool,
        }
    }

    /// The clock reads `now`: the glow has cooled a step, or all the way.
    fn tick(self, now: Mono) -> Crumb {
        match self {
            Crumb::Cool => Crumb::Cool,
            Crumb::Glowing { since, .. } => Crumb::lit(since, now),
        }
    }

    /// The step of the heat scale, `None` at the ember.
    fn heat(self) -> Option<u8> {
        match self {
            Crumb::Cool => None,
            Crumb::Glowing { heat, .. } => Some(heat),
        }
    }

    /// The glow of a move at `since`, read at `now`: a step from white-hot (6) down toward the ember, or cool once it
    /// has lasted its ticks.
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

/// One request's reuse counts and how they compare with the floor (`None`: no floor to compare with).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reuse {
    pub(crate) reused: Tokens,
    pub(crate) reread: Tokens,
    pub(crate) verdict: Option<UiVerdict>,
}

/// What a [`Msg::Tick`] did to what the view shows: the fact a runtime draws a frame on, so the last frame of a
/// movement is drawn though the clock is no longer asked for after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "a tick that changed the screen asks for a frame, the last of a movement included: dropping it loses that frame"]
pub enum Ticked {
    /// Something that moves with the time was moving before the tick or moves after it: the screen at the tick's
    /// instant may differ from the one drawn before. The tick that ends a movement is one of these, and its frame is
    /// the movement's last.
    Changed,
    /// Nothing on screen moves with the time, before the tick or after it: the screen is as it was.
    Same,
}

/// What the rows put in the transcript end with, as far as the next piece's spacing is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    /// A blank row, or nothing put yet: there is nothing to space from.
    Blank,
    /// A row with something on it.
    Text,
}

impl Tail {
    /// What a transcript that ends with `row` ends with.
    fn of(row: &Line) -> Tail {
        if row.is_empty() {
            Tail::Blank
        } else {
            Tail::Text
        }
    }
}

/// Whether `name` is one of the lookup tools whose consecutive ok calls fold into one row.
pub(crate) fn is_foldable_tool(name: &str) -> bool {
    matches!(name, "read" | "list" | "grep")
}

/// An open run of consecutive ok calls of one lookup tool (`read`, `list`, `grep`), held in the live region until
/// another event closes it and commits one transcript row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fold {
    /// The tool's name (`read`, `list`, or `grep`).
    pub(crate) tool: String,
    /// Raw targets of the calls in order of arrival.
    pub(crate) targets: Vec<String>,
    /// Number of calls folded in this run.
    pub(crate) calls: u32,
    /// Sum of elapsed milliseconds across calls in this run.
    pub(crate) took_ms: u64,
    /// Leading cell indent for the committed and live row.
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

    /// Renders this fold in its committed form: today's single-call row for one call, and the `×N` fold row from two.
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

/// Everything the UI knows.
#[derive(Debug)]
pub struct State {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    /// Rows the live region holds, from the transcript's end down: the whole screen at first, so the composer sits
    /// on the terminal's last rows from the first frame. Committed lines take rows from it and nothing else does, so
    /// the composer never rides up when a card closes; what the region does not need is blank, above the status rule.
    pub(crate) held: u16,
    pub(crate) palette: Palette,
    pub(crate) motion: Motion,
    /// How the terminal reports keys, which decides the words for the key that adds a line.
    pub(crate) keys: Keys,
    /// What the person chose to see ([`UiEvent::ShowIs`]); everything until told otherwise.
    pub(crate) show: Show,
    /// The todo list as the host told it, and whether the session has the tool ([`UiEvent::Todo`] with a
    /// [`crate::todo::TodoChange::Is`]). Whether a run is
    /// working on it is the running turn's ([`Run::todo`]).
    pub(crate) todo: Todo,
    /// Whether `Ctrl-E` holds the live thought open in place, with every row the screen has ([`State::thought_all`]).
    /// It folds when the thought ends.
    pub(crate) thought_all: bool,
    pub(crate) now: Mono,
    /// Whether the person sees the window, and whether a card has called them since they looked away
    /// ([`Window`]): what the clock's pace and the notices read.
    window: Window,
    /// Whether the composer is lent to the person's editor, and what it held then ([`Lent`]).
    lent: Lent,
    /// What the UI is doing: the one phase every key, frame and event reads.
    pub(crate) mode: Mode,
    pub(crate) stream: Stream,
    /// The served model, from the header, for the status line.
    pub(crate) model: Option<String>,
    /// The engine that serves it, from the header, for `/model`.
    engine: Option<String>,
    /// The permission mode the status rule shows: what the host said last ([`UiEvent::ModeIs`]); nothing before it.
    pub(crate) shown_mode: ModeShown,
    /// What the status rule says of the sandbox: what the host said last ([`UiEvent::SandboxIs`]); nothing before it.
    pub(crate) shown_sandbox: SandboxShown,
    /// The engines the config file names, for `/model`: set once by [`UiEvent::Engines`], whatever session is open.
    engines: Vec<Engine>,
    /// The engine of the config file the chat was started on, for `/model`: set with them.
    chosen: Option<String>,
    /// The loaded Agent Skills invocable as `/<name> [text]`, set once by [`UiEvent::Skills`].
    skills: Vec<SkillCommand>,
    /// How much of the context window is in use, and the window when known.
    pub(crate) context: Option<(Tokens, Option<Tokens>)>,
    /// The images the next request carries that the figure above does not count; shown beside it (`+2 images (counted by
    /// the engine)`) until the engine's next report does.
    pub(crate) uncounted_images: u32,
    /// The session's title, when the core names it, for the status line.
    pub(crate) title: Option<String>,
    /// Current git branch (or short detached SHA) discovered at chat start, if inside a git repository.
    pub(crate) git_branch: Option<String>,
    /// Loaded project instructions file name (`AGENTS.md` / `CLAUDE.md`), if any.
    pub(crate) project_file: Option<String>,
    /// The last turn's reuse, for the gauge under the composer.
    pub(crate) last_usage: Option<Reuse>,
    /// The last turn's answer, for a copy while no turn runs.
    last_answer: String,
    pub(crate) composer: Composer,
    /// The phase of the work folder's file list, which the `@` mention offers ([`Files`]).
    files: Files,
    /// The phase of the `@` mention at the composer's caret ([`Mention`]).
    mention: Mention,
    /// Lines the composer's history gained that the host has not taken yet ([`State::take_remembered`]).
    remembered: Vec<String>,
    /// Where the prompts of earlier chats stand ([`Earlier`]): read by the Up and Ctrl-R that find nothing yet, and by the
    /// hint row.
    earlier: Earlier,
    pub(crate) tree: TreeModel,
    /// Bounded session inspector log recording thoughts, tool runs, and shell outputs (`Ctrl-X`, `/inspect`).
    pub(crate) inspect: InspectLog,
    pub(crate) settle: Option<Settle>,
    /// The breadcrumb's glow, lit when the conversation moves to another node.
    pub(crate) crumb: Crumb,
    /// One-shot horizon shimmer after switching or previewing a colour scheme.
    pub(crate) theme_pulse: ThemePulse,
    last: Last,
    /// The menu that is open, if one ([`OpenMenu`]).
    pub(crate) menu: Option<OpenMenu>,
    /// How many rows of the answer the person last asked for are above the top of the screen, 0 when none or once a key
    /// was pressed: the view says so in one dim line ([`crate::layout`]).
    pub(crate) above: u16,
    /// Explicit selection state for the inline `/` command completion popup.
    pub(crate) slash_pick: SlashPick,
    /// Open run of consecutive ok lookup calls (`read`, `list`, `grep`), drawn first in the live region until closed.
    pub(crate) fold: Option<Fold>,
    pending: Vec<Line>,
    /// What the last row put in the transcript is, whether it has left for the scrollback or waits in `pending`
    /// ([`State::put`] is the one writer); [`State::ends_with_text`] is the one reader, which counts the settle slot
    /// too.
    tail: Tail,
}

impl State {
    /// A fresh state for a terminal of the configured size.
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
            now: Mono(0),
            window: Window::Seen,
            lent: Lent::Held,
            mode: Mode::default(),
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
            project_file: None,
            last_usage: None,
            last_answer: String::new(),
            composer: Composer::default(),
            files: Files::default(),
            mention: Mention::default(),
            remembered: Vec::new(),
            earlier: Earlier::default(),
            tree: TreeModel::default(),
            inspect: InspectLog::default(),
            thought_all: false,
            settle: None,
            crumb: Crumb::Cool,
            theme_pulse: ThemePulse::Still,
            last: Last::Spaced,
            menu: None,
            above: 0,
            slash_pick: SlashPick::Idle,
            fold: None,
            pending: Vec::new(),
            tail: Tail::Blank,
        }
    }

    /// Lets go of the rows the live region holds beyond what it shows, so the last frame ends right under the
    /// transcript and the shell's prompt follows it.
    ///
    /// Until then the region reaches from the transcript's end to the terminal's last row: it starts as the whole
    /// screen, a committed line takes one row from it, and a taller terminal gives it the new rows.
    pub fn release(&mut self) {
        self.flush_menu();
        self.held = 0;
    }

    /// Whether a turn is running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        match self.mode {
            Mode::Running(_) => true,
            Mode::Idle { .. } => false,
        }
    }

    /// What the chat asks of the person now, for the terminal's title: a card waits, a run works, or nothing runs.
    #[must_use]
    pub fn attention(&self) -> crate::title::Attention {
        use crate::title::Attention;
        match &self.mode {
            Mode::Running(run) if run.card().is_some() => Attention::Asking,
            Mode::Running(_) => Attention::Working,
            Mode::Idle { .. } => Attention::Idle,
        }
    }

    /// The session's title, when the core named it.
    #[must_use]
    pub fn session_title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The breadcrumb's glow as of the last tick: a step of the heat scale, `None` once it has cooled to the ember.
    pub(crate) fn crumb_heat(&self) -> Option<u8> {
        self.crumb.heat()
    }

    fn animating(&self) -> bool {
        self.settle.is_some()
            || self.crumb_heat().is_some()
            || self.mode.cooling()
            || self.theme_pulse.is_active()
    }

    /// The clock reads `at`: every movement is at the step of that instant, and the last frame of each is final. Says
    /// whether the screen may differ from the one drawn before.
    #[must_use = "the fact says whether a frame is owed: `Msg::Tick` returns it as `Effect::Redraw`"]
    pub(crate) fn tick(&mut self, at: Mono) -> Ticked {
        let moving = self.tick_interval().is_some();
        self.now = self.now.max(at);
        self.crumb = self.crumb.tick(self.now);
        self.theme_pulse = self.theme_pulse.tick(self.now);
        self.mode.tick(self.now);
        if self
            .settle
            .as_ref()
            .is_some_and(|settle| settle.is_done(self.now))
        {
            self.commit_settle();
        }
        if moving || self.tick_interval().is_some() {
            Ticked::Changed
        } else {
            Ticked::Same
        }
    }

    /// Every movement reaches its end state at once, as if the clock had run out: the meter is committed, the
    /// breadcrumb is at its ember and a turn that ended well has its words, the cooling over. The last frame of a
    /// session shows these, not a step on the way.
    pub(crate) fn end_motion(&mut self) {
        self.commit_settle();
        self.crumb = Crumb::Cool;
        self.theme_pulse = ThemePulse::Still;
        self.mode.cooled();
    }

    /// Milliseconds from the UI's clock until the runtime should send the next [`Msg::Tick`], or `None` when nothing on
    /// screen changes with time. The ember moves every tick and so do the animations. With reduced motion, in a
    /// window that lost focus, or while the person decides (nothing moves on their turn), only the elapsed
    /// counters change: a turn's counters turn on the second, so the answer there is the time to the next whole second
    /// of whichever counter on screen turns first, and the counter's text changes at the tick it asked for. An overlay
    /// does not move.
    #[must_use]
    pub fn tick_interval(&self) -> Option<u64> {
        let (moving, run) = match &self.mode {
            Mode::Idle {
                overlay: Overlay::Closed,
                ..
            } => (self.animating(), None),
            Mode::Idle {
                overlay: Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_),
                ..
            } => (false, None),
            Mode::Running(run) => match &run.activity {
                // A card arms on the clock (`ARM_MS`): until it has, the clock runs at the tick whatever the motion,
                // the focus or an open whole view, or its keys would stay dead.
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
                    overlay: Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_),
                    ..
                } => (false, None),
            },
        };
        if !moving {
            return None;
        }
        if self.motion == Motion::Full && self.window.seen() {
            return Some(TICK_MS);
        }
        Some(run.map_or(COUNTER_MS, |run| self.to_next_second(run)))
    }

    /// Milliseconds from the clock to the next whole second of any elapsed counter the running turn shows: the status
    /// line's, a running tool's, the thinking row's. With none, a second.
    fn to_next_second(&self, run: &Run) -> u64 {
        let status = match &run.activity {
            Activity::Free {
                stage: Stage::Waiting { since, .. },
                ..
            } => Some(*since),
            Activity::Free {
                stage: Stage::Working,
                ..
            } => Some(run.since),
            Activity::Free {
                stage: Stage::Stopping,
                ..
            } => None,
            Activity::Deciding { card, .. } => Some(card.since),
        };
        status
            .into_iter()
            .chain(run.tools.iter().map(|tool| tool.since))
            .chain(run.reasoning.iter().map(|thought| thought.since))
            .map(|since| COUNTER_MS - self.now.since(since) % COUNTER_MS)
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

    /// Lines that are final: any buffered streaming text settles first so transcript order matches eager layout, then
    /// whatever is settling goes in its end state, so the transcript's order never depends on timing.
    fn push_lines(&mut self, lines: impl IntoIterator<Item = Line>) {
        if self.stream.is_dirty() {
            self.settle_stream();
        }
        self.push_lines_settled(lines);
    }

    fn push_lines_settled(&mut self, lines: impl IntoIterator<Item = Line>) {
        self.commit_settle();
        self.put(lines);
    }

    /// Puts rows in the transcript: they wait in `pending` for the next commit, and the last of them is what the
    /// transcript ends with from now on, however many frames it takes to draw them. The one writer of `pending` and of
    /// [`State::tail`].
    fn put(&mut self, rows: impl IntoIterator<Item = Line>) {
        self.flush_menu();
        self.write(rows);
    }

    fn write(&mut self, rows: impl IntoIterator<Item = Line>) {
        for row in rows {
            self.tail = Tail::of(&row);
            self.pending.push(row);
        }
    }

    /// Whether the transcript ends with a row that has something on it: its last row as it will stand once the slot
    /// commits, so what settles in the slot is the last row while it settles, as it is after. The one answer to "what
    /// was put last", whatever mix of drawn, waiting and settling rows holds it.
    fn ends_with_text(&self) -> bool {
        let slot = self.settle.as_ref().and_then(|settle| {
            settle
                .rows(None, self.cols, self.palette)
                .last()
                .map(Tail::of)
        });
        slot.unwrap_or(self.tail) == Tail::Text
    }

    fn commit_settle(&mut self) {
        if let Some(settle) = self.settle.take() {
            let rows = settle.rows(None, self.cols, self.palette);
            self.put(rows);
        }
    }

    /// Starts an animation that ends in final lines; with reduced motion the end state is final at once.
    fn settle(&mut self, what: Settling) {
        self.commit_settle();
        let settle = Settle {
            what,
            since: self.now,
        };
        if self.motion == Motion::Full {
            self.settle = Some(settle);
        } else {
            self.put(settle.rows(None, self.cols, self.palette));
        }
    }

    /// Re-fits the open block of the streaming message to the room the screen has now, doing nothing when the stream is
    /// empty or already settled at this layout.
    pub(crate) fn settle_stream(&mut self) {
        if self.stream.is_empty() {
            return;
        }
        let layout = self.stream_layout();
        let lines = self.stream.relayout(layout);
        if !lines.is_empty() {
            self.push_lines_settled(lines);
        }
    }

    fn flush_stream(&mut self) {
        if self.stream.is_empty() {
            self.commit_settle();
            return;
        }
        let layout = self.stream_layout();
        let lines = self.stream.finish(layout);
        self.push_lines_settled(lines);
    }

    /// Commits any open lookup fold into the transcript before a closing event is handled.
    pub(super) fn close_fold(&mut self) {
        if let Some(fold) = self.fold.take() {
            let line = fold.line(self.cols, self.palette);
            self.push_cards([line]);
        }
    }

    /// Ends the prose so a card can follow it, with a blank row between the two.
    fn card_follows(&mut self) {
        self.close_fold();
        self.flush_reasoning();
        self.flush_stream();
        if self.last == Last::Prose {
            self.push_lines([Line::new()]);
        }
        self.last = Last::Card;
    }

    /// Commits one-row cards; prose after them starts below a blank row.
    fn push_cards(&mut self, lines: impl IntoIterator<Item = Line>) {
        if self.last == Last::Prose {
            self.flush_stream();
            self.push_lines([Line::new()]);
        }
        self.push_lines(lines);
        self.last = Last::Card;
    }

    /// Commits lines that bring their own spacing.
    fn push_spaced(&mut self, lines: impl IntoIterator<Item = Line>) {
        self.close_fold();
        self.push_lines(lines);
        self.last = Last::Spaced;
    }

    /// Moves the mode by one transition.
    fn step(&mut self, transition: impl FnOnce(Mode, Mono) -> Mode) {
        self.mode = transition(mem::take(&mut self.mode), self.now);
    }

    /// Moves the mode by one transition that can end the edit of an earlier message, as the transition says
    /// ([`EditFate`]): an edit it ended leaves its text in the composer as a draft ([`State::edit_text_becomes_a_draft`]).
    fn step_over_edit(&mut self, transition: impl FnOnce(Mode, Mono) -> (Mode, EditFate)) {
        let (mode, fate) = transition(mem::take(&mut self.mode), self.now);
        self.mode = mode;
        self.edit_fate(fate);
    }

    /// What the composer's text is after a transition said what became of the edit.
    fn edit_fate(&mut self, fate: EditFate) {
        match fate {
            EditFate::Untouched => {}
            EditFate::Ended => self.edit_text_becomes_a_draft(),
        }
    }

    /// The running turn's thought, ended: it collapses into one row in the transcript.
    fn flush_reasoning(&mut self) {
        let reasoning = match &mut self.mode {
            Mode::Running(run) => run.reasoning.take(),
            Mode::Idle { .. } => None,
        };
        if let Some(reasoning) = reasoning {
            self.thought_row(&reasoning);
        }
    }

    ///
    /// Shown whole, the thought's head row says how long it took and how many earlier lines the scrollback does not
    /// hold, and its last rows stand under it, dim and italic; shown as one row, the row says its first line.
    fn thought_row(&mut self, reasoning: &Reasoning) {
        // The thought is final: what `Ctrl-E` held open folds.
        self.thought_all = false;
        if reasoning.full().trim().is_empty() {
            return;
        }
        let took = self.now.since(reasoning.since);
        self.inspect
            .push_thought(reasoning.full(), reasoning.lines(), took);
        let lines = match self.show.thinking() {
            Thinking::Full => {
                let mut rows = thought_rows(reasoning.full(), self.cols, self.palette);
                let cut = rows.len().saturating_sub(THOUGHT_ROWS);
                let kept = rows.split_off(cut);
                let earlier = cut.saturating_add(reasoning.dropped());
                std::iter::once(thought_head(took, earlier, self.cols, self.palette))
                    .chain(kept)
                    .collect()
            }
            Thinking::Line => vec![reasoning_done(
                reasoning.headline(),
                reasoning.lines(),
                took,
                self.cols,
                self.palette,
            )],
            Thinking::Off => return,
        };
        self.push_cards(lines);
    }

    /// The lines the composer's history gained since the last call, oldest first, for the host to keep across chats: a line
    /// that was sent, queued or run as a command and that the history did not already end with. It is not an
    /// [`Effect`]: it is asked for after any message, and a host that keeps no history never asks.
    #[must_use]
    pub fn take_remembered(&mut self) -> Vec<String> {
        mem::take(&mut self.remembered)
    }

    /// Whether an overlay or a waiting tool call holds the keys: the host's key router sends keys to the UI first
    /// while this is true.
    #[must_use]
    pub fn holds_keys(&self) -> bool {
        match self.mode.overlay() {
            Some(Overlay::Closed) => false,
            Some(Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_)) | None => true,
        }
    }

    /// Whether `key` ends the chat if it comes now: Ctrl-D on an empty composer, or Ctrl-C on an empty composer with
    /// no turn running and no edit open, while the composer has the keys (no overlay up, no card waiting). The
    /// composer quits by this rule; a host that holds keys back while it waits for something asks it, so a quit is
    /// never held behind them.
    #[must_use]
    pub fn quits(&self, key: Key) -> bool {
        let empty = matches!(self.mode.overlay(), Some(Overlay::Closed))
            && self.composer.is_empty()
            && !self.composer.is_searching();
        let idle = match self.mode {
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            } => true,
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            }
            | Mode::Running(_) => false,
        };
        match key.code {
            KeyCode::Char('d') if key.mods.ctrl => empty,
            KeyCode::Char('c') if key.mods.ctrl => empty && idle,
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

    /// Whether `key`, given to the composer, changes or sends its text: a character, Enter (a send, or a new line with
    /// Shift or Alt), Backspace, Delete, and the chords that insert or delete (Ctrl-J, Ctrl-U, Ctrl-K, Ctrl-W). A host
    /// that holds keys back asks it of what it holds (a paste changes the text too), without the screen: it says what
    /// the key is, not what it does where it lands. The composer's own table answers ([`key_use`]). Up and Down are not
    /// here (they move in a list as well); [`State::recalls`] says them.
    #[must_use]
    pub fn edits(key: Key) -> bool {
        matches!(key_use(key), Some(KeyUse::Edits | KeyUse::Sends))
    }

    /// Whether `key`, given to the composer, may put another text in it: Up and Down, which walk the prompt history and
    /// take a queued message back where the text has no row to move to. Where the key lands decides, and a host that
    /// holds keys back does not know that, so a quit it judged against the screen waits behind one
    /// ([`KeyUse::Recalls`]).
    #[must_use]
    pub fn recalls(key: Key) -> bool {
        key_use(key) == Some(KeyUse::Recalls)
    }

    /// Whether `key` sends the composer's text if it comes now: the key the composer's table says sends ([`key_use`]:
    /// Enter without Shift or Alt) while the composer has the keys (no overlay up, no card waiting) and holds text. It
    /// starts a turn, or is queued behind the one running.
    #[must_use]
    pub fn sends(&self, key: Key) -> bool {
        key_use(key) == Some(KeyUse::Sends)
            && matches!(self.mode.overlay(), Some(Overlay::Closed))
            && !self.composer.is_empty()
            && !self.composer.is_searching()
    }

    /// Whether `key` interrupts something if it comes now: an interrupt key ([`is_interrupt_key`]) while a turn runs and
    /// the composer has the keys (no overlay up, no card waiting). With nothing running Esc does nothing and Ctrl-C
    /// clears the text or quits, which a key typed before the screen was seen must not do.
    #[must_use]
    pub fn interrupts(&self, key: Key) -> bool {
        is_interrupt_key(key)
            && !self.composer.is_searching()
            && matches!(
                &self.mode,
                Mode::Running(run) if matches!(run.activity, Activity::Free { overlay: Overlay::Closed, .. })
            )
    }

    /// The node the tree overlay has selected, while the tree overlay is open: a host that adds a key of its own to
    /// the tree (a retry) reads which node it names here, and never feeds the UI a key to find out.
    #[must_use]
    pub fn tree_selection(&self) -> Option<NodeId> {
        match self.mode.overlay() {
            Some(Overlay::Tree) => self.tree.selected_id(),
            Some(Overlay::Closed | Overlay::Sessions(_) | Overlay::Inspect(_)) | None => None,
        }
    }

    /// Whether the tree overlay is open, with a tree in it or not.
    #[must_use]
    pub fn tree_open(&self) -> bool {
        match self.mode.overlay() {
            Some(Overlay::Tree) => true,
            Some(Overlay::Closed | Overlay::Sessions(_) | Overlay::Inspect(_)) | None => false,
        }
    }

    /// The node the person moved the tree overlay's selection to, while the overlay is open; `None` while the
    /// selection still follows the active node (where the conversation is), which it does until the person moves it,
    /// across new reads of the tree. A host that binds a key of its own to the selection reads here whether the
    /// person chose a node or left it where the conversation is.
    #[must_use]
    pub fn tree_chosen(&self) -> Option<NodeId> {
        match self.mode.overlay() {
            Some(Overlay::Tree) => self.tree.chosen_id(),
            Some(Overlay::Closed | Overlay::Sessions(_) | Overlay::Inspect(_)) | None => None,
        }
    }

    /// Commits the rows of tools still running when their turn ended: each was interrupted.
    fn finish_tools(&mut self, tools: Vec<RunningTool>) {
        self.close_fold();
        for tool in tools {
            let took = self.now.since(tool.since);
            let line = tool_done(
                &tool.name,
                tool.command.as_deref(),
                &ToolEnd::Outcome(ToolOutcome::Interrupted),
                Took::Clock(took),
                &[],
                self.cols,
                self.palette,
            );
            self.push_cards([line]);
        }
    }

    /// The live pieces of a turn that ended, final in order: its thought, its prose, its tools.
    fn end_live(&mut self, reasoning: Option<Reasoning>, tools: Vec<RunningTool>) {
        self.close_fold();
        if let Some(reasoning) = reasoning {
            self.thought_row(&reasoning);
        }
        self.flush_stream();
        self.finish_tools(tools);
    }

    /// A tool call starts: its row opens under whatever the turn has shown so far.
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

    /// Records a `pre_tool` argument rewrite on the open tool call `id`.
    fn tool_rewritten(&mut self, id: u64, hook: String, command: Option<String>) {
        self.mode.tool_rewritten(id, hook, command);
    }

    /// Records a `post_tool` result filter on the open tool call `id`.
    fn tool_filtered(&mut self, id: u64, filter: ToolFilter) {
        self.mode.tool_filtered(id, filter);
    }

    /// A tool call ends: its row is final, and a call that failed is followed by one dim row that says why, when the
    /// host knows. A Done-ok write or edit with an applied diff is followed by up to 8 indented diff rows (and a dim
    /// cut row when more lines exist). All rows are transcript rows (they scroll, and no live row gives way to them).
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
        let said = outcome.says_why().then(|| reason.line()).flatten();
        let rows = if let Some(mut tool) = started {
            let ok = matches!(
                outcome,
                ToolOutcome::Done {
                    exit: None | Some(0)
                }
            );
            let mut first_lines = None;
            if ok && images.is_empty() {
                match read {
                    Some(ReadSpan::Range { first, last }) => {
                        if let Some(cmd) = tool.command.as_deref().filter(|c| !c.is_empty()) {
                            tool.command = Some(apply_read_range(cmd, first, last));
                        }
                    }
                    Some(ReadSpan::Lines { lines }) => {
                        if let Some(cmd) = tool.command.as_deref() {
                            if is_open_ended_read_range(cmd) {
                                tool.command = Some(apply_read_range(cmd, 1, lines));
                            } else if split_read_range(cmd).1.is_none() {
                                first_lines = Some(lines);
                            }
                        }
                    }
                    None => {}
                }
            }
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
            let end = ToolEnd::Outcome(outcome);
            let command = tool.command.as_deref();
            let tags = HookTags {
                rewritten: tool.rewritten.as_deref(),
                filtered: tool.filtered.as_ref().map(|f| f.hook.as_str()),
            };
            if ok
                && images.is_empty()
                && let Some(change) = change.filter(|diff| !diff.is_empty())
            {
                let (size, diff_rows) = transcript_diff_rows(change, 0, self.cols, self.palette);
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
                std::iter::once(row).chain(diff_rows).collect()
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
                let why = said.map(|_| tool_reason(reason.forms(), self.cols, self.palette));
                std::iter::once(row).chain(why).collect()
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

    /// The config file's engines, and the one the chat is on, as the host told them.
    fn engines_told(&mut self, engines: Vec<Engine>, chosen: Option<String>) {
        self.engines = engines;
        self.chosen = chosen;
    }

    /// The session moved onto engine `name`: the status and `/model` name its model and engine from now on, and one row
    /// in the transcript says so.
    fn engine_switched(&mut self, name: String, model: String, engine: String) {
        let rows = engine_rows("now on", &name, &model, &engine, self.cols, self.palette);
        self.model = Some(model);
        self.engine = Some(engine);
        self.chosen = Some(name);
        self.put_notice(rows);
    }

    /// A command the person ran with `!` ended, or one of a journal is drawn: its rows, final, in the transcript. The time
    /// on its ending is the UI's own clock when the run on screen is that command's, and none for a past one.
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

    /// A refusal ends the turn: the transcript gets it in its grammar, wrapped, where the person is already looking.
    /// Messages queued behind the turn go back to the composer, never sent into a refusal. With no turn running it is
    /// only the rows: an edit in progress and an open overlay stay.
    fn refused(&mut self, reason: &str, next_step: &str) -> Vec<Effect> {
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
                    wanted: _,
                    since: _,
                    usage: _,
                    requests: _,
                    speed: _,
                    source: _,
                    todo,
                } = *finished;
                self.end_live(reasoning, tools);
                // A refusal is a run cut off, whatever cut it: the stream, the engine, a limit.
                self.todo_ended(todo, End::Stopped);
                self.refusal_rows(read, reason, next_step);
                self.last_answer = answer;
                self.return_queue(&queued);
                // The turn ended, in a refusal: the person is called back to it as to any turn's end.
                self.notice(Notice::TurnEnded).into_iter().collect()
            }
        }
    }

    /// The refusal's rows; a move's first request that reported before the refusal has its row above them, as it
    /// would under a meter.
    fn refusal_rows(&mut self, read: Option<MoveRead>, reason: &str, next_step: &str) {
        let mut lines: Vec<Line> = read
            .map(|read| move_read_row(read, self.cols, self.palette))
            .into_iter()
            .collect();
        lines.extend(refusal_rows(reason, next_step, self.cols, self.palette));
        lines.push(Line::new());
        self.push_spaced(lines);
    }

    /// Messages queued behind a run that did not end on its own go back to the composer, in order, before any draft.
    /// They go back as messages ([`State::put_message_back`]): a queued `/new` was sent as `//new` and comes back so.
    fn return_queue(&mut self, queued: &[Queued]) {
        let Some(first) = queued.first() else {
            return;
        };
        // A search that is open ends first, as Esc ends it: the draft is what the composer held before the search, not the
        // match the search shows, and the queue goes back in front of that draft.
        self.composer.end_search();
        let mut text = queued
            .iter()
            .map(Queued::typed)
            .collect::<Vec<_>>()
            .join("\n");
        // The draft is taken as text, not as a sent line: it was never sent, so the history does not get it.
        if let Some(draft) = self.composer.submission().map(str::to_owned) {
            self.composer.clear();
            text.push('\n');
            text.push_str(&draft);
        }
        self.put_queued_back(first, &text);
    }

    /// Writes queued text back into the composer: `text` starts with `first`'s line. A message goes back as a message
    /// ([`State::put_message_back`]); a shell line goes back as it was typed, so Enter runs it again as itself.
    fn put_queued_back(&mut self, first: &Queued, text: &str) {
        match first {
            Queued::Message(_) => self.put_message_back(text),
            Queued::Shell(_) => self.composer.insert(text),
        }
    }

    /// Writes `message`, a text that was sent or queued, into the composer so that Enter sends it as itself again
    /// ([`slash::escaped_with`]): the one way a message goes back into the composer, so a text that is a command or
    /// skill line when typed (`/new` or `/audit`, sent as `//new` or `//audit`) is never one when it returns.
    fn put_message_back(&mut self, message: &str) {
        self.composer
            .insert(&slash::escaped_with(message, &self.skills));
    }

    /// The turn ended: its marks and meter, then the queue. A run that was stopped, or that the person asked to stop
    /// (the core may end it done or cut first), returns the queue to the composer; any other end sends its next
    /// message, as if the person pressed Enter. With no turn running nothing ended.
    fn turn_ended(&mut self, stop: &Stop) -> Vec<Effect> {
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
            // A blank row between the partial answer's prose and the mark, as before any card.
            self.push_cards([line]);
        }
        // Every way the run ended, by name ([`End::of`]): the model ended it, or it was cut off (the person, a limit).
        self.todo_ended(todo, End::of(stop));
        self.last = Last::Spaced;
        // One meter per run, after the answer: the last request's counts, and how many requests there were.
        match (usage, read) {
            (Some(reuse), read) if self.show.draws_meter(reuse.verdict.as_ref()) => {
                self.last_usage = Some(reuse.clone());
                self.settle(Settling::Meter {
                    reused: reuse.reused,
                    reread: reuse.reread,
                    verdict: reuse.verdict,
                    requests,
                    read,
                });
            }
            (kept, read) => {
                // No meter is drawn: the last request came without counts, or the person hides it (a verdict of `missed`
                // is drawn whatever they chose). Its counts still go to the hint row.
                if let Some(reuse) = kept {
                    self.last_usage = Some(reuse);
                }
                match read {
                    // The move's row stands alone, spaced as a meter.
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
        // The turn ended well: the status rule says how long it took, Gleed's eyes showing it done for the ticks
        // before. Before the queue goes, so a message sent behind the turn starts the next one over it.
        if let Some(took) = took {
            let motion = self.motion;
            self.step(|mode, now| mode.done(took, speed, now, motion));
        }
        // The turn ended: the person who looked away is called back before whatever the queue starts.
        let mut effects: Vec<Effect> = self.notice(Notice::TurnEnded).into_iter().collect();
        match (stop, wanted) {
            (Stop::Cancelled, Wanted::Answer | Wanted::Stop)
            | (Stop::Done | Stop::Cut { .. }, Wanted::Stop) => self.return_queue(&queued),
            // The first queued message goes as if the person pressed Enter, and the rest wait behind its turn.
            (Stop::Done | Stop::Cut { .. }, Wanted::Answer) => {
                effects.extend(queued.iter().filter_map(|line| self.send_queued(line)));
            }
        }
        effects
    }

    /// A new tree from the core. A turn that steps forward is no move; a branch or a switch is, and the breadcrumb says
    /// so.
    fn tree_changed(&mut self, tree: TreeSnapshot) {
        let old = self.tree.active();
        // An edit's branch was drawn, glow and all, when it was sent: the tree read after it is no second move.
        let drawn = self.tree.is_ahead();
        let stepped = tree
            .nodes
            .iter()
            .find(|node| node.id == tree.active)
            .is_some_and(|node| node.parent == Some(old));
        if !self.tree.is_empty() && tree.active != old && !stepped && !drawn {
            self.crumb = Crumb::moved(self.now, self.motion);
            // A move to a node that was already there is a switch; a new one is a branch, and its fork
            // rule says so.
            if let Some(to) = self.tree.node(tree.active) {
                let line = switched_line(to.turn, &to.label, to.price, self.cols, self.palette);
                self.push_spaced([line, Line::new()]);
            }
        }
        self.tree.set(tree);
    }

    /// One request's counts. A running turn keeps the last and counts them, for the one meter at its end; outside
    /// a turn the meter is drawn at once. Without counts there is nothing to draw; the request still counts.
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
            // The meter is hidden: its counts still go to the hint row.
            (Mode::Idle { .. }, Some(reuse)) => self.last_usage = Some(reuse),
            (Mode::Idle { .. }, None) => {}
        }
    }

    /// The speed a running turn's requests measured in total: kept for the status rule at the turn's end. Outside a turn
    /// there is nothing to say it beside, and it is dropped.
    fn speed_reported(&mut self, figures: Figures) {
        match &mut self.mode {
            Mode::Running(run) => run.speed = figures,
            Mode::Idle { .. } => {}
        }
    }

    /// The conversation was compacted: one rule in the transcript, below every row it already holds. The status line is
    /// not touched here: the context it showed was the last request's prompt, which is no longer what is sent, and the
    /// last turn's warmth says nothing of the next request, which reads the summary and the kept turn cold, but the host
    /// clears both by sending [`UiEvent::ContextUnknown`], the one path that does, and the next request's own counts
    /// bring them back.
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

    /// The status line's context: the last request's prompt, the window when the config names it, and the images no count
    /// holds yet.
    fn counted(&mut self, used: Tokens, window: Option<Tokens>, images: u32) {
        self.context = Some((used, window));
        self.uncounted_images = images;
    }

    /// The status line's figures of the last request go: no request on the path on screen has counted a prompt (a branch
    /// just reached, a compaction not yet answered by a request), so the context and the warmth shown would be another
    /// path's or an older request's. The one path that clears them, also for a compaction.
    fn forget_context(&mut self) {
        self.context = None;
        self.uncounted_images = 0;
        self.last_usage = None;
    }

    /// What a move's first request re-read: a running turn holds it for the row under its meter; outside a turn the
    /// row is drawn at once.
    fn move_read(&mut self, read: MoveRead) {
        match &mut self.mode {
            Mode::Running(run) => run.read = Some(read),
            Mode::Idle { .. } => {
                let row = move_read_row(read, self.cols, self.palette);
                self.push_spaced([row, Line::new()]);
            }
        }
    }

    /// A branch was made at turn `from_turn`: its rule is drawn once, unless an edit's echo already drew it.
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

    /// The card that says what a session opened again restored, drawn as [`State::resumed`] does.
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

    /// Another session: nothing of this one's tree, gauge, edit or owed fork echo carries over, and its first tree is no
    /// move. An edit in progress ends; its text stays in the composer as a plain draft.
    fn resumed(&mut self, mut card: Vec<Line>) {
        self.forget_session();
        card.push(Line::new());
        self.push_spaced(card);
    }

    /// What belonged to the session this one replaces goes: its tree, gauge, title, any edit in progress (its text
    /// stays in the composer as a plain draft) and the breadcrumb's glow. The one list, for a session that opens and
    /// for the card that says what a reopened one holds.
    fn forget_session(&mut self) {
        self.tree = TreeModel::default();
        self.inspect.clear();
        self.last_usage = None;
        self.context = None;
        self.uncounted_images = 0;
        self.title = None;
        self.todo.list = TodoList::default();
        self.fold = None;
        self.step_over_edit(|mode, _| mode.resumed());
        self.crumb = Crumb::Cool;
    }

    /// A note tongs wrote for the model: one dim row, below whatever streamed before it, as a card is.
    fn noted(&mut self, text: &str) {
        if self.show.row(ShowKey::Notes) == Row::Hidden {
            return;
        }
        self.card_follows();
        let row = note_row(text, self.cols, self.palette);
        self.push_lines([row]);
    }

    /// One line of the stop check: a note, as `noted` places it, wrapped onto up to three rows so the verdict at its end
    /// is not cut.
    fn checked(&mut self, line: &str) {
        if self.show.row(ShowKey::Notes) == Row::Hidden {
            return;
        }
        self.card_follows();
        let rows = check_rows(line, self.cols, self.palette);
        self.push_lines(rows);
    }

    /// A lifecycle hook acted (`Note`: dim, obeys `show.notes`; `Action`: normal tool weight, always visible) or
    /// failed (`Failed`: visible wrapped error rows, never hidden by `show.notes`).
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

    /// A fact the host tells the person: dim rows beside whatever runs, as a refusal's are placed but with no refusal's
    /// label, wrapped whole.
    fn informed(&mut self, text: &str) {
        let rows = info_rows(text, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// The MCP servers, as `/mcp` lists them: drawn beside whatever runs.
    fn mcp_listed(&mut self, listing: &McpListing) {
        let rows = mcp_rows(listing, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// The speed of the requests, as `/stats` lists it: drawn beside whatever runs.
    fn stats_listed(&mut self, card: &StatsCard) {
        let rows = stats_rows(card, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// The settings in force, as `/config` lists them: drawn beside whatever runs.
    fn config_listed(&mut self, text: &str) {
        let rows = memory_rows(text, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// The notes the person owns, as `/memory` lists them: drawn beside whatever runs.
    fn memory_listed(&mut self, text: &str) {
        let rows = memory_rows(text, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// The Agent Skills catalog, as `/skills` lists it: drawn beside whatever runs.
    fn skills_listed(&mut self, listing: &SkillListing) {
        let rows = skills_rows(listing, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// The lifecycle hooks listing, as `/hooks` lists it: drawn beside whatever runs.
    fn hooks_listed(&mut self, listing: &HookListing) {
        let rows = hooks_rows(listing, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// A message of the person's, restored into the transcript below whatever streamed before it.
    fn restore_message(&mut self, text: &str) {
        self.close_fold();
        self.flush_reasoning();
        self.flush_stream();
        let mut lines = prompt_echo(text, self.cols, self.palette);
        lines.push(Line::new());
        self.push_spaced(lines);
    }

    /// A session opened: its model and engine are the status line's from now on, and what belonged to the one it replaces
    /// goes before its opening is drawn.
    fn session_opened(&mut self, model: &str, engine: &str, folder: &str, held: Held) {
        self.model = Some(model.to_owned());
        self.engine = Some(engine.to_owned());
        // Another session opens in place of this one (a saved one, or a new one with no card after it): what
        // belonged to this one goes before the opened one's transcript is drawn, so nothing sent meanwhile goes
        // as a branch of a turn the opened session does not have, no key reaches a tree that is not its own (a
        // tree overlay up stays up, empty, until the opened session's tree is read), and the gauge, the title
        // and the last answer are not the last session's.
        self.forget_session();
        self.last_answer.clear();
        self.open(model, engine, folder, held);
    }

    /// Writes the session's opening: the drawing, or on a narrow terminal the one-row header, as the width alone
    /// decides ([`opening_form`]). It does not move, so it is final at once.
    fn open(&mut self, model: &str, engine: &str, folder: &str, held: Held) {
        self.commit_settle();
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

    /// Opens an overlay; a card waiting for the person keeps the keys, and the bell says the overlay did not open.
    fn open_overlay(&mut self, overlay: Overlay) -> Vec<Effect> {
        match self.try_open(overlay) {
            Opened::Open => Vec::new(),
            Opened::Refused => vec![Effect::Bell],
        }
    }

    /// Opens an overlay, and says whether it opened: a card waiting for the person keeps the keys.
    fn try_open(&mut self, overlay: Overlay) -> Opened {
        let (mode, opened) = mem::take(&mut self.mode).open(overlay);
        self.mode = mode;
        opened
    }

    /// More of the answer: the thought before it ends, and the text buffers into the tail to be settled on commit.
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

    /// The model's reasoning arrived. Not drawn by the person's choice, the model's output has begun all the same:
    /// the turn's stage moves, and no thought opens.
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

    fn on_event(&mut self, event: UiEvent) -> Vec<Effect> {
        match event {
            UiEvent::Opened {
                model,
                engine,
                folder,
                held,
            } => self.session_opened(&model, &engine, &folder, held),
            UiEvent::McpListed { listing } => self.mcp_listed(&listing),
            UiEvent::StatsListed { card } => self.stats_listed(&card),
            UiEvent::ConfigListed { text } | UiEvent::SetDone { text } => self.config_listed(&text),
            UiEvent::ShowIs { show } => self.apply_show(show),
            UiEvent::SchemeIs { scheme } => self.palette = self.palette.with_scheme(scheme),
            UiEvent::WorkspaceInfo {
                git_branch,
                project_file,
            } => self.apply_workspace(git_branch, project_file),
            // A refused setting or `/todo` change, a host note and a refused mode switch are drawn alike: a row of the
            // refusal grammar beside whatever runs.
            UiEvent::SetRefused { reason, next_step }
            | UiEvent::TodoRefused { reason, next_step }
            | UiEvent::Note { reason, next_step }
            | UiEvent::ModeRefused { reason, next_step } => self.say_refusal(&(reason, next_step)),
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
            UiEvent::TurnRestored => self.turn_restored(),
            UiEvent::TextDelta { text } => self.text(&text),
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
            UiEvent::ModeIs { mode } => self.mode_is(mode),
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
            UiEvent::UserMessage { text } => self.restore_message(&text),
            UiEvent::Noted { text } => self.noted(&text),
            UiEvent::Checked { line } => self.checked(&line),
            UiEvent::Hooked { line, kind } => self.hooked(&line, kind),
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

    /// Puts `card` to the person as the mode allows: shown (and the person told, where they are away), or dropped when
    /// the mode holds no turn for it. An edit of an earlier message the card finds in the mode ends, and its text is a
    /// draft.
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

    /// Sends `text` as the mode says: queued behind a running turn, in view under the composer; or, with no turn
    /// running, echoed into the transcript with the turn it starts, as a message or as an edit's branch of an earlier
    /// turn, and what to send said.
    fn send(&mut self, text: &str) -> Option<Effect> {
        self.send_queued(&Queued::Message(text.to_owned()))
    }

    /// Sends what the person sent as the mode says: a message as [`State::send`] does; a shell line queued behind a
    /// running turn like a message, or, with nothing running, a run whose work is the command, and what to run said.
    /// Its rows come when it ends ([`UiEvent::ShellRan`]), with its line, so none is drawn for the start.
    pub(super) fn send_queued(&mut self, line: &Queued) -> Option<Effect> {
        let (mode, sent) = mem::take(&mut self.mode).submit(line.clone(), self.now);
        let effect = match (sent, line) {
            (Sent::Queued, _) => None,
            (Sent::Started(compose), Queued::Message(text)) => Some(self.started(text, compose)),
            (Sent::Started(_), Queued::Shell(command)) => Some(Effect::Shell {
                command: command.clone(),
            }),
        };
        self.mode = mode;
        effect
    }

    /// The transcript's rows for a message that starts a turn (an edit's fork rule before it), and what to send.
    fn started(&mut self, text: &str, compose: Compose) -> Effect {
        let mut lines = Vec::new();
        let effect = match compose {
            Compose::Branch(editing) => {
                let note = ForkNote::Shares(editing.shares);
                lines.extend(fork_rows(editing.from_turn, note, self.cols, self.palette));
                // The conversation is on the new branch from here: the breadcrumb says so now, glowing for the
                // move, and the tree read after the run takes over.
                self.tree.follow_edit(editing.node, text);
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
        lines.extend(prompt_echo(text, self.cols, self.palette));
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
            // On an empty one it quit ([`State::quits`]).
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            } => {
                self.composer.clear();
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

    /// The person leaves the edit (Esc, Ctrl-C): its text goes with it.
    fn cancel_edit(&mut self) {
        self.step(|mode, _| mode.without_edit());
        self.composer.clear();
    }

    /// Who has a key: the card waiting for the person, an open overlay, or the composer. Each holder is a variant of
    /// the mode, and the mode routes the key ([`Mode::key`]), so the key goes where the screen says it does.
    fn on_key(&mut self, key: Key, at: Mono) -> Vec<Effect> {
        // A composer lent to the editor takes no key: the person's keys are the editor's, and one that reaches here
        // (read before the editor started) is dropped, not kept for after.
        if self.lent.is_out() {
            return Vec::new();
        }
        if opens_editor(key) && self.holds_keys() {
            return self.editor_unavailable();
        }
        if cycles_mode(key) && !self.overlay_is_up() {
            return self.cycle_mode();
        }
        let screen = (self.cols, self.rows);
        let (mode, keyed) = mem::take(&mut self.mode).key(
            (key, at),
            &mut self.tree,
            &self.inspect,
            screen,
            self.palette,
        );
        self.mode = mode;
        match keyed {
            Keyed::Composer => self.composer_key(key),
            Keyed::Effects(effects) => effects,
            Keyed::Edit { prompt } => {
                self.composer.clear();
                self.composer.insert(&prompt);
                Vec::new()
            }
        }
    }

    /// Whether the tree, session list, or inspector is up and has the keys: Shift-Tab is theirs then, as every key is.
    fn overlay_is_up(&self) -> bool {
        matches!(
            self.mode.overlay(),
            Some(Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_))
        )
    }

    /// Opens the reasoning and tool-activity inspector overlay (`Ctrl-X` or `/inspect`).
    pub(super) fn open_inspect(&mut self) -> Vec<Effect> {
        self.open_overlay(Overlay::Inspect(InspectView::default()))
    }

    /// `Ctrl-E`: the live thought, shown whole and cut by the screen's height, opens in place for as many rows as the
    /// screen has, and the next press folds it; with no such thought the inspector opens on the newest thought it
    /// holds, where an older thought is read whole; with neither, the bell.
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

    /// What `Ctrl-E` offers on the hint row: `all` while a live thought shown whole is cut by the screen's height,
    /// `fold` while it is open in place; `None` with nothing to open, when the key is the composer's.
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

    /// Shift-Tab: asks the host to move the mode one step of the cycle. It works while a card waits and while a tool
    /// runs, and it changes nothing there: the card stays the question it was, and the new mode judges the calls that
    /// come after it. With no modes to cycle (the host sent none) it rings the bell, as any key the chat cannot act on.
    fn cycle_mode(&mut self) -> Vec<Effect> {
        match self.shown_mode {
            ModeShown::Is(_) => vec![Effect::CycleMode],
            ModeShown::Hidden => vec![Effect::Bell],
        }
    }

    /// A key the composer holds: the global keys first (stop, quit, the tree, the sessions, a copy, an edit's way
    /// out, a queued message taken back), then the composer's own.
    fn composer_key(&mut self, key: Key) -> Vec<Effect> {
        // An open search takes every key: what it does not use is ignored, so no key leaves the composer's text half
        // searched (a quit, a stop and the editor wait for the search to end). Shift-Tab never gets here: it is the
        // chat's, answered in `on_key`, and touches neither the search nor the text.
        if self.composer.is_searching() {
            return self.search_key(key);
        }
        if self.quits(key) {
            return vec![Effect::Quit];
        }
        // An open menu takes Up, Down and Enter while the person has typed nothing.
        if let Some(effects) = self.menu_key(key) {
            return effects;
        }
        if let Some(effects) = self.mention_key(key) {
            return effects;
        }
        if let Some(effects) = self.slash_popup_key(key) {
            return effects;
        }
        // The composer's text, as typed, goes to the editor: from a plain message composer and from a branch edit's.
        if opens_editor(key) {
            return vec![self.lend()];
        }
        let ctrl = key.mods.ctrl;
        match key.code {
            KeyCode::Char('c') if ctrl => return self.ctrl_c(),
            // `Ctrl-E` is the composer's end of line, and a line with nothing typed has no end to go to: a thought shown
            // whole takes the key, and opens in place or folds.
            KeyCode::Char('e') if ctrl && !key.mods.alt && self.composer.is_empty() => {
                return self.thought_all();
            }
            // Before the tree is read (a chat's first read, a session just opened) it opens empty and shows the tree
            // when it arrives: the keys meant for it stay with it meanwhile, never reaching the composer.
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
            // Up on an empty composer takes the last queued message back to edit it.
            KeyCode::Up if self.composer.is_empty() => {
                let taken = match &mut self.mode {
                    Mode::Running(run) => run.queued.pop(),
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
            // Up found nothing to recall: while the earlier prompts are being read the row says so.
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

    /// Ctrl-G where the composer is not the one taking keys: a card waits for the person's answer, or the tree or the
    /// session list is open. The editor is not opened (there is no text of the person's to give it, and the answer or
    /// the list is what the keys are for); the transcript says so, by name.
    fn editor_unavailable(&mut self) -> Vec<Effect> {
        let (what, next) = match self.mode.overlay() {
            Some(Overlay::Tree) => (
                "the tree is open",
                "close it with Esc, then press Ctrl-G in the composer",
            ),
            Some(Overlay::Sessions(_)) => (
                "the session list is open",
                "close it with Esc, then press Ctrl-G in the composer",
            ),
            Some(Overlay::Inspect(_)) => (
                "the inspector is open",
                "close it with Esc, then press Ctrl-G in the composer",
            ),
            Some(Overlay::Closed) | None => (
                "a tool call is waiting for your answer",
                "answer it, then press Ctrl-G in the composer",
            ),
        };
        let rows = refusal_rows(
            &format!("edit_unavailable: the editor does not open while {what}"),
            next,
            self.cols,
            self.palette,
        );
        self.put_notice(rows);
        Vec::new()
    }

    /// The composer's text goes to the person's editor ([`Effect::OpenEditor`]): from here the composer is lent, and
    /// what it held is what it is given back against ([`Lent`]).
    fn lend(&mut self) -> Effect {
        let text = self.composer.text().to_owned();
        self.lent = Lent::lend(&text);
        Effect::OpenEditor { text }
    }

    /// `/edit`: the editor opens on an empty file (the command's own line left the composer), and the composer is lent as
    /// it is now, empty.
    pub(super) fn lend_empty(&mut self) -> Effect {
        self.lent = Lent::lend("");
        Effect::OpenEditor {
            text: String::new(),
        }
    }

    /// The editor is done ([`UiEvent::Edited`]): the composer is the person's again, holding what the editor brought
    /// or what it had, and a card that came up while the person was in the editor counts its arming from now.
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
                self.composer.clear();
                self.composer.insert(&text);
            }
            Put::After(text) => {
                let held = self.composer.text().to_owned();
                self.composer.clear();
                self.composer.insert(&format!("{held}\n{text}"));
            }
            Put::Keep => {}
        }
        self.mode.rearm(now);
        // Focus reports were off while the editor was out, so the window is not known: the person has just left the
        // editor in this terminal's window, and is read as looking at it until the next report says otherwise.
        self.window = Window::Seen;
        if let Some((reason, next_step)) = kept {
            let rows = refusal_rows(&reason, &next_step, self.cols, self.palette);
            self.put_notice(rows);
        }
    }

    /// A notice happened (a turn ended, a card showed): whether it rings is the window's rule, which also moves with it.
    fn notice(&mut self, notice: Notice) -> Option<Effect> {
        let (window, rings) = self.window.notice(notice);
        self.window = window;
        rings.then_some(Effect::Notice(notice))
    }

    /// Ctrl-Y: the running turn's answer so far, or the last turn's; the bell when there is none.
    fn copy(&self) -> Vec<Effect> {
        let answer = match &self.mode {
            Mode::Running(run) => &run.answer,
            Mode::Idle { .. } => &self.last_answer,
        };
        if answer.is_empty() {
            vec![Effect::Bell]
        } else {
            vec![Effect::Copy {
                text: answer.clone(),
            }]
        }
    }

    /// Applies `msg`, read at `at`: only a key reads it (the approval card's arming compares with the instant the key
    /// was typed); everything else is as of the clock.
    fn update(&mut self, msg: Msg, at: Mono) -> Vec<Effect> {
        // Only these can change the composer's text, its caret or who has the keys; a tick, a resize or a focus report
        // cannot, so they cost the mention nothing.
        let is_text_delta = matches!(msg, Msg::Event(UiEvent::TextDelta { .. }));
        let may_move_mention =
            !is_text_delta && matches!(msg, Msg::Key(_) | Msg::Paste { .. } | Msg::Event(_));
        let mut effects = match msg {
            Msg::Event(event) => self.on_event(event),
            Msg::Key(key) => {
                // The line that says rows of an answer are above the screen lasts until the next key.
                self.above = 0;
                self.on_key(key, at)
            }
            Msg::Paste { text } => {
                // A composer lent to the editor takes nothing: what is pasted now is not the text the editor brings back.
                if self.holds_keys() || self.lent.is_out() {
                    Vec::new()
                } else if self.composer.is_searching() {
                    // The search's query is typed; a paste would change the text under the search, so it is refused.
                    vec![Effect::Bell]
                } else {
                    self.composer.insert(&text);
                    self.slash_pick.reset();
                    Vec::new()
                }
            }
            Msg::Resize { cols, rows } => {
                let rows = rows.max(1);
                // A taller terminal adds its rows below the region, which takes them to stay on the last row. A
                // shorter one may have scrolled the region up or cut it from below: the region keeps what fits,
                // and holding a row too many only scrolls the transcript, where a row too few would leave a gap.
                self.held = self
                    .held
                    .saturating_add(rows.saturating_sub(self.rows))
                    .min(rows);
                self.cols = cols.max(1);
                self.rows = rows;
                Vec::new()
            }
            // A recorded tick says what it did the way a live one does ([`Ticked`]): a movement's last frame is asked
            // for, so a loop that replays a log cannot lose it by dropping the return.
            Msg::Tick { at } => match self.tick(at) {
                Ticked::Changed => vec![Effect::Redraw],
                Ticked::Same => Vec::new(),
            },
            Msg::Focus { focused } => {
                self.window = self.window.focus(focused);
                Vec::new()
            }
        };
        if may_move_mention {
            effects.extend(self.follow_mention());
        }
        // Consecutive TextDeltas coalesce in `self.stream` and settle once in `commit()` (or before any other event
        // writes to the transcript); non-delta messages re-check layout only when a stream is open.
        if !is_text_delta {
            self.settle_stream();
        }
        effects
    }

    /// Whether an edit of an earlier message is in progress: its composer's text is what the branch will say, as it is.
    pub(crate) fn is_editing(&self) -> bool {
        matches!(
            self.mode,
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            }
        )
    }

    /// An edit ended by something other than the person (a transition said [`EditFate::Ended`]: a turn began, another
    /// session opened) leaves its text in the composer, where it is a plain draft now: a command line when typed is a
    /// command line, so the text is written as the message it was ([`State::put_message_back`]), or its next Enter would
    /// run a message. A restored turn that holds the edit has not ended it ([`EditFate::Untouched`]). Sending and
    /// leaving the edit are the person's and empty the composer, so they never come here.
    fn edit_text_becomes_a_draft(&mut self) {
        let message = self.composer.text().to_owned();
        let written = slash::escaped_with(&message, &self.skills);
        if written != message {
            self.composer.clear();
            self.composer.insert(&written);
        }
    }
}

fn tool_outcome_label(outcome: &ToolOutcome) -> String {
    match outcome {
        ToolOutcome::Done {
            exit: None | Some(0),
        } => "ok".to_owned(),
        ToolOutcome::Done { exit: Some(code) } => format!("exit {code}"),
        ToolOutcome::Failed { name } => format!("failed: {name}"),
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

/// Applies one message and returns what the runtime must do about it. The message is read at the UI's clock.
pub fn reduce(state: &mut State, msg: Msg) -> Vec<Effect> {
    let at = state.now;
    state.update(msg, at)
}

/// [`reduce`] for a message read at `at`, which is no later than the clock when the clock was moved to it first and
/// may be earlier when the UI's clock had moved on before the message was applied: a key typed before an approval card
/// armed is judged by the instant it was typed, not by the clock it was applied at.
pub fn reduce_at(state: &mut State, msg: Msg, at: Mono) -> Vec<Effect> {
    state.update(msg, at)
}

/// Takes the lines that became final since the last call, in order, for the presenter to write into the scrollback.
///
/// The lines take their rows from the live region's ([`State::release`] has the rule), which never holds fewer than
/// the screen of this instant needs.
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
    use crate::view::view;

    /// The messages queued behind the running turn.
    fn queued(s: &State) -> Vec<String> {
        s.mode.run().map_or_else(Vec::new, |run| {
            run.queued.iter().map(Queued::typed).collect()
        })
    }

    /// The edit in progress.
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

    /// The card waiting for the person, and how it is shown.
    fn card(s: &State) -> Option<(&Approval, CardView)> {
        s.mode.run().and_then(Run::card)
    }

    /// What the running turn waits for, as the core said.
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

    /// Whether the screen is inline: no overlay up, no card shown whole.
    /// The row that carries the running turn's ember; `None` while no turn runs.
    fn ember(s: &State) -> Option<Ember> {
        s.mode.run().map(|run| run.ember(&s.stream, s.doing_row()))
    }

    fn inline(s: &State) -> bool {
        match s.mode.overlay() {
            Some(Overlay::Closed) => true,
            Some(Overlay::Tree | Overlay::Sessions(_) | Overlay::Inspect(_)) => false,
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

    /// The live region's rows as cells: what a person sees, with the style of each cell.
    pub(super) fn drawn(state: &State) -> Vec<Vec<crate::buffer::Cell>> {
        let mut buf = Buffer::new(1, 1);
        let frame = view(state, &mut buf);
        (0..frame.rows).map(|y| buf.row(y).to_vec()).collect()
    }

    /// The composer's first row: the last row that starts with the prompt mark.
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

    /// An answer cut at the length limit and the turn that goes on from it (`tongs chat`, design §6.3) are two model turns
    /// the core streams one after the other: the transcript keeps every piece of text, in order.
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
        // A tick in a log is the clock as the runtime's own is, so what `State::tick` says of it ([`Ticked`]) comes back
        // as an effect and cannot be dropped: the tick that ends a movement is a frame the runtime draws, or its last
        // frame is never drawn.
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
            "the meter settles and the turn's words wait out their ticks: the clock is asked for"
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
    fn what_settles_in_the_slot_is_the_last_row_put_while_it_settles() {
        // A turn ended with a meter, which is settling in its slot (its rows end in a blank), after prose that ended in
        // a row of words: the transcript ends with the meter's blank, as it will when the slot commits.
        let mut s = state(60, 12);
        type_text(&mut s, "q");
        enter(&mut s);
        event(&mut s, delta("Hi."));
        assert!(
            !s.ends_with_text(),
            "the answer's words are still in the open block: nothing is put after the echo's blank"
        );
        event(
            &mut s,
            UiEvent::Usage {
                reused: Some(Tokens(8_800)),
                reread: Some(Tokens(1_200)),
                verdict: None,
            },
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert!(s.settle.is_some(), "the meter settles in its slot");
        assert!(
            !s.ends_with_text(),
            "the slot's last row, a blank, is the last row put: the words before it are not"
        );
        drop(commit(&mut s));
        assert!(!s.ends_with_text(), "and the same once it has left");
    }

    #[test]
    fn the_blank_row_that_ends_a_turn_is_there_whichever_frame_each_of_its_events_arrived_in() {
        // The turn ends with no counts and no answer text, after a tool (A), after a tool while the last turn's meter
        // still settles (B), and with no tool at all while it does (C). Each is drawn with every event in its own frame
        // and with all of them in one: the rows are the same, and the transcript ends with one blank row.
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
        for (what, settling, tool) in [
            ("a tool", false, true),
            ("a tool, a meter settling", true, true),
            ("no tool, a meter settling", true, false),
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
                if settling {
                    // The run's meter is settling in its slot when the next run starts, resumed with no echo.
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
            [Effect::Quit],
            "control-c with nothing typed and nothing running leaves"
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
        // 2026-12-12: re-pinned. The row starts with Gleed's eyes and a space, where it started with the ember's glyph
        // and a space; 2 400 ms is the clock's 30th tick, the wink's fourth frame (30 / 4 leaves 7, and 7 leaves 3 of
        // 4). FAIL-first: red against the old lead (`∙ waiting: rate limited · retry 2 of 5 in 4s (2s) ───`).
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
                .any(|r| r.starts_with("▗▗ waiting: engine re-reading 14k tokens (6s) ───")),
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
                .any(|r| r.starts_with("▐▐ waiting: approval (0s) ───")),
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
            rows.iter().any(|r| r.ends_with("shell cargo test (3s)")),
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

    /// The sandbox's hint for a person as the core words it, in both of its forms (`Sandbox::hint_forms`): the short one,
    /// and the one for a screen too narrow for it.
    const SANDBOX_HINT: &str = "sandbox: commands can write only in the work folder and $TMPDIR";
    const SANDBOX_HINT_SHORTER: &str = "sandbox: commands can write only in the work folder";

    /// A turn with the tool `name` running as call `id`, then finished as `outcome` with `reason`: the rows that became final.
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
                said("no_match: the text to replace is not in src/a.rs")
            ),
            [
                "! edit src/a.rs  failed: no_match  1s",
                "  no_match: the text to replace is not in src/a.rs"
            ],
            "a tool that failed by name says its first sentence"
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
        // FAIL-first: the rows below must have none, whatever the host sent with them.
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
            ["✗ shell  exit 2  1s", "  make: *** No rule…"],
            "the reason row is the width, ellipsis last, and the finished row is as it was"
        );
    }

    #[test]
    fn a_sandbox_reason_row_takes_the_first_form_that_fits_and_cuts_the_shortest_below_that() {
        // Two cells of indent, then the form: the short hint is 63 characters, the shorter one 51.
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
                .any(|r| r.ends_with(" thinking (2s) · third thou")),
            "while it runs: how long, and the line being written: {rows:?}"
        );
        event(&mut s, delta("Answer."));
        assert_eq!(
            committed(&mut s),
            ["· thought for 2s: first thought (+2 more)", ""],
            "when the answer starts it collapses to its first line, a blank row above the prose"
        );
    }

    #[test]
    fn a_thought_shown_whole_streams_in_rows_and_ends_in_the_scrollback_between_the_tool_rows() {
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
            .position(|row| row.contains("· thinking…"))
            .unwrap_or(rows.len());
        assert!(head < rows.len(), "the head row is on screen: {rows:?}");
        assert!(
            rows[head + 1].starts_with("  Look at the failing test")
                && rows[head + 2].starts_with("  It calls parse"),
            "the thought's rows, two cells in, under the head: {:?}",
            &rows[head..(head + 4).min(rows.len())]
        );
        // The tool row that follows makes the thought final: its head says how long, and its rows stand in the scrollback.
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
            thought + 4 <= shown.len()
                && shown[thought + 1].starts_with("  Look at the failing test")
                && shown[thought + 2].starts_with("  It calls parse")
                && shown[thought + 3].starts_with("  So the parser fails")
                && !shown[thought + 1].trim_end().is_empty()
                && !shown[thought + 3].trim_end().is_empty(),
            "the head, then the whole thought's rows with no blank one: {shown:?}"
        );
    }

    #[test]
    fn a_thought_longer_than_its_room_keeps_its_last_rows_and_says_how_many_left() {
        let mut s = state(60, 30);
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let line = "a line of the thought ";
        let text = line.repeat(40).trim_end().to_owned();
        assert!(
            thought_rows(&text, 60, s.palette).len() > THOUGHT_ROWS,
            "the thought has more rows than its room"
        );
        event(&mut s, UiEvent::ReasoningDelta { text });
        at(&mut s, 1_000);
        let (rows, _) = screen(&s);
        let head = rows
            .iter()
            .position(|row| row.contains("· thinking…"))
            .unwrap_or(rows.len());
        let text: Vec<&String> = rows
            .iter()
            .skip(head + 1)
            .take_while(|row| row.starts_with("  ") && !row.trim().is_empty())
            .collect();
        let joined = text
            .iter()
            .map(|row| row.trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            text.len() == 10 && joined.ends_with("the thought"),
            "ten rows live, the newest (the oldest have left the top): {text:?}"
        );
        event(&mut s, delta("Answer."));
        let shown = committed(&mut s);
        assert!(
            shown[0].starts_with("· thought for 1s (+")
                && shown[0].ends_with(" earlier lines)")
                && shown[1].starts_with("  ")
                && shown.iter().filter(|row| row.starts_with("  ")).count() == 10,
            "the last ten rows under a head that says what was left out: {shown:?}"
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
                .position(|row| row.contains("· thinking…"))
                .unwrap_or(rows.len());
            rows.iter()
                .skip(head + 1)
                .take_while(|row| row.starts_with("  ") && !row.trim().is_empty())
                .count()
        };
        let (rows, _) = screen(&s);
        assert_eq!(text_rows(&rows), 4, "the room at 24 rows, the thought cut");
        assert!(
            rows.last().is_some_and(|row| row.contains("^E all")),
            "the hint names the key: {rows:?}"
        );
        assert_eq!(reduce(&mut s, Msg::Key(Key::ctrl('e'))), []);
        let (rows, _) = screen(&s);
        assert!(
            text_rows(&rows) > 10 && rows.last().is_some_and(|row| row.contains("^E fold")),
            "open in place, with every row the screen has: {rows:?}"
        );
        assert_eq!(reduce(&mut s, Msg::Key(Key::ctrl('e'))), []);
        let (rows, _) = screen(&s);
        assert_eq!(text_rows(&rows), 4, "folded again");
        // With text typed the key is the composer's end of line: nothing opens, and the hint row does not name it.
        type_text(&mut s, "x");
        assert_eq!(reduce(&mut s, Msg::Key(Key::ctrl('e'))), []);
        let (rows, _) = screen(&s);
        assert_eq!(text_rows(&rows), 4, "the composer keeps its key");
        assert!(
            !rows.last().is_some_and(|row| row.contains("^E")),
            "no hint for a key the composer has: {rows:?}"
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
    fn a_turn_ends_with_the_reuse_meter() {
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
                verdict: Some(UiVerdict::Displaced {
                    why: "branch switch".to_owned(),
                }),
            },
        );
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        assert!(!s.is_running(), "the turn is over");
        assert_eq!(
            committed(&mut s),
            ["Done."],
            "the answer is final; the meter is still filling in the region"
        );
        assert_eq!(
            s.tick_interval(),
            Some(80),
            "an idle UI with a filling meter still wants the clock"
        );
        at(&mut s, crate::meter::SETTLE_TICKS * TICK_MS);
        assert_eq!(
            committed(&mut s),
            [
                "",
                "███████████░  88% warm",
                "8.8k reused · 1.2k re-read — branch switch",
                ""
            ],
            "on the tick after its last frame: a blank, the meter, a blank"
        );
        assert_eq!(s.tick_interval(), None, "and then the clock can stop");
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
        // No tree yet: the overlay opens empty and keeps the keys meant for it; Enter picks nothing and closes it.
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
            Some("  ╰─ branch from turn 1 · 4.0k kept warm"),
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
            rows.iter().any(|r| r.ends_with("shell (1m05s)")),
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
            rows.iter().any(|r| r.starts_with("? shell")),
            "the approval card shrinks to one row but stays: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("approval (0s)")),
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

    #[test]
    fn a_settling_meter_is_committed_before_whatever_comes_next() {
        let mut s = state(100, 20);
        type_text(&mut s, "q");
        enter(&mut s);
        event(&mut s, delta("Done."));
        usage(&mut s);
        ended(&mut s, Stop::Done);
        committed(&mut s);
        at(&mut s, 160);
        assert!(
            screen(&s).0.iter().any(|r| r.contains("warm · 41k reused")),
            "the meter fills in the region first"
        );
        type_text(&mut s, "next");
        enter(&mut s);
        let lines = committed(&mut s);
        assert_eq!(
            lines.get(1).map(String::as_str),
            Some("███████████████████░  99% warm · 41k reused · 312 re-read"),
            "a prompt sent mid-fill commits the meter first, settled: {lines:?}"
        );
        assert_eq!(
            lines.get(3).map(String::as_str),
            Some("› next"),
            "then the prompt: {lines:?}"
        );
        assert!(s.settle.is_none(), "nothing is left settling");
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
        assert!(
            s.quits(ctrl_d) && s.quits(ctrl_c),
            "an idle, empty composer"
        );
        assert!(!s.quits(Key::char('d')), "a plain d is typing");
        type_text(&mut s, "x");
        assert!(!s.quits(ctrl_d) && !s.quits(ctrl_c), "a composer with text");
        enter(&mut s);
        assert!(s.is_running(), "a turn runs");
        assert!(s.quits(ctrl_d), "Ctrl-D quits during a turn too");
        assert!(!s.quits(ctrl_c), "Ctrl-C stops the turn instead");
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
            rows.iter().any(|r| r.ends_with("re-read ?")),
            "shown as unknown, not left out: {rows:?}"
        );
        assert!(
            rows.last().is_some_and(|r| r.ends_with("price unknown")),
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
            .position(|l| l.ends_with("last of 2 requests"))
            .unwrap_or(end.len());
        assert_eq!(
            end.get(meter + 1).map(String::as_str),
            Some("↪ the switch re-read 21 · quoted up to 874"),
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
            !alone.iter().any(|l| l.contains("warm ·")),
            "the last request came without counts: no meter: {alone:?}"
        );
        let row = alone
            .iter()
            .position(|l| l == "↪ the branch re-read 21")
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
        let row = refused.iter().position(|l| l == "↪ the retry re-read 21");
        let refusal = refused.iter().position(|l| l.contains("unreadable_call"));
        assert!(
            row.zip(refusal).is_some_and(|(row, refusal)| row < refusal),
            "a refusal ends the turn: the row stands above it: {refused:?}"
        );

        move_read(&mut s, MoveKind::Resume, 9, Some(0));
        let idle = committed(&mut s);
        assert_eq!(
            idle,
            ["↪ the resume re-read 9 · quoted warm", ""],
            "outside a turn, at once"
        );
    }

    #[test]
    fn one_meter_per_run_with_the_last_request_and_their_count() {
        let mut s = reduced(100, 20);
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
            !mid.iter().any(|l| l.contains("warm ·")),
            "no meter between the requests: {mid:?}"
        );
        assert!(mid.iter().any(|l| l == "✓ read  12 ms"), "{mid:?}");
        ended(&mut s, Stop::Done);
        let end = committed(&mut s);
        let meters: Vec<&String> = end.iter().filter(|l| l.contains("warm ·")).collect();
        assert_eq!(
            meters,
            ["██████████████░░░░░░  68% warm · 30k reused · 14k re-read · last of 3 requests"],
            "one meter, after the answer: the last request's counts, no verdict word: {end:?}"
        );
        type_text(&mut s, "again");
        enter(&mut s);
        request(&mut s, Some(40_000), Some(100), None);
        event(&mut s, delta("Done."));
        ended(&mut s, Stop::Done);
        let next = committed(&mut s);
        assert!(
            next.iter().any(|l| l.ends_with("100 re-read")),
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
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx (33%) · 68% warm"),
            "{:?}",
            hint(&s)
        );
        event(
            &mut s,
            UiEvent::SessionTitled {
                title: "fix parser".to_owned(),
            },
        );
        assert!(
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx (33%) · 68% warm · fix parser"),
            "the session's title last: {:?}",
            hint(&s)
        );
        event(
            &mut s,
            UiEvent::SessionTitled {
                title: "cargo test가 실패해. 원인을 찾아 고쳐 줘".to_owned(),
            },
        );
        s.cols = 200;
        assert!(
            hint(&s).ends_with("qwen3.8-27b · 44k/131k ctx (33%) · 68% warm"),
            "a title over the status line's budget is left out, never cut mid-word, however wide the row: {:?}",
            hint(&s)
        );
        s.cols = 100;
        event(
            &mut s,
            UiEvent::SessionTitled {
                title: "fix parser".to_owned(),
            },
        );
        s.cols = 80;
        let row = hint(&s);
        assert!(
            row.ends_with("qwen3.8-27b · 44k/131k ctx (33%) · 68% warm") && !row.contains("^O"),
            "the status keeps its room before the last keys do: {row:?}"
        );
        // RE-PIN(2026-12-11): the meter yields to the model name, where the
        // pin above made the model go first ("narrower, the model goes first": `  44k/131k ctx · 68% warm`). The
        // derivation: at 50 columns the keys' left side takes 20 cells (`  ⏎ send  ⇧⏎ newline`), leaving 30 for the status
        // line. `qwen3.8-27b · 44k/131k ctx (33%) · 68% warm` is 43 cells, `… · 44k ctx (33%) · …` 38 (11 + 3 + 13 + 3 + 8; the review's S9 found 39 here) and
        // `… · 44k ctx · …` 32: none is within 30, and `qwen3.8-27b · 68% warm` (22) does, so the meter goes whole and the model
        // stays. (FAIL-first: with the old order of forms this line reads `44k/131k ctx · 68% warm` and the assertion fails.)
        s.cols = 50;
        assert!(
            hint(&s).ends_with("  qwen3.8-27b · 68% warm"),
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
                .any(|r| r.contains("fix parser") && r.contains(" ?  re-read")),
            "an unknown count is a question mark: {rows:?}"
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
                "· thought",
                "  now run it",
                "✓ shell  12 ms",
                "",
                "The parser drops the last token.",
                "",
                "Fixed it.",
                "",
                "██████████████░░░░░░  68% warm · 30k reused · 14k re-read · last of 2 requests",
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
        assert!(crumb(&s).ends_with("start › fix parser › add test ─"));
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
        // A row of the transcript goes to the scrollback, above the live region.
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
        event(&mut s, UiEvent::TreeChanged { tree });
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
        reduce(&mut s, Msg::Key(Key::char('e')));
        let (rows, _) = screen(&s);
        let rule = rows
            .iter()
            .find(|r| r.starts_with("editing "))
            .cloned()
            .unwrap_or_default();
        assert!(
            rule.starts_with("editing turn 2 · branch from turn 1 · price unknown ─"),
            "the state whole: {rule}"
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
                .any(|r| r.starts_with("editing turn 2 · branch from turn 1 · warm ─")),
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
        // 2026-12-12: re-pinned. The range in the view's last row is `1-9 of 40`: a hyphen where it was an en
        // dash, which is East Asian Ambiguous. The numbers are the same, and the row keeps its width.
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
                .is_some_and(|r| r.starts_with("edit wants to change src/lexer.rs  +40")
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
            // Drive the clock only as the UI asks, as a runtime does.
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
        // Written before the run: once a card has armed nothing moves on the person's turn and only the
        // elapsed counter, whole seconds, changes: a second between ticks whatever the motion and the focus.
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
            // Changed 2026-12-10 (tongs71, item 2): a second after the arming tick, which put the counter's turn up to
            // 0.48 s after the second. The card showed at `now0` and armed on the 5th tick (400 ms, `ARM_MS`), so its
            // counter next turns at 1 000 ms: 600 ms away, and the tick is asked for then.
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

    /// The tree the glow tests move on: node 2 is another branch of the same session.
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
                "↪ switched to turn 2 · fix parser · next turn re-reads up to 2.0k",
                ""
            ],
            "and the transcript says where it went and what the next turn re-reads"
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

    /// A turn runs and a shell call waits for the person, armed.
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
            "ctrl-c on the card asks the core to stop"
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
        // A turn the person did not send: a retry from the tree (`r` in the CLI's tree).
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

    /// The state after the person began editing the active turn's message from the tree.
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
        // The path a switch went to, drawn again: a past turn, which starts nothing.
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

    /// The state after the person began editing the active turn's message, which was sent as `//new topic` and is
    /// stored as `/new topic`: a text that is a command line when it is typed as a message.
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

    /// The restored turn a switch plays over an edit: its message, its answer and its end.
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
                // The branch point of an edit of the active turn's message is its parent: node 2.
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
                    rule.contains("warm"),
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
            "Ctrl-C on an edit leaves it; it does not quit"
        );
        let (rows, _) = screen(&s);
        assert!(
            !rows.iter().any(|r| r.starts_with("editing turn")),
            "the edit ended: {rows:?}"
        );
        assert!(s.composer.is_empty(), "and its text went with it");
        assert_eq!(
            reduce(&mut s, Msg::Key(Key::ctrl('c'))),
            [Effect::Quit],
            "on the empty composer that is left, Ctrl-C quits"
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
            rows.iter().any(|r| r.contains("waiting: approval"))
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
        assert!(!s.sends(newline), "Alt-Enter makes a new line");
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_prompts(),
            },
        );
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        assert!(!s.sends(enter), "with the tree up, Enter is the tree's");
    }

    mod compaction;
    mod edit_diff;
    mod editor;
    mod fold;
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
}
