//! The screen as a function of the state.
//!
//! Inline, the live region reaches from the transcript's end to the terminal's last row. Its top is stacked downward:
//! a settling piece (the reuse meter while it fills), the tail of the streaming message with its
//! cursor, the thinking row, running tools, the approval card. Its last rows are the status rule, the composer and
//! the hint row, there from the first frame; the rows between are blank (`State::held`). A terminal with few rows
//! keeps the pieces in order of importance, which [`crate::layout`] states once: the input line, an open menu's
//! selected option, the status rule, then the approval card, running tools, the thinking row, the settling piece, the
//! menu's other options (a window with a `… N more` line), the hint row (from eight rows up), the menu's title, and what
//! is left is the tail. Under three rows only the input line is drawn. With an overlay open the whole screen is the
//! overlay.
//!
//! ```text
//! The parser fails on the empty input case.▍
//! ◉ shell cargo test parser (1s)
//! ▗▗ 4s ──────────────────────────────────────────── start › fix parser › add test ─
//! › draft typed ahead
//!   esc stop  ^T tree                                          41k ctx · 99% warm
//! ```

use std::borrow::Cow;

use crate::approval::{Approval, CardView, approval_height, approval_rows, draw_whole};
use crate::buffer::Buffer;
use crate::cards::{thinking_head, thought_room, thought_rows};
use crate::composer::{PROMPT_WIDTH, Position, SearchView, VisualRow};
use crate::event::{Cost, Mono, Tail};
use crate::gleed::{EYES_COLS, Eyes};
use crate::inspect::InspectView;
use crate::layout::{
    HINT_MIN_ROWS, MenuShare, MenuWant, POPUP_MAX_ROWS, POPUP_MIN_ROWS, Wants, above_line, share,
    window,
};
use crate::mention::forms as mention_forms;
use crate::menu::how_to;
use crate::meter::{at_most, format_tokens, percent_warm};
use crate::permission::{ModeShown, SEPARATOR, mode_fitting, mode_line, with_sandbox};
use crate::present::Frame;
use crate::sessions::{SessionsModel, hints};
use crate::show::{Row, ShowKey, Thinking};
use crate::slash::Offer;
use crate::slash::rows::{Form, command_popup_rows, completion_forms};
use crate::state::{
    Activity, After, Compose, Editing, Ember, Mode, Overlay, Queued, Run, RunningTool, Stage,
    State, THEME_PULSE_TICKS, Work,
};
use crate::status::{
    Awaited, COOL_TICKS, Emphasis, Motion, Pulse, RuleGlow, Shown, TICK_MS, done_line, elapsed,
    ember, glowing_word, right_room, rule_glow, status_rule, thinking_line, tick_of, wait_line,
    working_line,
};
use crate::style::{Color, Palette, Role, Style, Tint};
use crate::text::{Line, first_fitting};
use crate::todo;
use crate::width::{clean, display_width};

/// How the rows of the live region are shared out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Rows of the settling piece shown.
    pub(crate) settle: u16,
    /// Rows the streaming tail may take.
    pub(crate) tail: u16,
    /// Thinking rows: a thought's head and the text rows under it (0 with none).
    pub(crate) reasoning: u16,
    /// Running-tool rows.
    pub(crate) tools: u16,
    /// Approval card rows.
    pub(crate) approval: u16,
    /// The status rule (0 or 1).
    pub(crate) status: u16,
    /// Composer rows shown.
    pub(crate) composer: u16,
    /// The first composer row shown, so the caret's row is in view.
    pub(crate) composer_first: usize,
    /// Rows of messages queued behind the running turn, under the composer.
    pub(crate) queued: u16,
    /// The hint row under the composer (0 or 1).
    pub(crate) hint: u16,
    /// What an open menu was given ([`crate::layout`]).
    pub(crate) menu: MenuShare,
    /// The line that says rows of an answer are above the screen (0 or 1), over the status rule.
    pub(crate) note: u16,
    /// Rows given to an inline `/` or `@` popup above the status rule.
    pub(crate) popup: u16,
    /// Rows given to the todo checklist, above the popup.
    pub(crate) todo: u16,
    /// The blank row above the checklist (0 or 1).
    pub(crate) todo_blank: u16,
}

impl Plan {
    /// Whether the hint row is drawn at this size: the one predicate the row's drawing and the status rule's context
    /// micro-bar share, so the context is said on one of them, never on both and never on neither.
    pub(crate) const fn hint_shown(self) -> bool {
        self.hint > 0
    }
}

/// The session title's most cells in the status line.
const TITLE_CELLS: u16 = 24;
/// The hint row keeps this many keys before the status line takes room from the rest.
const MIN_KEYS: usize = 2;

/// The settling piece's rows at this instant.
fn settle_rows(state: &State) -> Vec<Line> {
    state.settle.as_ref().map_or_else(Vec::new, |settle| {
        settle.rows(Some(state.now), state.cols, state.palette)
    })
}

/// What the widgets want of the terminal's rows.
fn wants(state: &State) -> Wants {
    let run = state.mode.run();
    let count = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    Wants {
        rows: state.rows,
        composer: count(state.composer.rows(state.cols).len()),
        card: run.and_then(Run::card).map_or(0, |(card, _)| {
            approval_height(card, state.cols, state.palette)
        }),
        deciding: run.and_then(Run::card).is_some(),
        tools: count(
            usize::from(state.fold.is_some())
                + running_tools(state).len()
                + usize::from(work_row(state).is_some()),
        ),
        reasoning: thought_want(state),
        queued: count(queued(state).len()),
        settle: count(settle_rows(state).len()),
        menu: state
            .menu
            .filter(|_| state.menu_len() > 0)
            .map(|open| MenuWant {
                options: count(state.menu_len()),
                title: true,
                footer: u16::from(open.kind.has_footer()),
                lead_blank: open.lead_blank,
                trail_blank: true,
            }),
        above: state.above,
        popup: popup_want(state),
        todo: state
            .live_todo()
            .map_or(0, |list| count(todo::wanted_rows(list, state.rows))),
        answer: u16::from(tail_len(state) > 0),
        // Only a short terminal asks: from eight rows the hint row is there for every state.
        answers: state.rows < HINT_MIN_ROWS && hint_answers(state),
    }
}

/// The thinking rows wanted: none with no thought or with the reasoning not drawn; one row for a thought shown as a
/// row; a thought shown whole wants its head row and as many of its text rows as the screen's height leaves
/// ([`thought_room`]), never more than it has.
fn thought_want(state: &State) -> u16 {
    let Some(reasoning) = state.mode.run().and_then(|run| run.reasoning.as_ref()) else {
        return 0;
    };
    let text = match state.show.thinking() {
        Thinking::Off => return 0,
        Thinking::Line => 0,
        Thinking::Full => {
            let rows = thought_rows(reasoning.full(), state.cols, state.palette).len();
            // Held open by `Ctrl-E`, the thought takes what the screen has left; the shares give it no more.
            let room = if state.thought_all {
                usize::MAX
            } else {
                thought_room(state.rows)
            };
            rows.min(room)
        }
    };
    u16::try_from(1 + text).unwrap_or(1)
}

/// Whether the hint row holds the answer to what is being typed: a search through the earlier prompts, the files an `@`
/// offers, the commands a `/` completes, or the wait for the earlier prompts to be read ([`draw_hint`] draws each).
fn hint_answers(state: &State) -> bool {
    state.composer.search_view().is_some()
        || state.mention_row().is_some()
        || state.offer().is_some()
        || state.earlier_awaited()
}

/// Rows wanted by an inline `/` or `@` completion popup above the status rule.
fn popup_want(state: &State) -> u16 {
    if state.rows < POPUP_MIN_ROWS
        || (state.menu.is_some() && state.menu_len() > 0)
        || state.mode.run().and_then(Run::card).is_some()
        || state.composer.is_searching()
    {
        return 0;
    }
    let count = |n: usize| u16::try_from(n).unwrap_or(u16::MAX).min(POPUP_MAX_ROWS);
    let mention = state.mention_popup_count();
    if mention > 0 {
        return count(mention);
    }
    if let Some(Offer::Names(names)) = state.offer() {
        return count(names.len());
    }
    0
}

/// Shares out the rows of a terminal: [`crate::layout::share`] decides, this says what the state wants.
pub(crate) fn plan(state: &State) -> Plan {
    let shares = share(&wants(state));
    let (_, caret_row) = state.composer.caret(state.cols);
    let composer_first = (caret_row + 1).saturating_sub(usize::from(shares.composer));
    Plan {
        settle: shares.settle,
        tail: shares.tail,
        reasoning: shares.reasoning,
        tools: shares.tools,
        approval: shares.card,
        status: shares.status,
        composer: shares.composer,
        composer_first,
        queued: shares.queued,
        hint: shares.hint,
        menu: shares.menu,
        note: shares.note,
        popup: shares.popup,
        todo: shares.todo,
        todo_blank: shares.todo_blank,
    }
}

/// The command the person typed with `!`, or the engine being connected to for `/model NAME`, while it runs: its own
/// live row (a name and what it is about), above the model's tools (such a run has none).
fn work_row(state: &State) -> Option<(&'static str, &str)> {
    match state.mode.run().map(|run| &run.work) {
        Some(Work::Shell { command }) => Some(("!", command.as_str())),
        Some(Work::Switch { engine }) => Some(("connecting to", engine.as_str())),
        Some(Work::Model) | None => None,
    }
}

/// The tools the running turn has running: none while idle.
fn running_tools(state: &State) -> &[RunningTool] {
    state.mode.run().map_or(&[], |run| run.tools.as_slice())
}

/// What was queued behind the running turn: none while idle.
fn queued(state: &State) -> &[Queued] {
    state.mode.run().map_or(&[], |run| run.queued.as_slice())
}

/// What the width of the status rule alone decides, widest first. As the row narrows, the eyes go and the words take
/// their cells, then the breadcrumb; the rest of the row (the mode's word, the sandbox's words and how much of the left
/// words is cut) is decided by what fits beside them, and the mode's own `mode` word goes below the first of these
/// widths too ([`crate::permission::mode_line`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Room {
    /// From [`EYES_COLS`] columns: Gleed's eyes and a space at the left end, and room for the breadcrumb.
    Whole,
    /// From [`CRUMB_COLS`] columns: no eyes, the words start at the rule's first cell, and room for the breadcrumb.
    Words,
    /// Narrower: no eyes and no breadcrumb: the left words, the sandbox's words and the mode's word.
    State,
}

/// The narrowest row that has room for the breadcrumb, the tree's path to where the conversation is.
// PIN(2026-12-12): the width the breadcrumb has needed since it was drawn (design value, 2026-12-10); named here so
// the rule of a narrow row is one function.
pub(crate) const CRUMB_COLS: u16 = 30;

impl Room {
    /// What a rule of `width` columns keeps by its width alone.
    pub(crate) const fn at(width: u16) -> Room {
        if width >= EYES_COLS {
            Room::Whole
        } else if width >= CRUMB_COLS {
            Room::Words
        } else {
            Room::State
        }
    }

    /// What the status rule of `state` keeps: what its width keeps, less the eyes when the person turned them off
    /// (`show.eyes`), so the rule is drawn as a narrow terminal's is, the words from its first cell, at every width.
    pub(crate) fn of(state: &State) -> Room {
        let room = Room::at(state.cols);
        if room == Room::Whole && state.show.row(ShowKey::Eyes) == Row::Hidden {
            Room::Words
        } else {
            room
        }
    }

    /// Whether the rule has room for the breadcrumb.
    pub(crate) const fn crumb(self) -> bool {
        matches!(self, Room::Whole | Room::Words)
    }
}

/// The cells that stand at the rule's left end with nothing after them but the rule: Gleed's eyes, two cells, on a
/// terminal that draws them; nothing on one too narrow for them. The rule's own space follows.
fn eyes_line(state: &State, eyes: Eyes) -> Line {
    match Room::of(state) {
        Room::Whole => eyes.line(state.now, state.motion, state.palette),
        Room::Words | Room::State => Line::new(),
    }
}

/// The cells that stand at the rule's left end before words: Gleed's eyes and a space, three cells, on a terminal that
/// draws them; nothing on one too narrow for them, where the words start at the rule's first cell.
fn lead_line(state: &State, eyes: Eyes) -> Line {
    match Room::of(state) {
        Room::Whole => eyes.lead(state.now, state.motion, state.palette),
        Room::Words | Room::State => Line::new(),
    }
}

/// The left piece of the status rule: what is happening, or nothing when idle and not editing. While a turn runs its
/// first cells are Gleed's eyes ([`Run::eyes`]), which say what the turn is doing as the rule's words do.
fn status_left(state: &State, plan: Plan, width: u16) -> Option<Line> {
    let palette = state.palette;
    let run = match &state.mode {
        Mode::Running(run) => run,
        Mode::Idle {
            compose: Compose::Branch(editing),
            ..
        } => return Some(editing_line(state, *editing, width)),
        Mode::Idle {
            compose: Compose::Message { after },
            ..
        } => return after_line(state, *after, width),
    };
    let eyes = run.eyes(&state.stream, state.doing_row());
    let mut lead = lead_line(state, eyes);
    Some(match &run.activity {
        Activity::Free {
            stage: Stage::Stopping,
            ..
        } => {
            lead.push_text("stopping…", palette.style(Role::Dim));
            lead
        }
        Activity::Free {
            stage: Stage::Waiting { kind, since },
            ..
        } => wait_line(
            &lead,
            Awaited::Core(kind),
            state.now.since(*since),
            state.now,
            state.motion,
            width,
            palette,
        ),
        Activity::Deciding { card, .. } => {
            // The card above says what; the one-row form leaves the status rule to say it.
            let what = card.what();
            let shown = if plan.approval >= 3 {
                Shown::OnCard
            } else {
                Shown::Here(&what)
            };
            wait_line(
                &lead,
                Awaited::Decision(shown),
                state.now.since(card.since),
                state.now,
                state.motion,
                width,
                palette,
            )
        }
        Activity::Free {
            stage: Stage::Working,
            ..
        } => {
            // One ember on screen: a running tool or the thinking row carries it when there is one, and the output's
            // cursor once the first token is in. Then Gleed's eyes are open and still, and the word goes.
            working_line(
                &lead,
                state.now.since(run.since),
                eyes == Eyes::Working,
                state.now,
                state.motion,
                palette,
            )
        }
    })
}

/// The status rule's left piece after a turn that ended well: Gleed's eyes, shut, in the first cells while the rule
/// waits out its four ticks (`COOL_TICKS`), then `done in 14s`, which takes the cells. A row too narrow for any words has the
/// rule alone. A turn under a second that measured no rate has no words: the eyes show for those ticks all the same, and
/// then the cells are
/// the rule's.
fn after_line(state: &State, after: After, width: u16) -> Option<Line> {
    let palette = state.palette;
    match after {
        After::Nothing => None,
        After::Done { took } => done_line(took.masked(state.show.speed), width, palette),
        After::Cooling { said: _, since: _ } => {
            (Room::of(state) == Room::Whole).then(|| eyes_line(state, Eyes::Done))
        }
    }
}

/// The status rule's left piece while the person edits an earlier turn's message: which turn, where the branch
/// starts, and what moving there costs.
fn editing_line(state: &State, editing: Editing, width: u16) -> Line {
    let palette = state.palette;
    let mut line = Line::styled("editing ", palette.style(Role::Accent).bold());
    line.push_text(
        &format!("turn {}", editing.from_turn + 1),
        palette.style(Role::Accent).bold(),
    );
    let turn = line.clone();
    line.push_text(" · ", palette.style(Role::Faint));
    line.push_text(
        &format!("branch from turn {}", editing.from_turn),
        palette.style(Role::Dim),
    );
    let branch = line.clone();
    line.push_text(" · ", palette.style(Role::Faint));
    match editing.price.cost() {
        Cost::Warm(Tail::Nothing) => line.push_text("warm", palette.style(Role::Accent)),
        Cost::Warm(Tail::Reads(reread)) => line.push_text(
            &format!("warm, re-reads {}", at_most(reread.tokens)),
            palette.style(Role::Accent),
        ),
        Cost::Cold(reread) => line.push_text(
            &format!("re-reads {}", at_most(reread.tokens)),
            palette.style(Role::Cold),
        ),
        Cost::Unknown => line.push_text("price unknown", palette.style(Role::Dim)),
    }
    // Whole pieces go from the end as the row narrows: the price, then where the branch starts.
    first_fitting([line, branch, turn], width)
}

/// The status rule: what is happening at the left (Gleed's eyes, then the words), the permission mode at the right end,
/// and between them the breadcrumb in what the row has left (at most half of it and 48 cells; none under 8).
///
/// **A narrow row.** By width alone ([`Room`]): from [`EYES_COLS`] columns the rule's first three cells are Gleed's
/// eyes and a space; below them the eyes go and the words take their cells; below [`CRUMB_COLS`] columns the breadcrumb
/// goes too.
/// What is left by what fits has one priority, stated once: the mode word comes first (it is always there when the host
/// named a mode and the row is wide enough for the word), then the left words, which are cut to fit beside it, then
/// the breadcrumb. One exception: while a card's question is on this row (a terminal too short for the card), the
/// question is whole and the mode word gives way, since a person must read what they are asked. The model's name is on
/// the hint row, not here, so the two never compete for a cell.
///
/// The sandbox's words, when the host said the machine could not give it (`no sandbox: NAME`), ride in the same piece as
/// the mode word, to its left, and have its priority: the left words are cut to leave room for the short form
/// (`no sandbox`) beside the mode word, and the name after it shows when the row has the cells. On a row too narrow for
/// both words (under 22 cells with `mode edits` bare beside it) the sandbox's words stay and the mode word goes.
fn draw_status(state: &State, plan: Plan, buf: &mut Buffer, y: u16) {
    let width = buf.width();
    let label = match state.shown_mode {
        ModeShown::Is(mode) => Some(mode_line(mode, width, state.palette)),
        ModeShown::Hidden => None,
    };
    let label_width = label.as_ref().map_or(0, Line::width);
    let sandbox = state.shown_sandbox.forms(state.palette);
    // The shortest form of the sandbox's words, and the separator when the mode word is beside it.
    let floor = sandbox.last().map_or(0, |form| {
        form.width() + if label.is_some() { SEPARATOR } else { 0 }
    });
    // The label needs its space before it and its rule after it, and the left words one space before the fill.
    let reserve = if label.is_some() || !sandbox.is_empty() {
        label_width + floor + 5
    } else {
        0
    };
    let question_here = matches!(
        state.mode.run().map(|run| &run.activity),
        Some(Activity::Deciding { .. })
    ) && plan.approval < 3;
    let (left, label) = if question_here {
        // The question whole; the label in whatever it leaves, the word alone when `mode edits` does not fit.
        let left = status_left(state, plan, width);
        let label = match state.shown_mode {
            ModeShown::Is(mode) => {
                mode_fitting(mode, right_room(left.as_ref(), width), state.palette)
            }
            ModeShown::Hidden => None,
        };
        (left, label)
    } else {
        let left = status_left(state, plan, width.saturating_sub(reserve))
            .map(|left| left.truncated(width.saturating_sub(reserve)));
        let fits = right_room(left.as_ref(), width) >= label_width;
        (left, label.filter(|_| fits))
    };
    let label = with_sandbox(
        &sandbox,
        label,
        right_room(left.as_ref(), width),
        state.palette,
    );
    let label_width = label.as_ref().map_or(0, Line::width);
    let room = right_room(left.as_ref(), width).saturating_sub(label_width);
    let crumb_room = if Room::at(width).crumb() && !state.tree.is_empty() {
        // The breadcrumb and the mode word are one piece, three cells apart.
        let apart = if label.is_some() { 3 } else { 0 };
        (width / 2).min(48).min(room.saturating_sub(apart))
    } else {
        0
    };
    let crumb = (crumb_room >= 8)
        .then(|| {
            state
                .tree
                .breadcrumb(crumb_room, state.palette, state.crumb_heat())
        })
        .filter(|crumb| !crumb.is_empty());
    let right = match (crumb, label) {
        (Some(mut crumb), Some(label)) => {
            crumb.push_text(" · ", state.palette.style(Role::Faint));
            crumb.append(&label);
            Some(crumb)
        }
        (Some(only), None) | (None, Some(only)) => Some(only),
        (None, None) => None,
    };
    let right = attach_cockpit_badges(state, plan, left.as_ref(), right, width);
    let glow = status_rule_glow(state);
    let line = status_rule(left.as_ref(), right.as_ref(), glow, width, state.palette);
    // The rule is built to the width: nothing to cut.
    buf.put_line(0, y, &line, width);
}

/// Computes the explicit [`RuleGlow`] for the status rule from the current UI mode, theme shimmer, and motion setting.
fn status_rule_glow(state: &State) -> RuleGlow {
    if state.motion != Motion::Full {
        return RuleGlow::Still;
    }
    let theme_wave = |progress| RuleGlow::Wave {
        peak: 5,
        progress,
        span: u16::try_from(THEME_PULSE_TICKS).unwrap_or(8),
    };
    match &state.mode {
        Mode::Running(run) if !run.activity.stopping() => {
            let peak = rule_glow(run.pulse(), state.now, state.motion);
            match run.pulse() {
                Pulse::Held => RuleGlow::Held { peak },
                Pulse::Breathing => RuleGlow::Breathing {
                    peak,
                    tick: tick_of(state.now),
                },
            }
        }
        Mode::Running(_) => RuleGlow::Still,
        Mode::Idle {
            compose: Compose::Message { after },
            ..
        } => {
            if let Some(progress) = state.theme_pulse.progress(state.now) {
                theme_wave(progress)
            } else if let After::Cooling { since, .. } = after {
                let step = state.now.since(*since) / TICK_MS;
                if step < COOL_TICKS {
                    let peak = u8::try_from(COOL_TICKS.saturating_sub(step)).unwrap_or(1);
                    RuleGlow::Wave {
                        peak,
                        progress: u16::try_from(step + 1).unwrap_or(1),
                        span: u16::try_from(COOL_TICKS).unwrap_or(4),
                    }
                } else {
                    RuleGlow::Still
                }
            } else {
                RuleGlow::Still
            }
        }
        Mode::Idle {
            compose: Compose::Branch(_),
            ..
        } => state
            .theme_pulse
            .progress(state.now)
            .map_or(RuleGlow::Still, theme_wave),
    }
}

/// Minimum terminal columns before the status rule adds optional cockpit badges (git branch, context micro-bar).
const COCKPIT_MIN_COLS: u16 = 60;
/// Cells in the context window micro-bar (`▪▪▫▫▫`), East Asian Narrow glyphs only.
const MICRO_BAR_CELLS: usize = 5;

/// Renders a 5-cell narrow micro-bar (`▪` filled, `▫` empty) coloured by fill ratio: accent (<60%), warn (60..85%),
/// error (>=85%). It stands still: the context's gauge is not motion.
fn context_micro_bar(used: u64, window: u64, palette: Palette) -> Line {
    let pct = share_of(used, window);
    let filled = usize::try_from(
        used.saturating_mul(MICRO_BAR_CELLS as u64)
            .saturating_add(window / 2)
            .checked_div(window)
            .unwrap_or(0),
    )
    .unwrap_or(MICRO_BAR_CELLS)
    .min(MICRO_BAR_CELLS);
    let mut line = Line::new();
    line.push_known("▪".repeat(filled), palette.style(context_fill_role(pct)));
    line.push_known(
        "▫".repeat(MICRO_BAR_CELLS - filled),
        palette.style(Role::Faint),
    );
    line
}

/// Colour role for a context fill percentage: neutral/accent below 60%, warn at 60..85%, error from 85%.
const fn context_fill_role(pct: u64) -> Role {
    if pct >= 85 {
        Role::Error
    } else if pct >= 60 {
        Role::Warn
    } else {
        Role::Accent
    }
}

/// Appends optional cockpit badges (`git:<branch>`, 5-cell context micro-bar) to the right side of the status rule
/// whenever `width >= COCKPIT_MIN_COLS` and enough room remains after the left words, breadcrumb, and mode label. The
/// micro-bar is the hint row's `ctx (NN%)` figure for a terminal with no hint row ([`Plan::hint_shown`]): where the row
/// is there, it says the context and the rule does not say it twice.
fn attach_cockpit_badges(
    state: &State,
    plan: Plan,
    left: Option<&Line>,
    mut right: Option<Line>,
    width: u16,
) -> Option<Line> {
    if width < COCKPIT_MIN_COLS {
        return right;
    }
    let palette = state.palette;
    let total_room = right_room(left, width);
    // Keep at least 6 rule cells visible so the status rule never collapses into a wall of labels.
    let budget = total_room.saturating_sub(6);
    let mut prepend = |badge: Line| {
        let cur_w = right.as_ref().map_or(0, Line::width);
        let sep = if right.is_some() { SEPARATOR } else { 0 };
        if cur_w + sep + badge.width() <= budget {
            let mut next = badge;
            if let Some(existing) = right.take() {
                next.push_text(" · ", palette.style(Role::Faint));
                next.append(&existing);
            }
            right = Some(next);
        }
    };
    if let Some(branch) = &state.git_branch {
        let mut badge = Line::styled("git:", palette.style(Role::Dim));
        badge.push_text(branch, palette.style(Role::Code));
        prepend(badge);
    }
    if let Some((used, Some(window))) = state.context
        && window.0 > 0
        && !plan.hint_shown()
    {
        prepend(context_micro_bar(used.0, window.0, palette));
    }
    right
}

/// The key hints under the composer for what the person can do now, cut from the end to fit. The key that adds a line
/// is named from the terminal's keys ([`crate::Keys::newline`]), the one owner of those words.
fn hint_pairs(state: &State) -> Cow<'static, [(&'static str, &'static str)]> {
    match &state.mode {
        Mode::Running(run) => match &run.activity {
            Activity::Deciding { .. } => Cow::Borrowed(&[("←→", "choose"), ("⏎", "confirm")]),
            Activity::Free {
                stage: Stage::Stopping,
                ..
            } => Cow::Borrowed(&[]),
            Activity::Free {
                stage: Stage::Working | Stage::Waiting { .. },
                ..
            } => {
                if !state.composer.is_empty() {
                    Cow::Borrowed(&[("⏎", "queue"), ("esc", "stop")])
                } else if !run.queued.is_empty() {
                    Cow::Borrowed(&[("↑", "edit queued"), ("esc", "stop")])
                } else if let Some(offer) = state.thought_hint() {
                    // A thought shown whole and cut names the key that opens it in place; the hint is the last, so a
                    // short screen drops it first.
                    Cow::Owned(vec![("esc", "stop"), ("^T", "tree"), ("^E", offer)])
                } else {
                    Cow::Borrowed(&[("esc", "stop"), ("^T", "tree")])
                }
            }
        },
        Mode::Idle {
            compose: Compose::Branch(_),
            ..
        } => Cow::Borrowed(&[("⏎", "send as a branch"), ("esc", "cancel")]),
        // While a menu has the keys the row says how to use it: what the keys do is what it shows, by the menu's kind.
        Mode::Idle {
            compose: Compose::Message { .. },
            ..
        } => match state.menu.filter(|_| state.menu_has_keys()) {
            Some(open) => Cow::Borrowed(how_to(open.kind)),
            None => Cow::Owned(vec![
                ("⏎", "send"),
                (state.keys.newline().hint, "newline"),
                ("^T", "tree"),
                ("^O", "sessions"),
            ]),
        },
    }
}

/// How much of the context's gauge a form of the status line shows: the window and its share, the share, or the
/// count alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meter {
    /// `44k/131k ctx (33%)`: the count, the window and the share (the window and the share only where the engine's
    /// config entry names the window).
    Whole,
    /// `44k ctx (33%)`: the count and the share.
    Share,
    /// `44k ctx`.
    Count,
}

/// The status line at the right of the hint row, longest form first: the served model, how much of the context
/// window the last request filled, how much of the last run was warm and the session's title (`qwen3.8-27b ·
/// 44k/131k ctx (33%) · 68% warm · fix parser`). Each piece shows only when the core gave it. The context is the last
/// request's prompt as the engine counted it, so it shows nothing before a request reports, and after a compaction
/// until the next one does; its window and share show only where the config names the window.
///
/// Longest first: the four pieces; without the title; the count with its share but not the window; the count alone;
/// then the model and the warmth with no count, the count and the warmth with no model, and the warmth. The meter yields
/// to the model name (a rule of 2026-12-11): a form that shows the meter without the model comes only after
/// every form that shows the model, so the row has the meter without the model only where no form with the model fits.
fn gauge_forms(state: &State) -> Vec<(Line, bool)> {
    let palette = state.palette;
    let warm = state.last_usage.as_ref().map(|reuse| {
        let pct = percent_warm(reuse.reused.0, reuse.reread.0);
        // Coloured by the verdict when there is one; neutral without.
        let role = match &reuse.verdict {
            Some(crate::event::UiVerdict::Met) => Role::Accent,
            Some(_) => Role::Cold,
            None => Role::Text,
        };
        let mut line = Line::styled(&format!("{pct}%"), palette.style(role));
        line.push_text(" warm", palette.style(Role::Dim));
        line
    });
    // The context in use: the core's figure, or the last request's prompt when it gave none.
    let context = state.context.or_else(|| {
        state.last_usage.as_ref().map(|reuse| {
            (
                crate::event::Tokens(reuse.reused.0.saturating_add(reuse.reread.0)),
                None,
            )
        })
    });
    let ctx = |meter: Meter| {
        context.map(|(used, window)| {
            let mut line = Line::styled(&format_tokens(used), palette.style(Role::Text));
            if meter == Meter::Whole
                && let Some(window) = window
            {
                line.push_text("/", palette.style(Role::Faint));
                line.push_text(&format_tokens(window), palette.style(Role::Dim));
            }
            line.push_text(" ctx", palette.style(Role::Dim));
            if meter != Meter::Count
                && let Some(window) = window
            {
                let pct = share_of(used.0, window.0);
                // A full context is a warning in the figure's own place and never motion: from 60 % the share is Warn.
                let pct_style = if pct >= 60 {
                    palette.style(Role::Warn)
                } else {
                    palette.style(Role::Dim)
                };
                line.push_text(&format!(" ({pct}%)"), pct_style);
            }
            // The images the figure does not hold: their tokens are the engine's to count, so only their number shows,
            // until the next request reports (the vision design §e).
            if state.uncounted_images > 0 {
                line.push_text(
                    &images_words(state.uncounted_images, meter),
                    palette.style(Role::Dim),
                );
            }
            line
        })
    };
    let model = state
        .model
        .as_deref()
        .map(|model| Line::styled(&clean(model), palette.style(Role::Dim)));
    let join = |pieces: Vec<Option<Line>>| {
        let mut line = Line::new();
        for piece in pieces.into_iter().flatten() {
            if !line.is_empty() {
                line.push_text(" · ", palette.style(Role::Faint));
            }
            line.append(&piece);
        }
        line
    };
    // The session's title, whole or not at all (a cut one ends mid-word, and the breadcrumb already says where the chat
    // is): it shows only when it fits a glance, and goes first when room is short.
    let title = state
        .title
        .as_deref()
        .map(|title| Line::styled(&clean(title), palette.style(Role::Dim)))
        .filter(|title| title.width() <= TITLE_CELLS);
    // The title is the least of it: it shows only beside every key.
    let mut forms = Vec::new();
    if title.is_some() {
        let all = join(vec![model.clone(), ctx(Meter::Whole), warm.clone(), title]);
        forms.push((all, true));
    }
    forms.extend([
        (
            join(vec![model.clone(), ctx(Meter::Whole), warm.clone()]),
            false,
        ),
        (
            join(vec![model.clone(), ctx(Meter::Share), warm.clone()]),
            false,
        ),
        (
            join(vec![model.clone(), ctx(Meter::Count), warm.clone()]),
            false,
        ),
        // The meter is gone and the model stays.
        (join(vec![model, warm.clone()]), false),
        // Not even the model with the warmth fits: a meter that fits goes before the warmth, for the model had its turn.
        (join(vec![ctx(Meter::Count), warm.clone()]), false),
        (join(vec![warm]), false),
    ]);
    forms.retain(|(form, _)| !form.is_empty());
    forms.dedup_by(|(b, _), (a, _)| a == b);
    forms
}

/// `+2 images (counted by the engine)`: what the status line says of images the context figure does not count. The
/// whole form says who counts them; the narrower forms say the number alone.
fn images_words(images: u32, meter: Meter) -> String {
    let noun = if images == 1 { "image" } else { "images" };
    match meter {
        Meter::Whole => format!(" +{images} {noun} (counted by the engine)"),
        Meter::Share | Meter::Count => format!(" +{images} {noun}"),
    }
}

/// The share of `window` that `used` is, in whole percent, rounded down: never 100 while the window has room. A window
/// of zero tokens has no share, and `0` is what the arithmetic gives it.
fn share_of(used: u64, window: u64) -> u64 {
    used.saturating_mul(100).checked_div(window).unwrap_or(0)
}

/// The hint row's left side while the composer is a `/` and letters: what the commands offer, in the forms
/// [`completion_forms`], with the status line on the right where the whole of it fits beside it, else alone, cut
/// with `…` inside the width. The same row as the keys' and the same owner of what it may show: the state's offer,
/// which Tab writes out ([`State::offer`]).
fn draw_completion(state: &State, buf: &mut Buffer, y: u16, offer: &Offer) {
    let forms = completion_forms(offer, state.composer.text(), state.palette);
    draw_forms(state, buf, y, forms);
}

/// `forms` (longest first) on the hint row: the first that fits beside the status line where it is allowed beside it,
/// else the first that fits alone, the last one cut to the width.
fn draw_forms(state: &State, buf: &mut Buffer, y: u16, forms: Vec<Form>) {
    let width = buf.width();
    for (gauge, _) in gauge_forms(state) {
        let beside = forms
            .iter()
            .filter(|form| form.beside_status)
            .find(|form| form.line.width() + gauge.width() + 2 <= width);
        if let Some(form) = beside {
            buf.put_line(0, y, &form.line, width);
            buf.put_line(width - gauge.width(), y, &gauge, width);
            return;
        }
    }
    let alone = first_fitting(forms.into_iter().map(|form| form.line), width);
    buf.put_line(0, y, &alone, width);
}

/// The hint row while a search through the history is open, longest form first: what is searched for, where it stands and
/// the keys that matter. Nothing beside it but the status line where it fits.
fn search_forms(search: &SearchView<'_>, palette: Palette) -> Vec<Form> {
    let ash = palette.style(Role::Dim);
    let bright = palette.style(Role::Text);
    let query = clean(search.query);
    let head = |line: &mut Line| {
        line.push_text("search", ash);
        if !query.is_empty() {
            line.push_text(" ", Style::DEFAULT);
            line.push_text(&query, bright);
        }
    };
    let keys = |pairs: &[(&str, &str)]| {
        let mut line = Line::styled("  ", Style::DEFAULT);
        head(&mut line);
        let place;
        let tail: &str = match search.position {
            Position::Asking => "  type to look through earlier prompts",
            Position::Missing => "  no match",
            Position::At { nth, of } => {
                place = format!("  {nth}/{of}");
                &place
            }
        };
        line.push_text(tail, ash);
        line.push_text("  ", Style::DEFAULT);
        line.append(&hints(pairs, palette));
        line
    };
    let older = ("^R", "older");
    let take = ("⏎", "take");
    let back = ("esc", "back");
    let pairs: Vec<Vec<(&str, &str)>> = match search.position {
        Position::At { .. } => vec![vec![older, take, back], vec![take, back], vec![back]],
        Position::Asking | Position::Missing => vec![vec![back]],
    };
    let mut forms: Vec<Form> = pairs
        .iter()
        .map(|pairs| Form {
            line: keys(pairs),
            beside_status: true,
        })
        .collect();
    let mut bare = Line::styled("  ", Style::DEFAULT);
    head(&mut bare);
    forms.push(Form {
        line: bare,
        beside_status: false,
    });
    forms
}

/// The hint row while the earlier prompts are being read and a key found none to recall, longest form first: the read is
/// the host's and has not landed; the key is not applied when it does.
fn earlier_forms(palette: Palette) -> Vec<Form> {
    let ash = palette.style(Role::Dim);
    let form = |text: &str, beside_status: bool| {
        let mut line = Line::styled("  ", Style::DEFAULT);
        line.push_text(text, ash);
        Form {
            line,
            beside_status,
        }
    };
    vec![
        form("reading earlier prompts…", true),
        form("reading…", false),
    ]
}

/// Navigation hints for the hint row when the multi-row `/` command popup is open above the status rule, avoiding
/// repeating the command list twice on screen.
fn slash_popup_hint_forms(palette: Palette) -> Vec<Form> {
    let sets: [&[(&str, &str)]; 3] = [
        &[
            ("^N/^P", "pick"),
            ("tab", "complete"),
            ("⏎", "run"),
            ("esc", "clear"),
        ],
        &[("tab", "complete"), ("⏎", "run"), ("esc", "clear")],
        &[("tab", "complete"), ("⏎", "run")],
    ];
    sets.into_iter()
        .map(|pairs| {
            let mut line = Line::styled("  ", Style::DEFAULT);
            line.append(&hints(pairs, palette));
            Form {
                line,
                beside_status: true,
            }
        })
        .collect()
}

fn draw_hint(state: &State, buf: &mut Buffer, y: u16, popup_open: bool) {
    let width = buf.width();
    if let Some(search) = state.composer.search_view() {
        draw_forms(state, buf, y, search_forms(&search, state.palette));
        return;
    }
    if let Some(row) = state.mention_row() {
        draw_forms(state, buf, y, mention_forms(&row, width, state.palette));
        return;
    }
    if let Some(offer) = state.offer() {
        if popup_open
            && let Offer::Names(names) = &offer
            && state
                .slash_pick
                .index_for(state.composer.text(), names.len())
                .is_some()
        {
            draw_forms(state, buf, y, slash_popup_hint_forms(state.palette));
        } else {
            draw_completion(state, buf, y, &offer);
        }
        return;
    }
    if state.earlier_awaited() {
        draw_forms(state, buf, y, earlier_forms(state.palette));
        return;
    }
    let pairs = hint_pairs(state);
    let forms = gauge_forms(state);
    // Priority: the first keys (`MIN_KEYS`), then the status, longest form first, then the rest of the keys one by
    // one, then the session title. Below that the keys stand alone, as many as fit whole.
    let keys = |n: usize| {
        let mut left = Line::styled("  ", Style::DEFAULT);
        left.append(&hints(pairs.get(..n).unwrap_or(&[]), state.palette));
        left
    };
    let fits = |left: &Line, gauge: &Line| left.width() + gauge.width() + 2 <= width;
    let floor = MIN_KEYS.min(pairs.len());
    for (gauge, every_key) in &forms {
        let floor = if *every_key { pairs.len() } else { floor };
        if let Some(left) = (floor..=pairs.len())
            .rev()
            .map(keys)
            .find(|left| fits(left, gauge))
        {
            buf.put_line(0, y, &left, width);
            buf.put_line(width - gauge.width(), y, gauge, width);
            return;
        }
    }
    if let Some(left) = (0..=pairs.len())
        .rev()
        .map(keys)
        .find(|left| left.width() <= width || left.width() <= 2)
    {
        buf.put_line(0, y, &left.truncated(width), width);
    }
}

/// The messages queued behind the running turn, one per row under the composer: `↳ wire the docs too · queued,
/// sends when this turn ends`. More than fit fold into the last row's count.
fn draw_queued(state: &State, buf: &mut Buffer, y: u16, rows: u16) {
    let width = buf.width();
    let palette = state.palette;
    let shown = usize::from(rows);
    let queued = queued(state);
    for (slot, text) in queued.iter().take(shown).enumerate() {
        let more = if slot + 1 == shown {
            queued.len() - shown
        } else {
            0
        };
        let typed = text.typed();
        let first_line = typed.lines().next().unwrap_or("");
        let note = if more > 0 {
            format!("queued, +{more} more")
        } else {
            "queued, sends when this turn ends".to_owned()
        };
        let form = |note: &str| {
            let mut line = Line::styled("  ↳ ", palette.style(Role::Faint));
            line.push_text(first_line, palette.style(Role::Text));
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(note, palette.style(Role::Dim));
            line
        };
        // The note shrinks to its first word before the message is cut.
        let line = [form(&note), form("queued")]
            .into_iter()
            .find(|line| line.width() <= width)
            .unwrap_or_else(|| {
                let mut line = Line::styled("  ↳ ", palette.style(Role::Faint));
                let room = width.saturating_sub(line.width() + 9);
                line.append(&Line::styled(first_line, palette.style(Role::Text)).truncated(room));
                line.push_text(" · ", palette.style(Role::Faint));
                line.push_text("queued", palette.style(Role::Dim));
                line.truncated(width)
            });
        buf.put_line(0, y + u16::try_from(slot).unwrap_or(0), &line, width);
    }
}

fn draw_tools(state: &State, buf: &mut Buffer, y: u16, rows: u16) {
    let width = buf.width();
    let palette = state.palette;
    let mut y = y;
    let mut rows = rows;
    if let Some(fold) = &state.fold
        && rows > 0
    {
        let line = fold.line(width, palette);
        buf.put_line(0, y, &line, width);
        y += 1;
        rows -= 1;
    }
    if rows == 0 {
        return;
    }
    // A shell run or a switch has no model tools: its one live row is the command, named by the `!` the person typed, or
    // the engine being connected to.
    if let Some((name, about)) = work_row(state) {
        let line = live_row(
            state,
            name,
            Some(about),
            state.mode.run().map(|run| run.since),
        );
        buf.put_line(0, y, &line, width);
        return;
    }
    let tools = running_tools(state);
    for (slot, tool) in tools.iter().take(usize::from(rows)).enumerate() {
        let row = y + u16::try_from(slot).unwrap_or(0);
        let more = tools.len() - usize::from(rows);
        if slot + 1 == usize::from(rows) && more > 0 {
            let text = format!("+{} more running", more + 1);
            buf.put_line(
                0,
                row,
                &Line::styled(&text, palette.style(Role::Dim)).truncated(width),
                width,
            );
            continue;
        }
        let line = live_row(state, &tool.name, tool.command.as_deref(), Some(tool.since));
        buf.put_line(0, row, &line, width);
    }
}

/// One live row of something running: `◐ shell cargo test (3s)`, the ember, the shimmering name, the command cut to
/// the room left and the time since `since` (none when the run has no start). A live row stands on the terminal's own
/// background, with no band: a band marks a selected row or a block of content. The tool's name and the elapsed time are
/// not cut, and the time is the quiet one of every live clock.
fn live_row(state: &State, name: &str, command: Option<&str>, since: Option<Mono>) -> Line {
    let width = state.cols;
    let palette = state.palette;
    let (glyph, style) = ember(state.now, state.motion, palette);
    let mut line = Line::styled(glyph, style);
    line.push_text(" ", Style::DEFAULT);
    line.append(&glowing_word(
        name,
        state.now,
        state.motion,
        palette,
        Emphasis::Bold,
    ));
    let tail = since.map(|since| format!("({})", elapsed(state.now.since(since))));
    let tail_w = tail.as_deref().map_or(0, |t| display_width(t) + 1);
    let room = width.saturating_sub(line.width() + tail_w + 1);
    if let Some(command) = command {
        let shown = Line::styled(command, palette.style(Role::Code)).truncated(room);
        if !shown.is_empty() {
            line.push_text(" ", Style::DEFAULT);
            line.append(&shown);
        }
    }
    if let Some(tail) = tail {
        line.push_text(" ", Style::DEFAULT);
        line.push_text(&tail, palette.style(Role::Dim));
    }
    line.truncated(width)
}

/// Whether the answer is streaming right now: a turn works with nothing in front of its text (a decision, a wait or
/// a stop is its activity; a running tool or a thought are rows of their own).
fn streaming(state: &State) -> bool {
    match &state.mode {
        Mode::Running(run) => match &run.activity {
            Activity::Free {
                stage: Stage::Working,
                ..
            } => match run.ember(&state.stream, state.doing_row()) {
                // With no text shown the status rule (or the todo checklist's doing row) has the ember, and there is no
                // tail row for a cursor.
                Ember::Tail | Ember::Todo | Ember::Status => true,
                Ember::Tool | Ember::Thought => false,
            },
            Activity::Free {
                stage: Stage::Waiting { .. } | Stage::Stopping,
                ..
            }
            | Activity::Deciding { .. } => false,
        },
        Mode::Idle { .. } => false,
    }
}

/// The settling piece's rows that are shown: all of them, or without the blank ones when the plan has fewer.
fn settle_shown(settling: &[Line], plan: Plan) -> Vec<&Line> {
    if usize::from(plan.settle) >= settling.len() {
        settling.iter().collect()
    } else {
        settling
            .iter()
            .filter(|line| !line.is_empty())
            .take(usize::from(plan.settle))
            .collect()
    }
}

/// The streaming tail's rows, with the blank row that leads it.
fn tail_len(state: &State) -> usize {
    usize::from(state.stream.lead_blank()) + state.stream.shown().len()
}

/// The rows under the top stack: the line that says what is above the screen, the status rule, the composer, queued
/// messages and the hint row.
fn bottom_rows(plan: Plan) -> u16 {
    plan.note + plan.status + plan.composer + plan.queued + plan.hint
}

/// The rows the live region needs to show this instant's screen; it holds these or more (`State::held`).
pub(crate) fn needed(state: &State) -> u16 {
    let plan = plan(state);
    let settle = settle_shown(&settle_rows(state), plan).len();
    let tail = tail_len(state).min(usize::from(plan.tail));
    u16::try_from(settle + tail)
        .unwrap_or(u16::MAX)
        .saturating_add(
            plan.reasoning
                + plan.tools
                + plan.approval
                + plan.menu.rows()
                + plan.popup
                + plan.todo
                + plan.todo_blank
                + bottom_rows(plan),
        )
        .min(state.rows)
}

/// Draws the settling piece and the streaming tail (with its cursor) from the top; returns the next free row.
fn draw_top(state: &State, buf: &mut Buffer, plan: Plan) -> u16 {
    let width = state.cols;
    let mut y = 0u16;
    let settling = settle_rows(state);
    for line in settle_shown(&settling, plan) {
        buf.put_line(0, y, line, width);
        y += 1;
    }
    let preview;
    let (lead_blank, rows) = if state.stream.is_dirty() {
        preview = state.stream.preview_tail(crate::stream::Layout {
            width,
            rows: state.rows,
            budget: plan.tail,
            palette: state.palette,
        });
        (preview.0, preview.1.as_slice())
    } else {
        (state.stream.lead_blank(), state.stream.shown())
    };
    let total = usize::from(lead_blank) + rows.len();
    let shown_tail = total.min(usize::from(plan.tail));
    let skip = total - shown_tail;
    let mut last_width = 0u16;
    let mut last_fill = Color::Default;
    if lead_blank && skip == 0 {
        y += 1;
    }
    let row_skip = skip.saturating_sub(usize::from(lead_blank));
    for row in rows.iter().skip(row_skip) {
        buf.put_line(0, y, &row.line, width);
        last_width = row.line.width();
        last_fill = row.line.fill();
        y += 1;
    }
    if shown_tail > 0 && streaming(state) && last_width < width {
        let (_, style) = ember(state.now, state.motion, state.palette);
        let style = if last_fill == Color::Default {
            style
        } else {
            style.bg(last_fill)
        };
        buf.put_clean(last_width, y - 1, "▍", style, width);
    }
    y
}

/// Explicit visual tone of the composer's leading prompt glyph (`› `), reacting immediately to what the user is typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerTone {
    /// A turn is running; composer holds a draft or queued prompt.
    Busy,
    /// Editing an earlier turn's prompt to create a branch.
    Branch,
    /// Single-line `!shell` command.
    Shell,
    /// Single-line `/command`.
    Command,
    /// Active `@file` mention at the caret.
    Mention,
    /// Ordinary idle prompt.
    Prompt,
}

impl ComposerTone {
    fn of(state: &State) -> Self {
        match state.mode {
            Mode::Running(_) => Self::Busy,
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            } => Self::Branch,
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            } => {
                let text = state.composer.text();
                let single_line = !text.trim_end().contains('\n');
                if single_line && text.starts_with('!') {
                    Self::Shell
                } else if single_line && text.starts_with('/') && !text.starts_with("//") {
                    Self::Command
                } else if state.mention_row().is_some() {
                    Self::Mention
                } else {
                    Self::Prompt
                }
            }
        }
    }

    fn prompt_style(self, palette: Palette) -> Style {
        match self {
            Self::Busy => palette.style(Role::Faint),
            Self::Branch => palette.style(Role::Hot).bold(),
            Self::Shell => palette.style(Role::Warn).bold(),
            Self::Command | Self::Prompt => palette.style(Role::Accent).bold(),
            Self::Mention => palette.style(Role::Code).bold(),
        }
    }
}

/// Draws the composer at row `y` and returns where the terminal's cursor goes (none while a decision is pending).
fn draw_composer(state: &State, buf: &mut Buffer, y: u16, plan: Plan) -> Option<(u16, u16)> {
    let width = state.cols;
    let palette = state.palette;
    let rows = state.composer.rows(width);
    let prompt_style = ComposerTone::of(state).prompt_style(palette);
    let full_text = state.composer.text();
    let highlight = !state.is_editing();
    let (col, caret_row) = state.composer.caret(width);
    let shown_count =
        usize::from(plan.composer).min(rows.len().saturating_sub(plan.composer_first));
    for (slot, row) in rows
        .iter()
        .skip(plan.composer_first)
        .take(usize::from(plan.composer))
        .enumerate()
    {
        let at = y + u16::try_from(slot).unwrap_or(0);
        let first = plan.composer_first + slot == 0;
        buf.put_line(
            0,
            at,
            &Line::styled(if first { "› " } else { "  " }, prompt_style),
            width,
        );
        let text_room = width.saturating_sub(PROMPT_WIDTH);
        if highlight {
            let styled = composer_row_line(full_text, *row, palette);
            buf.put_line(PROMPT_WIDTH, at, &styled, text_room);
        } else {
            buf.put_str(
                PROMPT_WIDTH,
                at,
                state.composer.row_text(row),
                Style::DEFAULT,
                width,
            );
        }
        if slot + 1 == shown_count && rows.len() > usize::from(plan.composer) {
            let badge = Line::styled(
                &format!("[{}/{}]", caret_row + 1, rows.len()),
                palette.style(Role::Dim),
            );
            let row_w = display_width(state.composer.row_text(row));
            if PROMPT_WIDTH + row_w + badge.width() + 2 <= width {
                buf.put_line(width - badge.width(), at, &badge, badge.width());
            }
        }
    }
    let caret_y = y + u16::try_from(caret_row.saturating_sub(plan.composer_first)).unwrap_or(0);
    let deciding = state.mode.run().and_then(Run::card).is_some();
    (!deciding).then(|| {
        (
            PROMPT_WIDTH
                .saturating_add(col)
                .min(width.saturating_sub(1)),
            caret_y,
        )
    })
}

/// Colors one visual row of the composer in place (zero characters added or removed so caret & IME positions remain
/// exact): leading `/command` in accent, leading `!shell` in warn/code, and `@mention` tokens in code.
fn composer_row_line(full_text: &str, row: VisualRow, palette: Palette) -> Line {
    let slice = full_text.get(row.start..row.end).unwrap_or("");
    if slice.is_empty() {
        return Line::new();
    }
    let single_line = !full_text.trim_end().contains('\n');
    let mut line = Line::new();
    let mut pos = 0usize;
    if single_line && row.start == 0 {
        if let Some(rest) = slice.strip_prefix('!') {
            line.push_text("!", palette.style(Role::Warn).bold());
            if !rest.is_empty() {
                line.push_text(rest, palette.style(Role::Code));
            }
            return line;
        }
        if let Some(after) = slice.strip_prefix('/')
            && !after.starts_with('/')
        {
            let word_end = after.find(char::is_whitespace).unwrap_or(after.len());
            let word = after.get(..word_end).unwrap_or("");
            if word.chars().all(|c| c.is_ascii_alphabetic())
                && (!word.is_empty() || word_end == after.len())
            {
                let cmd_end = 1 + word_end;
                if let Some(cmd) = slice.get(..cmd_end) {
                    line.push_text(cmd, palette.style(Role::Accent).bold());
                }
                pos = cmd_end;
            }
        }
    }
    let mut run_start = pos;
    let bytes = slice.as_bytes();
    while pos < slice.len() {
        let is_at = bytes.get(pos) == Some(&b'@');
        let at_word_start = is_at
            && if pos == 0 {
                row.start == 0
                    || full_text
                        .get(..row.start)
                        .and_then(|head| head.chars().next_back())
                        .is_some_and(char::is_whitespace)
            } else {
                slice
                    .get(..pos)
                    .and_then(|head| head.chars().next_back())
                    .is_some_and(char::is_whitespace)
            };
        if at_word_start {
            if pos > run_start
                && let Some(plain) = slice.get(run_start..pos)
            {
                line.push_text(plain, Style::DEFAULT);
            }
            let end = slice
                .get(pos..)
                .and_then(|tail| tail.find(char::is_whitespace))
                .map_or(slice.len(), |off| pos + off);
            if let Some(token) = slice.get(pos..end) {
                line.push_text(token, palette.on(Role::Code, Tint::Code));
            }
            pos = end;
            run_start = end;
        } else {
            let step = slice
                .get(pos..)
                .and_then(|tail| tail.chars().next())
                .map_or(1, char::len_utf8);
            pos += step;
        }
    }
    if run_start < slice.len()
        && let Some(tail) = slice.get(run_start..)
    {
        line.push_text(tail, Style::DEFAULT);
    }
    line
}

/// Draws the open menu at row `y` in the rows it was given and returns how many it took: the blank row above, the
/// title, the options (a window around the selected one when not all fit), the blank row below.
fn draw_menu(state: &State, buf: &mut Buffer, y: u16, share: MenuShare) -> u16 {
    let Some(menu) = state.menu_rows() else {
        return 0;
    };
    let width = buf.width();
    let mut lines = Vec::new();
    if share.lead_blank {
        lines.push(Line::new());
    }
    if share.title {
        lines.push(menu.title.clone());
    }
    lines.extend(window(
        &menu.options,
        menu.selected,
        usize::from(share.options),
        state.palette,
    ));
    if share.footer > 0
        && let Some(footer) = &menu.footer
    {
        lines.push(footer.clone());
    }
    if share.trail_blank {
        lines.push(Line::new());
    }
    for (slot, line) in lines.iter().enumerate() {
        buf.put_line(0, y + u16::try_from(slot).unwrap_or(0), line, width);
    }
    u16::try_from(lines.len()).unwrap_or(0)
}

/// Draws the inline `/` or `@` completion popup anchored right above the status rule.
fn draw_popup(state: &State, buf: &mut Buffer, y: u16, rows: u16) {
    let width = buf.width();
    let budget = usize::from(rows);
    let lines = if state.mention_popup_count() > 0 {
        state.mention_popup(budget, width)
    } else if let Some(Offer::Names(names)) = state.offer() {
        let picked = state
            .slash_pick
            .index_for(state.composer.text(), names.len());
        command_popup_rows(
            &names,
            state.composer.text(),
            picked,
            budget,
            width,
            state.palette,
        )
    } else {
        return;
    };
    for (slot, line) in lines.iter().enumerate() {
        buf.put_line(0, y + u16::try_from(slot).unwrap_or(0), line, width);
    }
}

/// What covers the whole screen, on the alternate screen.
enum Cover<'a> {
    /// The conversation tree.
    Tree,
    /// The saved sessions.
    Sessions(&'a SessionsModel),
    /// The reasoning and tool-activity inspector.
    Inspect(InspectView),
    /// A waiting tool call shown whole, scrolled to body row `top`.
    Whole { card: &'a Approval, top: usize },
}

/// What covers the screen in `mode`: an overlay the person opened, or a card's whole view; `None` inline.
fn cover(mode: &Mode) -> Option<Cover<'_>> {
    let overlay = match mode {
        Mode::Idle { overlay, .. } => overlay,
        Mode::Running(run) => match &run.activity {
            Activity::Free { overlay, .. } => overlay,
            Activity::Deciding {
                card,
                view: CardView::Whole { top },
            } => return Some(Cover::Whole { card, top: *top }),
            Activity::Deciding {
                view: CardView::Inline,
                ..
            } => return None,
        },
    };
    match overlay {
        Overlay::Closed => None,
        Overlay::Tree => Some(Cover::Tree),
        Overlay::Sessions(list) => Some(Cover::Sessions(list)),
        Overlay::Inspect(view) => Some(Cover::Inspect(*view)),
    }
}

/// Draws the live todo checklist in `budget` rows from row `y`: the run's list, its doing row's mark the ember when no
/// other row carries it ([`Run::doing_mark`]).
fn draw_todo(state: &State, buf: &mut Buffer, y: u16, budget: u16) {
    let (Some(list), Some(run)) = (state.live_todo(), state.mode.run()) else {
        return;
    };
    let mark = run.doing_mark(&state.stream, state.doing_row());
    let rows = todo::live_rows(
        list,
        usize::from(budget),
        state.cols,
        mark,
        state.now,
        state.motion,
        state.palette,
    );
    for (slot, line) in (y..).zip(rows.iter()) {
        buf.put_line(0, slot, line, state.cols);
    }
}

/// Draws the screen into `buf` (resized to the terminal) and says which rows are the live region and where the cursor
/// goes. Nothing here depends on how much text the conversation holds: only the live region is drawn.
pub fn view(state: &State, buf: &mut Buffer) -> Frame {
    buf.resize(state.cols, state.rows);
    if let Some(cover) = cover(&state.mode) {
        match cover {
            Cover::Tree => state.tree.draw(buf, state.palette),
            Cover::Sessions(list) => list.draw(buf, state.palette),
            Cover::Inspect(view) => view.draw(&state.inspect, buf, state.palette),
            Cover::Whole { card, top } => draw_whole(card, top, buf, state.palette),
        }
        return Frame {
            rows: state.rows,
            cursor: None,
            overlay: true,
        };
    }
    let width = state.cols;
    let plan = plan(state);
    let palette = state.palette;
    let mut y = draw_top(state, buf, plan);
    let run = state.mode.run();
    if plan.reasoning > 0
        && let Some(reasoning) = run.and_then(|run| run.reasoning.as_ref())
    {
        match state.show.thinking() {
            // The head row, then the newest of the thought's rows: what does not fit has left the top.
            Thinking::Full => {
                buf.put_line(
                    0,
                    y,
                    &thinking_head(state.now, state.motion, width, palette),
                    width,
                );
                y += 1;
                let rows = thought_rows(reasoning.full(), width, palette);
                let shown = usize::from(plan.reasoning)
                    .saturating_sub(1)
                    .min(rows.len());
                let skip = rows.len() - shown;
                for row in rows.iter().skip(skip) {
                    buf.put_line(0, y, row, width);
                    y += 1;
                }
            }
            Thinking::Line | Thinking::Off => {
                let line = thinking_line(
                    reasoning.shown(),
                    state.now.since(reasoning.since),
                    state.now,
                    state.motion,
                    width,
                    palette,
                );
                buf.put_line(0, y, &line, width);
                y += 1;
            }
        }
    }
    draw_tools(state, buf, y, plan.tools);
    y += plan.tools;
    if let Some((card, _)) = run.and_then(Run::card) {
        for (slot, line) in approval_rows(card, plan.approval, width, palette)
            .iter()
            .enumerate()
        {
            buf.put_line(0, y + u16::try_from(slot).unwrap_or(0), line, width);
        }
        y += plan.approval;
    }
    if plan.menu.rows() > 0 {
        y += draw_menu(state, buf, y, plan.menu);
    }
    // The rows the region holds and the top stack does not use stay blank here, so the status rule, the composer and
    // the hint row are the region's last rows: the terminal's last rows. An inline popup docks right above the rule, and
    // the todo checklist right above that, a blank row over it on a tall terminal.
    let docked = plan.popup + plan.todo + plan.todo_blank;
    let status_y = (y + docked).max(state.held.min(state.rows).saturating_sub(bottom_rows(plan)));
    if plan.popup > 0 {
        let popup_y = status_y.saturating_sub(plan.popup);
        draw_popup(state, buf, popup_y, plan.popup);
    }
    if plan.todo > 0 {
        let todo_y = status_y.saturating_sub(plan.popup + plan.todo);
        draw_todo(state, buf, todo_y, plan.todo);
    }
    y = status_y;
    if plan.note > 0 {
        buf.put_line(0, y, &above_line(state.above, palette), width);
        y += 1;
    }
    if plan.status > 0 {
        draw_status(state, plan, buf, y);
        y += 1;
    }
    let cursor = draw_composer(state, buf, y, plan);
    y += plan.composer;
    if plan.queued > 0 {
        draw_queued(state, buf, y, plan.queued);
        y += plan.queued;
    }
    if plan.hint_shown() {
        draw_hint(state, buf, y, plan.popup > 0);
        y += 1;
    }
    Frame {
        rows: y,
        cursor,
        overlay: false,
    }
}

#[cfg(test)]
mod tests;
