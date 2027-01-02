use std::borrow::Cow;

use crate::approval::{Approval, CardView, approval_height, approval_rows, draw_whole};
use crate::buffer::Buffer;
use crate::cards::{called, thought_room, thought_rows};
use crate::command;
use crate::composer::{PROMPT_WIDTH, Position, SearchView, VisualRow};
use crate::event::{Cost, Mono, Tail};
use crate::gleed::{EYES_COLS, Eyes};
use crate::inspect::InspectView;
use crate::jobs::{self, JobsView};
use crate::layout::{
    HINT_MIN_ROWS, MenuShare, MenuWant, POPUP_MIN_ROWS, Wants, above_line, popup_max, share, window,
};
use crate::mcp_call::{shown_name, shown_target};
use crate::mention::forms as mention_forms;
use crate::menu::how_to;
use crate::meter::{at_most, estimate_words, format_tokens, percent_warm};
use crate::permission::{ModeShown, SEPARATOR, mode_beside, mode_fitting, mode_line, with_sandbox};
use crate::present::Frame;
use crate::sessions::{SessionsModel, hints};
use crate::show::{Part, Row, ShowKey, SpeedParts, Thinking};
use crate::slash::rows::{Form, command_popup_rows, completion_forms};
use crate::slash::{Offer, completed};
use crate::state::{
    Activity, After, Compose, Editing, Ember, Mode, Overlay, QueuedAt, Reasoning, Run, RunningTool,
    Stage, State, THEME_PULSE_TICKS, Work,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) tail: u16,
    pub(crate) reasoning: u16,
    pub(crate) tools: u16,
    pub(crate) approval: u16,
    pub(crate) status: u16,
    pub(crate) composer: u16,
    pub(crate) composer_first: usize,
    pub(crate) queued: u16,
    pub(crate) hint: u16,
    pub(crate) menu: MenuShare,
    pub(crate) note: u16,
    pub(crate) popup: u16,
    pub(crate) todo: u16,
    pub(crate) jobs: u16,
    pub(crate) todo_blank: u16,
}

impl Plan {
    pub(crate) const fn hint_shown(self) -> bool {
        self.hint > 0
    }
}

const MIN_KEYS: usize = 2;

// WHY: the binary's terminal tests wait for an idle chat by this text; a test in this crate holds it equal to the row's
// first keys.
pub const IDLE_HINT: &str = "/ commands  ? keys";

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
        jobs: count(state.live_jobs()),
        answer: u16::from(tail_len(state) > 0),
        answers: state.rows < HINT_MIN_ROWS && hint_answers(state),
    }
}

// PIN(2026-12-14): [d] issue #32 — short 1-2 row thoughts finishing in 0.3 s in recorded sessions [r: issue #32]
// flashed the live thinking section; delay opening below 500 ms unless the thought grows past 2 rows.
pub(crate) const LIVE_THOUGHT_MIN_ROWS: usize = 2;
pub(crate) const LIVE_THOUGHT_DELAY_MS: u64 = 500;

fn thought_want(state: &State) -> u16 {
    let Some(reasoning) = state.mode.run().and_then(|run| run.reasoning.as_ref()) else {
        return 0;
    };
    let text = match state.show.thinking() {
        Thinking::Off => return 0,
        Thinking::Line => 0,
        Thinking::Full => {
            let rows = thought_rows(reasoning.full(), state.cols, state.palette).len();
            if !state.thought_all
                && rows <= LIVE_THOUGHT_MIN_ROWS
                && state.now.since(reasoning.since) < LIVE_THOUGHT_DELAY_MS
            {
                return 0;
            }
            if state.thought_all || rows <= thought_room(state.rows) {
                rows
            } else {
                1
            }
        }
    };
    u16::try_from(1 + text).unwrap_or(1)
}

fn hint_answers(state: &State) -> bool {
    state.quit_armed()
        || state.composer.search_view().is_some()
        || state.mention_row().is_some()
        || state.offer().is_some()
        || state.earlier_awaited()
}

fn popup_want(state: &State) -> u16 {
    if state.rows < POPUP_MIN_ROWS
        || (state.menu.is_some() && state.menu_len() > 0)
        || state.mode.run().and_then(Run::card).is_some()
        || state.composer.is_searching()
    {
        return 0;
    }
    let count = |n: usize| {
        u16::try_from(n)
            .unwrap_or(u16::MAX)
            .min(popup_max(state.rows))
    };
    let mention = state.mention_popup_count();
    if mention > 0 {
        return count(mention);
    }
    if let Some(Offer::Names(names)) = state.offer() {
        return count(names.len());
    }
    0
}

pub(crate) fn plan(state: &State) -> Plan {
    let shares = share(&wants(state));
    let (_, caret_row) = state.composer.caret(state.cols);
    let composer_first = (caret_row + 1).saturating_sub(usize::from(shares.composer));
    Plan {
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
        jobs: shares.jobs,
        todo_blank: shares.todo_blank,
    }
}

fn live_thought_head(state: &State, reasoning: &Reasoning, width: u16) -> Line {
    let palette = state.palette;
    let dim = palette.style(Role::Dim);
    let ms = state.now.since(reasoning.since);
    let estimate = reasoning.estimated_tokens().map(estimate_words);
    let key = state.thought_hint();
    let form = |clock: bool, tokens: bool, with_key: bool| {
        let mut line = Line::styled("· ", palette.style(Role::Faint));
        line.append(&glowing_word(
            "thinking",
            state.now,
            state.motion,
            palette,
            Emphasis::Plain,
        ));
        if clock && ms >= 1_000 {
            line.push_text(&format!(" {}", elapsed(ms)), dim);
        }
        if let (true, Some(words)) = (tokens, &estimate) {
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(words, dim);
        }
        if let (true, Some(word)) = (with_key, key) {
            line.push_text("  ", Style::DEFAULT);
            line.push_text("ctrl+e", palette.style(Role::Text));
            line.push_text(" ", Style::DEFAULT);
            line.push_text(word, dim);
        }
        line
    };
    let keyed = key.is_some();
    [
        form(true, true, keyed),
        form(true, false, keyed),
        form(false, false, keyed),
        form(true, false, false),
        form(false, false, false),
    ]
    .into_iter()
    .find(|line| line.width() <= width)
    .unwrap_or_else(|| form(false, false, false).truncated(width))
}

fn work_row(state: &State) -> Option<(&'static str, &str)> {
    match state.mode.run().map(|run| &run.work) {
        Some(Work::Shell { command }) => Some(("!", command.as_str())),
        Some(Work::Switch { engine }) => Some(("connecting to", engine.as_str())),
        Some(Work::Model) | None => None,
    }
}

fn running_tools(state: &State) -> &[RunningTool] {
    state.mode.run().map_or(&[], |run| run.tools.as_slice())
}

fn queued(state: &State) -> &[QueuedAt] {
    state.mode.run().map_or(&[], |run| run.queued.as_slice())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Room {
    Whole,
    Words,
    State,
}

// PIN(2026-12-12): the width the breadcrumb has needed since it was drawn (design value, 2026-12-10); named here so
// the rule of a narrow row is one function.
pub(crate) const CRUMB_COLS: u16 = 30;

impl Room {
    pub(crate) const fn at(width: u16) -> Room {
        if width >= EYES_COLS {
            Room::Whole
        } else if width >= CRUMB_COLS {
            Room::Words
        } else {
            Room::State
        }
    }

    pub(crate) fn of(state: &State) -> Room {
        let room = Room::at(state.cols);
        if room == Room::Whole && state.show.row(ShowKey::Eyes) == Row::Hidden {
            Room::Words
        } else {
            room
        }
    }

    pub(crate) const fn crumb(self) -> bool {
        matches!(self, Room::Whole | Room::Words)
    }
}

fn eyes_line(state: &State, eyes: Eyes) -> Line {
    match Room::of(state) {
        Room::Whole => eyes.line(state.now, state.motion, state.palette),
        Room::Words | Room::State => Line::new(),
    }
}

fn lead_line(state: &State, eyes: Eyes) -> Line {
    match Room::of(state) {
        Room::Whole => eyes.lead(state.now, state.motion, state.palette),
        Room::Words | Room::State => Line::new(),
    }
}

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
            lead.push_text(
                &format!("stopping… ({})", elapsed(state.now.since(run.since))),
                palette.style(Role::Dim),
            );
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
        } => working_line(
            &lead,
            state.now.since(run.since),
            eyes == Eyes::Working,
            state.now,
            state.motion,
            palette,
        ),
    })
}

fn after_line(state: &State, after: After, width: u16) -> Option<Line> {
    let palette = state.palette;
    match after {
        After::Nothing => None,
        After::Done { took } => done_line(
            took.masked(said_at_the_end(state.show.speed)),
            width,
            palette,
        ),
        After::Cooling { said: _, since: _ } => {
            (Room::of(state) == Room::Whole).then(|| eyes_line(state, Eyes::Done))
        }
    }
}

// WHY: the wait for the first token is in /stats; a person who names it in `show.speed` has it on the rule too.
fn said_at_the_end(chosen: SpeedParts) -> SpeedParts {
    if chosen == SpeedParts::ALL {
        SpeedParts::of(&[Part::Decode, Part::Prompt])
    } else {
        chosen
    }
}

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
    // WHY: a price the engine did not state is not said (the session list and the tree do the same), so no price is a
    // rule that ends at its branch.
    let priced = match editing.price.cost() {
        Cost::Warm(Tail::Nothing) => Some(("cached".to_owned(), Role::Accent)),
        Cost::Warm(Tail::Reads(reread)) => Some((
            format!("cached, reloads {}", at_most(reread.tokens)),
            Role::Accent,
        )),
        Cost::Cold(reread) => Some((format!("reloads {}", at_most(reread.tokens)), Role::Cold)),
        Cost::Unknown => None,
    };
    let mut forms = Vec::with_capacity(3);
    if let Some((price, role)) = priced {
        line.push_text(" · ", palette.style(Role::Faint));
        line.push_text(&price, palette.style(role));
        forms.push(line);
    }
    forms.extend([branch, turn]);
    first_fitting(forms, width)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModeSaid {
    Below,
    Here,
}

fn draw_status(state: &State, plan: Plan, said: ModeSaid, buf: &mut Buffer, y: u16) {
    let width = buf.width();
    let mode = match (state.shown_mode, said) {
        (ModeShown::Is(mode), ModeSaid::Here) => Some(mode),
        (ModeShown::Is(_), ModeSaid::Below) | (ModeShown::Hidden, _) => None,
    };
    let label = mode.map(|mode| mode_line(mode, width, state.palette));
    let label_width = label.as_ref().map_or(0, Line::width);
    let sandbox = state.shown_sandbox.forms(state.palette);
    let floor = sandbox.last().map_or(0, |form| {
        form.width() + if label.is_some() { SEPARATOR } else { 0 }
    });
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
        let left = status_left(state, plan, width);
        let label = mode
            .and_then(|mode| mode_fitting(mode, right_room(left.as_ref(), width), state.palette));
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
    let crumb_room = if Room::at(width).crumb() && state.tree.branches() {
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
    let right = with_jobs(state, left.as_ref(), right, width);
    let right = attach_cockpit_badges(state, plan, left.as_ref(), right, width);
    let glow = status_rule_glow(state);
    let line = status_rule(left.as_ref(), right.as_ref(), glow, width, state.palette);
    buf.put_line(0, y, &line, width);
}

fn with_jobs(state: &State, left: Option<&Line>, right: Option<Line>, width: u16) -> Option<Line> {
    let Some(mut badge) = jobs::count_badge(state.jobs.running().count(), state.palette) else {
        return right;
    };
    let room = right_room(left, width);
    if badge.width() > room {
        return right;
    }
    if let Some(right) = right {
        // WHY: the jobs count outranks the path and mode, so they are cut first and dropped only with no cell left.
        let rest = room.saturating_sub(badge.width() + SEPARATOR);
        if rest > 0 {
            badge.push_text(" · ", state.palette.style(Role::Faint));
            badge.append(&right.truncated(rest));
        }
    }
    Some(badge)
}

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

const COCKPIT_MIN_COLS: u16 = 60;
const MICRO_BAR_CELLS: usize = 5;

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

const fn context_fill_role(pct: u64) -> Role {
    if pct >= 85 {
        Role::Error
    } else if pct >= 60 {
        Role::Warn
    } else {
        Role::Accent
    }
}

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

fn hint_pairs(state: &State) -> Cow<'static, [(&'static str, &'static str)]> {
    match &state.mode {
        Mode::Running(run) => match &run.activity {
            Activity::Deciding { .. } => {
                Cow::Borrowed(&[("←→", "choose"), ("enter", "confirm"), ("esc", "reject")])
            }
            Activity::Free {
                stage: Stage::Stopping,
                ..
            } => Cow::Borrowed(&[]),
            Activity::Free {
                stage: Stage::Working | Stage::Waiting { .. },
                ..
            } => {
                if !state.composer.is_empty() {
                    Cow::Borrowed(&[("enter", "queue"), ("esc", "stop")])
                } else if !run.queued.is_empty() {
                    Cow::Borrowed(&[("↑", "edit queued"), ("esc", "stop")])
                } else if state.shell_running() {
                    Cow::Borrowed(&[("esc", "stop"), ("ctrl+b", "background")])
                } else if let Some(offer) = state.thought_hint() {
                    Cow::Owned(vec![("esc", "stop"), ("ctrl+t", "tree"), ("ctrl+e", offer)])
                } else {
                    Cow::Borrowed(&[("esc", "stop"), ("ctrl+t", "tree")])
                }
            }
        },
        Mode::Idle {
            compose: Compose::Branch(_),
            ..
        } => Cow::Borrowed(&[("enter", "send as a branch"), ("esc", "cancel")]),
        Mode::Idle {
            compose: Compose::Message { .. },
            ..
        } => match state.menu.filter(|_| state.menu_has_keys()) {
            Some(open) => Cow::Borrowed(how_to(open.kind)),
            None if state.quit_armed() => Cow::Borrowed(&[("ctrl+c", "again to quit")]),
            None if state.composer.is_empty() => Cow::Owned(vec![("/", "commands"), ("?", "keys")]),
            None => Cow::Owned(vec![
                ("enter", "send"),
                (state.keys.newline().hint, "newline"),
            ]),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meter {
    Whole,
    Share,
    Count,
}

// WHY: the session's title is the tab's and `/sessions`'s; the gauge does not say it again beside the keys.
fn gauge_forms(state: &State) -> Vec<Line> {
    let palette = state.palette;
    let warm = state.last_usage.as_ref().map(|reuse| {
        let pct = percent_warm(reuse.reused.0, reuse.reread.0);
        let role = match &reuse.verdict {
            Some(crate::event::UiVerdict::Met) => Role::Accent,
            Some(_) => Role::Cold,
            None => Role::Text,
        };
        let mut line = Line::styled(&format!("{pct}%"), palette.style(role));
        line.push_text(" cached", palette.style(Role::Dim));
        line
    });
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
                let pct_style = if pct >= 60 {
                    palette.style(Role::Warn)
                } else {
                    palette.style(Role::Dim)
                };
                line.push_text(&format!(" ({pct}%)"), pct_style);
            }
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
    let mode = match state.shown_mode {
        ModeShown::Is(mode) => Some(mode_beside(mode, palette)),
        ModeShown::Hidden => None,
    };
    let mut forms = vec![
        join(vec![
            mode.clone(),
            model.clone(),
            ctx(Meter::Whole),
            warm.clone(),
        ]),
        join(vec![
            mode.clone(),
            model.clone(),
            ctx(Meter::Share),
            warm.clone(),
        ]),
        join(vec![
            mode.clone(),
            model.clone(),
            ctx(Meter::Count),
            warm.clone(),
        ]),
        join(vec![mode.clone(), model, warm.clone()]),
        join(vec![mode.clone(), ctx(Meter::Count), warm.clone()]),
        join(vec![mode.clone(), warm]),
        join(vec![mode]),
    ];
    forms.retain(|form| !form.is_empty());
    forms.dedup();
    forms
}

fn images_words(images: u32, meter: Meter) -> String {
    let noun = if images == 1 { "image" } else { "images" };
    match meter {
        Meter::Whole => format!(" +{images} {noun} (counted by the engine)"),
        Meter::Share | Meter::Count => format!(" +{images} {noun}"),
    }
}

fn share_of(used: u64, window: u64) -> u64 {
    used.saturating_mul(100).checked_div(window).unwrap_or(0)
}

struct HintRow {
    keys: Line,
    gauge: Option<Line>,
}

impl HintRow {
    fn mode_said(&self) -> ModeSaid {
        if self.gauge.is_some() {
            ModeSaid::Below
        } else {
            ModeSaid::Here
        }
    }

    fn draw(&self, buf: &mut Buffer, y: u16) {
        let width = buf.width();
        buf.put_line(0, y, &self.keys, width);
        if let Some(gauge) = &self.gauge {
            buf.put_line(width.saturating_sub(gauge.width()), y, gauge, width);
        }
    }
}

fn row_of_forms(state: &State, width: u16, forms: Vec<Form>) -> HintRow {
    for gauge in gauge_forms(state) {
        let beside = forms
            .iter()
            .filter(|form| form.beside_status)
            .find(|form| form.line.width() + gauge.width() + 2 <= width);
        if let Some(form) = beside {
            return HintRow {
                keys: form.line.clone(),
                gauge: Some(gauge),
            };
        }
    }
    HintRow {
        keys: first_fitting(forms.into_iter().map(|form| form.line), width),
        gauge: None,
    }
}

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
    let older = ("ctrl+r", "older");
    let take = ("enter", "take");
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

#[derive(Clone, Copy)]
struct PopupKeys {
    pick: bool,
    complete: bool,
    run: bool,
    esc: Option<&'static str>,
}

fn popup_keys(names: usize, picked: bool, text: &str, esc: Option<&'static str>) -> PopupKeys {
    PopupKeys {
        pick: names > 1,
        complete: if names > 1 {
            picked
        } else {
            completed(text).is_some()
        },
        run: names == 1 || picked,
        esc,
    }
}

// WHY: Esc closes the list only while the chat is idle; beside a running turn it is still the stop key, so the row says so.
fn popup_esc(state: &State) -> Option<&'static str> {
    match &state.mode {
        Mode::Idle { .. } => Some("close"),
        Mode::Running(run) => match &run.activity {
            Activity::Free {
                stage: Stage::Working | Stage::Waiting { .. },
                ..
            } => Some("stop"),
            Activity::Free {
                stage: Stage::Stopping,
                ..
            }
            | Activity::Deciding { .. } => None,
        },
    }
}

fn slash_popup_hint_forms(keys: PopupKeys, palette: Palette) -> Vec<Form> {
    let pairs = |pick: bool, complete: bool, run: bool, esc: Option<&'static str>| {
        let mut pairs: Vec<(&str, &str)> = Vec::new();
        if pick {
            pairs.push(("ctrl+n/p", "pick"));
        }
        if complete {
            pairs.push(("tab", "complete"));
        }
        if run {
            pairs.push(("enter", "run"));
        }
        if let Some(word) = esc {
            pairs.push(("esc", word));
        }
        pairs
    };
    let sets = [
        pairs(keys.pick, keys.complete, keys.run, keys.esc),
        pairs(false, keys.complete, keys.run, keys.esc),
        pairs(false, keys.complete, keys.run, None),
    ];
    sets.into_iter()
        .map(|pairs| {
            let mut line = Line::styled("  ", Style::DEFAULT);
            line.append(&hints(&pairs, palette));
            Form {
                line,
                beside_status: true,
            }
        })
        .collect()
}

fn hint_of(state: &State, width: u16, popup_open: bool) -> HintRow {
    if let Some(search) = state.composer.search_view() {
        return row_of_forms(state, width, search_forms(&search, state.palette));
    }
    if let Some(row) = state.mention_row() {
        return row_of_forms(state, width, mention_forms(&row, width, state.palette));
    }
    if let Some(offer) = state.offer() {
        let text = state.composer.text();
        let forms = if popup_open && let Offer::Names(names) = &offer {
            let picked = state.slash_pick.index_for(text, names.len()).is_some();
            let keys = popup_keys(names.len(), picked, text, popup_esc(state));
            slash_popup_hint_forms(keys, state.palette)
        } else {
            completion_forms(&offer, text, state.palette)
        };
        return row_of_forms(state, width, forms);
    }
    if state.earlier_awaited() {
        return row_of_forms(state, width, earlier_forms(state.palette));
    }
    let pairs = hint_pairs(state);
    let keys = |n: usize| {
        let mut left = Line::styled("  ", Style::DEFAULT);
        left.append(&hints(pairs.get(..n).unwrap_or(&[]), state.palette));
        left
    };
    let fits = |left: &Line, gauge: &Line| left.width() + gauge.width() + 2 <= width;
    let floor = MIN_KEYS.min(pairs.len());
    for gauge in gauge_forms(state) {
        if let Some(left) = (floor..=pairs.len())
            .rev()
            .map(keys)
            .find(|left| fits(left, &gauge))
        {
            return HintRow {
                keys: left,
                gauge: Some(gauge),
            };
        }
    }
    HintRow {
        keys: first_fitting((0..=pairs.len()).rev().map(keys), width),
        gauge: None,
    }
}

fn draw_queued(state: &State, buf: &mut Buffer, y: u16, rows: u16) {
    let width = buf.width();
    let palette = state.palette;
    let shown = usize::from(rows);
    let queued = queued(state);
    for (slot, waiting) in queued.iter().take(shown).enumerate() {
        let more = if slot + 1 == shown {
            queued.len() - shown
        } else {
            0
        };
        let typed = waiting.line.typed();
        let first_line = typed.lines().next().unwrap_or("");
        let waited = state.now.since(waiting.since);
        let word = if waited >= LIVE_COUNTER_FROM_MS {
            format!("queued {}", elapsed(waited))
        } else {
            "queued".to_owned()
        };
        let note = if more > 0 {
            format!("{word}, +{more} more")
        } else {
            format!("{word}, sends when this turn ends")
        };
        let form = |note: &str| {
            let mut line = Line::styled("  ↳ ", palette.style(Role::Faint));
            line.push_text(first_line, palette.style(Role::Text));
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(note, palette.style(Role::Dim));
            line
        };
        let line = [form(&note), form(&word)]
            .into_iter()
            .find(|line| line.width() <= width)
            .unwrap_or_else(|| {
                let mut line = Line::styled("  ↳ ", palette.style(Role::Faint));
                let room = width.saturating_sub(line.width() + 3 + display_width(&word));
                line.append(&Line::styled(first_line, palette.style(Role::Text)).truncated(room));
                line.push_text(" · ", palette.style(Role::Faint));
                line.push_text(&word, palette.style(Role::Dim));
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

// PIN(2026-12-14): design value (owner): a running row counts from one second, so a call that ends sooner flashes no
// number.
const LIVE_COUNTER_FROM_MS: u64 = 1_000;

fn live_row(state: &State, name: &str, command: Option<&str>, since: Option<Mono>) -> Line {
    let width = state.cols;
    let palette = state.palette;
    let (glyph, style) = ember(state.now, state.motion, palette);
    let mut line = Line::styled(glyph, style);
    line.push_text(" ", Style::DEFAULT);
    let called_as = glowing_word(
        &shown_name(name),
        state.now,
        state.motion,
        palette,
        Emphasis::Bold,
    );
    let tail = since
        .map(|since| state.now.since(since))
        .filter(|ms| *ms >= LIVE_COUNTER_FROM_MS)
        .map(|ms| format!("  {}", elapsed(ms)));
    let tail_w = tail.as_deref().map_or(0, display_width);
    let room = width.saturating_sub(line.width() + tail_w);
    let target = command.map(|command| {
        Line::styled(
            &command::headline(&shown_target(name, command)),
            palette.style(Role::Code),
        )
    });
    line.append(&called(&called_as, target.as_ref(), room, palette));
    if let Some(tail) = tail {
        line.push_text(&tail, palette.style(Role::Dim));
    }
    line.truncated(width)
}

fn streaming(state: &State) -> bool {
    match &state.mode {
        Mode::Running(run) => match &run.activity {
            Activity::Free {
                stage: Stage::Working,
                ..
            } => match run.ember(&state.stream, state.doing_row()) {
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

fn tail_len(state: &State) -> usize {
    usize::from(state.stream.lead_blank()) + state.stream.shown().len()
}

fn bottom_rows(plan: Plan) -> u16 {
    plan.note + plan.status + plan.composer + plan.queued + plan.hint
}

pub(crate) fn needed(state: &State) -> u16 {
    let plan = plan(state);
    let tail = tail_len(state).min(usize::from(plan.tail));
    u16::try_from(tail)
        .unwrap_or(u16::MAX)
        .saturating_add(
            plan.reasoning
                + plan.tools
                + plan.approval
                + plan.menu.rows()
                + plan.popup
                + plan.todo
                + plan.jobs
                + plan.todo_blank
                + bottom_rows(plan),
        )
        .min(state.rows)
}

fn draw_top(state: &State, buf: &mut Buffer, plan: Plan) -> u16 {
    let width = state.cols;
    let mut y = 0u16;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerTone {
    Busy,
    Branch,
    Shell,
    Command,
    Mention,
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
        if highlight {
            let styled = composer_row_line(full_text, *row, palette);
            // WHY: a write's limit is the column it stops before, not the room after its start; a row of the composer
            // ends one column short of the edge, where the caret may stand.
            buf.put_line(PROMPT_WIDTH, at, &styled, width);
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
                buf.put_line(width - badge.width(), at, &badge, width);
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

enum Cover<'a> {
    Tree,
    Sessions(&'a SessionsModel),
    Inspect(InspectView),
    Jobs(&'a JobsView),
    Whole { card: &'a Approval, top: usize },
}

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
        Overlay::Jobs(view) => Some(Cover::Jobs(view)),
    }
}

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

// WHY: a job runs for minutes to hours: its mark moves only while a turn's ember already does, so an idle chat with a
// server running wakes once a second for the clocks and not at the ember's pace.
fn draw_jobs(state: &State, buf: &mut Buffer, y: u16, budget: u16) {
    let mark = match state.mode.run() {
        Some(_) => ember(state.now, state.motion, state.palette),
        None => ("●", state.palette.style(Role::Accent)),
    };
    let rows = jobs::live_rows(
        &state.jobs,
        usize::from(budget),
        state.now,
        mark,
        state.cols,
        state.palette,
    );
    for (slot, line) in (y..).zip(rows.iter()) {
        buf.put_line(0, slot, line, state.cols);
    }
}

pub fn view(state: &State, buf: &mut Buffer) -> Frame {
    buf.resize(state.cols, state.rows);
    if let Some(cover) = cover(&state.mode) {
        match cover {
            Cover::Tree => state.tree.draw(buf, state.palette),
            Cover::Sessions(list) => list.draw(buf, state.palette),
            Cover::Inspect(view) => view.draw(&state.inspect, buf, state.palette),
            Cover::Jobs(view) => view.draw(&state.jobs, state.now, buf, state.palette),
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
            Thinking::Full => {
                let head = live_thought_head(state, reasoning, width);
                buf.put_line(0, y, &head, width);
                y += 1;
                let rows = thought_rows(reasoning.full(), width, palette);
                let wanted = if state.thought_all || rows.len() <= thought_room(state.rows) {
                    rows.len()
                } else {
                    1
                };
                let shown = usize::from(plan.reasoning).saturating_sub(1).min(wanted);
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
                    reasoning.estimated_tokens(),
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
    let docked = plan.popup + plan.todo + plan.jobs + plan.todo_blank;
    let status_y = (y + docked).max(state.held.min(state.rows).saturating_sub(bottom_rows(plan)));
    if plan.popup > 0 {
        let popup_y = status_y.saturating_sub(plan.popup);
        draw_popup(state, buf, popup_y, plan.popup);
    }
    if plan.todo > 0 {
        let todo_y = status_y.saturating_sub(plan.popup + plan.todo);
        draw_todo(state, buf, todo_y, plan.todo);
    }
    if plan.jobs > 0 {
        let jobs_y = status_y.saturating_sub(plan.popup + plan.todo + plan.jobs);
        draw_jobs(state, buf, jobs_y, plan.jobs);
    }
    y = status_y;
    if plan.note > 0 {
        buf.put_line(0, y, &above_line(state.above, palette), width);
        y += 1;
    }
    let hint = plan
        .hint_shown()
        .then(|| hint_of(state, width, plan.popup > 0));
    if plan.status > 0 {
        let said = hint.as_ref().map_or(ModeSaid::Here, HintRow::mode_said);
        draw_status(state, plan, said, buf, y);
        y += 1;
    }
    let cursor = draw_composer(state, buf, y, plan);
    y += plan.composer;
    if plan.queued > 0 {
        draw_queued(state, buf, y, plan.queued);
        y += plan.queued;
    }
    if let Some(hint) = hint {
        hint.draw(buf, y);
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
