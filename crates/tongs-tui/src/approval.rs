use std::borrow::Cow;
use std::ops::Range;

use unicode_segmentation::GraphemeCursor;

use crate::buffer::Buffer;
use crate::command;
use crate::diff_blanks::{Row, blanks_at_end, drawn_in, drawn_line};
use crate::event::{Ask, Mono};
use crate::highlight::{HlState, Lang, highlight_line};
use crate::mcp_call::shown_name;
use crate::msg::{Decision, Key, KeyCode};
use crate::sessions::{hints, put_pair};
use crate::style::{Color, Palette, Role, Style, Tint};
use crate::text::{Line, first_fitting};
use crate::width::{
    HANG_MIN_ROOM, Long, clean, clean_cow, command_lines, display_width, exact, exact_lines,
    prefix_and_width, prefix_within, suffix_within, wrap_exact, wrap_words,
};

pub(crate) const ARM_MS: u64 = 400;

pub const ANY_CALL: &str = "any call of this tool";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arm {
    Arming,
    Armed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardView {
    Inline,
    Whole { top: usize },
}

// WHY: an always stands for calls that were not seen, so it is offered only where all it rests on is on screen uncut:
// the subject, each warning and what it covers. A part of any of them is not enough.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sight {
    Whole,
    Partial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Response {
    Kept,
    Decided(Decision),
    Stop,
}

#[derive(Debug)]
pub(crate) struct Approval {
    pub(crate) id: u64,
    pub(crate) tool: String,
    pub(crate) ask: Ask,
    pub(crate) always: Option<String>,
    pub(crate) guard: Option<String>,
    pub(crate) since: Mono,
    pub(crate) selected: Decision,
    pub(crate) arm: Arm,
}

impl Approval {
    pub(crate) fn new(
        id: u64,
        tool: String,
        ask: Ask,
        always: Option<String>,
        now: Mono,
    ) -> Approval {
        Approval {
            id,
            tool,
            ask,
            always,
            guard: None,
            since: now,
            selected: Decision::AllowOnce,
            arm: Arm::Arming,
        }
    }

    pub(crate) fn guarded(mut self, guard: Option<String>) -> Approval {
        self.guard = guard;
        self
    }

    pub(crate) fn rearm(&mut self, now: Mono) {
        self.since = now;
        self.arm = Arm::Arming;
    }

    pub(crate) fn tick(&mut self, now: Mono) {
        self.arm = match self.arm {
            Arm::Arming if now.since(self.since) >= ARM_MS => Arm::Armed,
            Arm::Arming => Arm::Arming,
            Arm::Armed => Arm::Armed,
        };
    }

    pub(crate) fn respond(
        &mut self,
        view: &mut CardView,
        (key, at): (Key, Mono),
        (cols, rows): (u16, u16),
        card_rows: u16,
        palette: Palette,
    ) -> Response {
        let top = match view {
            CardView::Inline => {
                let sight = sight_of(self, card_rows, cols, palette);
                return self.card_key(view, key, at, sight);
            }
            CardView::Whole { top } => top,
        };
        let close = matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
            || (key.mods.ctrl && matches!(key.code, KeyCode::Char('c' | 't' | 'o')));
        if close {
            *view = CardView::Inline;
            return Response::Kept;
        }
        let max = whole_max_top(self, cols, rows, palette);
        let page = whole_page(rows);
        let scrolled = match key.code {
            KeyCode::PageUp => top.saturating_sub(page),
            KeyCode::PageDown => *top + page,
            KeyCode::Home => 0,
            KeyCode::End => max,
            KeyCode::Up | KeyCode::Char('k') => top.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => *top + 1,
            KeyCode::Char('v' | 'V') => {
                *view = CardView::Inline;
                return Response::Kept;
            }
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Esc => {
                let sight = whole_sight(self, (*top).min(max), (cols, rows), palette);
                return self.card_key(view, key, at, sight);
            }
        };
        *top = scrolled.min(max);
        Response::Kept
    }

    fn card_key(&mut self, view: &mut CardView, key: Key, at: Mono, sight: Sight) -> Response {
        let offered = self.choices(sight);
        match key.code {
            KeyCode::Char('c') if key.mods.ctrl => Response::Stop,
            KeyCode::Char(_) if key.mods.ctrl || key.mods.alt => Response::Kept,
            KeyCode::Char('y' | 'Y') => self.once_armed(Decision::AllowOnce, at),
            KeyCode::Char('a' | 'A') if offered.contains(&Decision::AllowAlways) => {
                self.once_armed(Decision::AllowAlways, at)
            }
            KeyCode::Char('n' | 'N') => self.once_armed(Decision::Reject, at),
            KeyCode::Enter if offered.contains(&self.selected) => {
                self.once_armed(self.selected, at)
            }
            KeyCode::Esc => Response::Decided(Decision::Reject),
            KeyCode::Char('v' | 'V') => {
                *view = CardView::Whole { top: 0 };
                Response::Kept
            }
            KeyCode::Left => {
                self.step(&offered, false);
                Response::Kept
            }
            KeyCode::Right | KeyCode::Tab => {
                self.step(&offered, true);
                Response::Kept
            }
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => Response::Kept,
        }
    }

    fn once_armed(&self, decision: Decision, at: Mono) -> Response {
        match self.arm {
            Arm::Arming => Response::Kept,
            Arm::Armed if at.since(self.since) < ARM_MS => Response::Kept,
            Arm::Armed => Response::Decided(decision),
        }
    }

    fn choices(&self, sight: Sight) -> Vec<Decision> {
        let mut out = vec![Decision::AllowOnce];
        if self.always.is_some() && sight == Sight::Whole {
            out.push(Decision::AllowAlways);
        }
        out.push(Decision::Reject);
        out
    }

    fn step(&mut self, choices: &[Decision], right: bool) {
        let at = choices
            .iter()
            .position(|choice| *choice == self.selected)
            .unwrap_or(0);
        let next = if right {
            (at + 1).min(choices.len().saturating_sub(1))
        } else {
            at.saturating_sub(1)
        };
        if let Some(choice) = choices.get(next) {
            self.selected = *choice;
        }
    }

    pub(crate) fn what(&self) -> String {
        format!("{} {}", self.tool, clean(&exact(self.ask.summary())))
    }
}

fn key_and_word(decision: Decision) -> (&'static str, &'static str) {
    match decision {
        Decision::AllowOnce => ("y", "allow once"),
        Decision::AllowAlways => ("a", "always"),
        Decision::Reject => ("n", "reject"),
    }
}

fn short_word(decision: Decision) -> &'static str {
    match decision {
        Decision::AllowOnce => "once",
        Decision::AllowAlways => "always",
        Decision::Reject => "no",
    }
}

fn diff_size(diff: &str) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in diff_lines(diff) {
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

fn diff_lines(diff: &str) -> impl Iterator<Item = &str> + Clone {
    let mut in_hunk = false;
    diff.split_terminator('\n').filter(move |line| {
        in_hunk |= line.starts_with("@@");
        in_hunk || !(line.starts_with("---") || line.starts_with("+++"))
    })
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@")?.trim_start();
    let minus = rest.strip_prefix('-')?;
    let old_end = minus.find([',', ' ']).unwrap_or(minus.len());
    let old_start: u32 = minus.get(..old_end)?.parse().ok()?;
    let plus_pos = minus.find('+')?;
    let plus = minus.get(plus_pos + 1..)?;
    let new_end = plus.find([',', ' ']).unwrap_or(plus.len());
    let new_start: u32 = plus.get(..new_end)?.parse().ok()?;
    Some((old_start, new_start))
}

fn digit_count(mut n: u32) -> usize {
    let mut count = 1usize;
    while n >= 10 {
        n /= 10;
        count += 1;
    }
    count
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

// WHY: a span that ends inside a letter of several characters has its width counted in two parts, which is not its width.
fn splits_no_letter(text: &str, at: usize) -> bool {
    let is_plain = |at: usize| {
        text.as_bytes()
            .get(at)
            .is_none_or(|byte| (0x20..=0x7e).contains(byte))
    };
    at == 0
        || is_plain(at - 1) && is_plain(at)
        || GraphemeCursor::new(at, text.len(), true)
            .is_boundary(text, 0)
            .unwrap_or(true)
}

fn inline_changed_spans(a: &str, b: &str) -> Option<((usize, usize), (usize, usize))> {
    let min_len = a.len().min(b.len());
    let max_len = a.len().max(b.len());
    if max_len == 0 {
        return None;
    }
    let same = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    let mut pre = a.floor_char_boundary(same);
    if pre > 0
        && pre < min_len
        && a.get(..pre)
            .and_then(|s| s.chars().next_back())
            .is_some_and(is_word_char)
        && (a
            .get(pre..)
            .and_then(|s| s.chars().next())
            .is_some_and(is_word_char)
            || b.get(pre..)
                .and_then(|s| s.chars().next())
                .is_some_and(is_word_char))
    {
        pre = a
            .get(..pre)
            .and_then(|s| s.char_indices().rev().find(|&(_, c)| !is_word_char(c)))
            .map_or(0, |(idx, c)| idx + c.len_utf8());
    }
    while !splits_no_letter(a, pre) || !splits_no_letter(b, pre) {
        pre = a.floor_char_boundary(pre - 1);
    }
    let a_tail = a.get(pre..).unwrap_or("");
    let b_tail = b.get(pre..).unwrap_or("");
    let back = a_tail.bytes().rev().zip(b_tail.bytes().rev());
    let same = back.take_while(|(a, b)| a == b).count();
    let mut suf = a_tail.len() - a_tail.ceil_char_boundary(a_tail.len() - same);
    if suf > 0 && suf < a_tail.len().min(b_tail.len()) {
        let a_suf_start = a.len().saturating_sub(suf);
        let b_suf_start = b.len().saturating_sub(suf);
        let inside_word = a
            .get(a_suf_start..)
            .and_then(|s| s.chars().next())
            .is_some_and(is_word_char)
            && (a
                .get(..a_suf_start)
                .and_then(|s| s.chars().next_back())
                .is_some_and(is_word_char)
                || b.get(..b_suf_start)
                    .and_then(|s| s.chars().next_back())
                    .is_some_and(is_word_char));
        if inside_word {
            let trim = a
                .get(a_suf_start..)
                .and_then(|s| s.char_indices().find(|&(_, c)| !is_word_char(c)))
                .map_or(suf, |(idx, _)| idx);
            suf = suf.saturating_sub(trim);
        }
    }
    while !splits_no_letter(a, a.len() - suf) || !splits_no_letter(b, b.len() - suf) {
        suf = a.len() - a.ceil_char_boundary(a.len() - suf + 1);
    }
    if pre + suf == 0 || (pre + suf) * 4 < max_len {
        return None;
    }
    let a_end = a.len().saturating_sub(suf).max(pre);
    let b_end = b.len().saturating_sub(suf).max(pre);
    if pre == a_end && pre == b_end {
        return None;
    }
    Some(((pre, a_end), (pre, b_end)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Both,
    Removed,
    Added,
}

enum DiffItem<'d> {
    Hunk {
        at: Option<u32>,
    },
    Row {
        side: Side,
        number: Option<u32>,
        body: Cow<'d, str>,
    },
    Mark {
        text: Cow<'d, str>,
    },
}

fn block_in(lines: &[&str], at: usize) -> Block {
    let run_from = |at: usize, sign: char| {
        let run = lines.iter().skip(at);
        at + run.take_while(|line| line.starts_with(sign)).count()
    };
    let removed = run_from(at, '-');
    let is_marked = lines
        .get(removed)
        .is_some_and(|line| line.starts_with('\\'));
    let added = removed + usize::from(is_marked);
    Block {
        removed: at..removed,
        added: added..run_from(added, '+'),
    }
}

fn parse_diff_items(diff: &str) -> (Vec<DiffItem<'_>>, u32) {
    let all: Vec<&str> = diff_lines(diff).collect();
    let drawn = drawn_in(&all);
    let mut block = Block::default();
    let mut items = Vec::new();
    let mut lines: Option<(u32, u32)> = None;
    let mut max_num = 0u32;
    for (at, raw) in all.iter().copied().enumerate() {
        if raw.starts_with("@@") {
            lines = parse_hunk_header(raw);
            items.push(DiffItem::Hunk {
                at: lines.map(|(_, new)| new),
            });
            continue;
        }
        // WHY: `\ No newline at end of file` speaks of the row above it and is no line of either file.
        if raw.starts_with('\\') {
            items.push(DiffItem::Mark {
                text: clean_cow(raw),
            });
            continue;
        }
        let (side, body) = if let Some(rest) = raw.strip_prefix('-') {
            (Side::Removed, rest)
        } else if let Some(rest) = raw.strip_prefix('+') {
            (Side::Added, rest)
        } else {
            (Side::Both, raw.strip_prefix(' ').unwrap_or(raw))
        };
        if side == Side::Removed && at >= block.removed.end {
            block = block_in(&all, at);
        }
        let row = match side {
            Side::Both => Row::Kept,
            Side::Added => Row::ChangedAtItsEnd,
            Side::Removed => {
                let added = block.other(at).and_then(|at| all.get(at));
                if added.is_some_and(|added| blanks_at_end(added) != blanks_at_end(body)) {
                    Row::ChangedAtItsEnd
                } else {
                    Row::Changed
                }
            }
        };
        let number = lines.as_mut().map(|(old, new)| {
            let number = if side == Side::Removed { *old } else { *new };
            if side != Side::Added {
                *old = old.saturating_add(1);
            }
            if side != Side::Removed {
                *new = new.saturating_add(1);
            }
            number
        });
        max_num = max_num.max(number.unwrap_or(0));
        items.push(DiffItem::Row {
            side,
            number,
            body: drawn_line(body, row, drawn),
        });
    }
    (items, max_num)
}

// PIN(2027-01-02): design value read off the snapshots. The number column takes 3 cells (two digits and a space), so a
// 20-column card keeps 12 of code beside it. Where it does not fit, the row between two parts says the line instead.
const DIFF_CODE_MIN_COLS: u16 = 14;

// PIN(2027-01-02): design value. A line past this is written by a program (a minified file), and to colour one of a
// megabyte took 40 ms a frame.
const COLOURED_LINE_MAX: usize = 4096;

pub(crate) const TRANSCRIPT_DIFF_MAX_ROWS: usize = 8;

fn format_diff_size(added: usize, removed: usize) -> Option<String> {
    match (added, removed) {
        (0, 0) => None,
        (a, 0) => Some(format!("+{a}")),
        (0, r) => Some(format!("−{r}")),
        (a, r) => Some(format!("+{a} −{r}")),
    }
}

fn parse_change_payload(change: &str) -> (Option<String>, &str, usize) {
    if let Some((head, body)) = change.split_once('\n')
        && let Some(rest) = head.strip_prefix("~ ")
    {
        let mut parts = rest.split_whitespace();
        let added = parts
            .next()
            .and_then(|s| s.strip_prefix('+'))
            .and_then(|s| s.parse::<usize>().ok());
        let removed = parts
            .next()
            .and_then(|s| s.strip_prefix('-'))
            .and_then(|s| s.parse::<usize>().ok());
        let more = parts
            .next()
            .and_then(|s| s.strip_prefix('+'))
            .and_then(|s| s.parse::<usize>().ok());
        if let (Some(a), Some(r), Some(m)) = (added, removed, more) {
            return (format_diff_size(a, r), body, m);
        }
    }
    let (added, removed) = diff_size(change);
    (format_diff_size(added, removed), change, 0)
}

pub(crate) fn transcript_diff_rows(
    change: &str,
    lang: Lang,
    indent: u16,
    width: u16,
    palette: Palette,
) -> (Option<String>, Vec<Line>) {
    let (size, diff, extra_more) = parse_change_payload(change);
    let pad = indent.saturating_add(2);
    let inner = width.saturating_sub(pad).max(1);
    let all = DiffRows::new(diff, lang, inner, palette);
    let total = all.len();
    // WHY: a row that says one line is left out takes the room of that line.
    let shown = if total == TRANSCRIPT_DIFF_MAX_ROWS + 1 && extra_more == 0 {
        total
    } else {
        total.min(TRANSCRIPT_DIFF_MAX_ROWS)
    };
    let omitted = (total - shown).saturating_add(extra_more);
    let prefix = " ".repeat(usize::from(pad));
    let mut out = Vec::with_capacity(shown + usize::from(omitted > 0));
    for hung in all.rows(0, shown, Some(inner)) {
        let mut line = Line::styled(&prefix, Style::DEFAULT);
        line.append(&hung.line);
        out.push(line.truncated(width).with_fill_color(hung.line.fill()));
    }
    if omitted > 0 {
        let noun = if omitted == 1 { "line" } else { "lines" };
        let mut cut = Line::styled(&prefix, Style::DEFAULT);
        cut.push_text(
            &format!("… {omitted} more {noun} not shown"),
            palette.style(Role::Dim),
        );
        out.push(cut.truncated(width));
    }
    (size, out)
}

#[derive(Clone)]
pub(crate) struct Hung {
    pub(crate) line: Line,
    hang: Line,
}

impl Hung {
    fn flush(line: Line) -> Self {
        Self {
            line,
            hang: Line::new(),
        }
    }
}

#[derive(Clone, Copy)]
struct DiffLook {
    digits: Option<usize>,
    lang: Lang,
    palette: Palette,
}

#[derive(Clone, Copy, Default)]
struct Sides {
    old: HlState,
    new: HlState,
}

impl DiffLook {
    fn code_from(&self) -> u16 {
        let signs = if self.digits.is_some() { 2 } else { 1 };
        u16::try_from(self.gutter() + signs).unwrap_or(u16::MAX)
    }

    fn gutter(&self) -> usize {
        self.digits.map_or(0, |digits| digits + 1)
    }

    fn gap(&self, at: Option<u32>) -> Hung {
        let dim = self.palette.style(Role::Dim);
        let line = match (self.digits, at) {
            (Some(digits), _) => Line::styled(&format!("{:>digits$}", "⋮"), dim),
            (None, Some(at)) => Line::styled(&format!("⋮ line {at}"), dim),
            (None, None) => Line::styled("⋮", dim),
        };
        Hung::flush(line)
    }

    fn mark(&self, text: &str) -> Hung {
        let hang = Line::styled(&" ".repeat(usize::from(self.code_from())), Style::DEFAULT);
        let mut line = hang.clone();
        line.push_text(text, self.palette.style(Role::Dim));
        Hung { line, hang }
    }

    fn runs<'b>(&self, side: Side, body: &'b str, state: &mut Sides) -> Vec<(&'b str, Role)> {
        if self.lang == Lang::Plain || body.len() > COLOURED_LINE_MAX {
            let role = match side {
                Side::Both => Role::Dim,
                Side::Removed => Role::Error,
                Side::Added => Role::Ok,
            };
            return vec![(body, role)];
        }
        match side {
            Side::Removed => {
                let (runs, next) = highlight_line(body, self.lang, state.old);
                state.old = next;
                runs
            }
            Side::Added => {
                let (runs, next) = highlight_line(body, self.lang, state.new);
                state.new = next;
                runs
            }
            Side::Both => {
                let (runs, next) = highlight_line(body, self.lang, state.new);
                state.old = if state.old == state.new {
                    next
                } else {
                    highlight_line(body, self.lang, state.old).1
                };
                state.new = next;
                runs
            }
        }
    }

    fn row(
        &self,
        (side, number, body): (Side, Option<u32>, &str),
        changed: Option<(usize, usize)>,
        state: &mut Sides,
    ) -> Hung {
        let palette = self.palette;
        let (sign, role, tints) = match side {
            Side::Both => (" ", Role::Dim, None),
            Side::Removed => ("-", Role::Error, Some((Tint::DiffDel, Tint::DiffDelWord))),
            Side::Added => ("+", Role::Ok, Some((Tint::DiffAdd, Tint::DiffAddWord))),
        };
        let on = |role: Role| {
            tints.map_or_else(|| palette.style(role), |(row, _)| palette.on(role, row))
        };
        let mut line = Line::new();
        let mut hang = Line::new();
        let mut signs = 1;
        if let Some(digits) = self.digits {
            let number = number.map_or_else(String::new, |number| number.to_string());
            line.push_known(format!("{number:>digits$} "), palette.style(Role::Dim));
            hang.push_known(" ".repeat(self.gutter()), Style::DEFAULT);
            signs = 2;
        }
        line.push_known(format!("{sign:<signs$}"), on(role));
        hang.push_known(
            " ".repeat(signs),
            tints.map_or(Style::DEFAULT, |(row, _)| palette.surface_style(row)),
        );
        let mut at = 0;
        let mut end = 0;
        for (run, role) in self.runs(side, body, state) {
            end += run.len();
            let mut whole = end;
            while !splits_no_letter(body, whole) {
                whole = body.floor_char_boundary(whole - 1);
            }
            let Some(run) = body.get(at..whole) else {
                continue;
            };
            let (from, to) = changed.unwrap_or((usize::MAX, usize::MAX));
            let (start, end) = (
                from.clamp(at, at + run.len()) - at,
                to.clamp(at, at + run.len()) - at,
            );
            at += run.len();
            let word = tints.map_or_else(Style::default, |(_, word)| palette.on(role, word));
            for (piece, style) in [
                (run.get(..start), on(role)),
                (run.get(start..end), word.bold()),
                (run.get(end..), on(role)),
            ] {
                if let Some(piece) = piece.filter(|piece| !piece.is_empty()) {
                    line.push_known(piece.to_owned(), style);
                }
            }
        }
        if let Some((row, _)) = tints {
            line = line.with_row_tint(row, palette);
        }
        Hung { line, hang }
    }
}

pub(crate) fn lang_of(path: &str) -> Lang {
    path.rsplit_once('.')
        .map_or(Lang::Plain, |(_, ending)| Lang::from_info(ending))
}

#[derive(Clone, Default)]
struct Block {
    removed: Range<usize>,
    added: Range<usize>,
}

impl Block {
    fn other(&self, at: usize) -> Option<usize> {
        let (own, other) = if self.removed.contains(&at) {
            (&self.removed, &self.added)
        } else if self.added.contains(&at) {
            (&self.added, &self.removed)
        } else {
            return None;
        };
        let pair = other.start + (at - own.start);
        other.contains(&pair).then_some(pair)
    }
}

struct DiffRows<'d> {
    items: Vec<DiffItem<'d>>,
    look: DiffLook,
}

impl<'d> DiffRows<'d> {
    // WHY: without the tints only the colour of a whole row tells added from removed at a glance, so the code's own
    // colours wait for them.
    fn new(diff: &'d str, lang: Lang, inner: u16, palette: Palette) -> Self {
        let (mut items, max_num) = parse_diff_items(diff);
        let digits = digit_count(max_num).max(2);
        let fits = usize::from(inner) >= digits + 1 + usize::from(DIFF_CODE_MIN_COLS);
        let tinted = palette.tint(Tint::DiffAdd) != Color::Default;
        let look = DiffLook {
            digits: (max_num > 0 && fits).then_some(digits),
            lang: if tinted { lang } else { Lang::Plain },
            palette,
        };
        let parts = items
            .iter()
            .take_while(|item| matches!(item, DiffItem::Hunk { .. }))
            .count();
        if let Some(DiffItem::Hunk { at }) = parts.checked_sub(1).and_then(|last| items.get(last)) {
            let says_a_line = look.digits.is_none() && at.is_some_and(|at| at > 1);
            items.drain(..parts - usize::from(says_a_line));
        }
        Self { items, look }
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn block_at(&self, at: usize) -> Block {
        let run_from = |mut at: usize, of: Side| {
            while matches!(self.items.get(at), Some(DiffItem::Row { side, .. }) if *side == of) {
                at += 1;
            }
            at
        };
        let removed = run_from(at, Side::Removed);
        let is_marked = matches!(self.items.get(removed), Some(DiffItem::Mark { .. }));
        let added = removed + usize::from(is_marked);
        Block {
            removed: at..removed,
            added: added..run_from(added, Side::Added),
        }
    }

    fn changed(&self, block: &Block, at: usize) -> Option<(usize, usize)> {
        let body = |at: usize| match self.items.get(at) {
            Some(DiffItem::Row { body, .. }) => Some(body.as_ref()),
            Some(DiffItem::Hunk { .. } | DiffItem::Mark { .. }) | None => None,
        };
        let other = block.other(at)?;
        let is_old = at < other;
        let (old, new) = if is_old { (at, other) } else { (other, at) };
        let (old, new) = (body(old)?, body(new)?);
        if old.len().max(new.len()) > COLOURED_LINE_MAX {
            return None;
        }
        let (old, new) = inline_changed_spans(old, new)?;
        Some(if is_old { old } else { new })
    }

    // WHY: a diff may have thousands of rows and the card is drawn many times a second: only the rows that show are built,
    // and the highlighter's state runs from the top as far as the last of them.
    fn rows(&self, from: usize, count: usize, cols: Option<u16>) -> Vec<Hung> {
        let mut state = Sides::default();
        let mut block = Block::default();
        let mut out = Vec::new();
        for (at, item) in self
            .items
            .iter()
            .enumerate()
            .take(from.saturating_add(count))
        {
            match item {
                DiffItem::Hunk { at: line } => {
                    state = Sides::default();
                    if at >= from {
                        out.push(self.look.gap(*line));
                    }
                }
                DiffItem::Mark { text } => {
                    if at >= from {
                        out.push(self.look.mark(text));
                    }
                }
                DiffItem::Row { side, number, body } => {
                    if *side == Side::Removed && at >= block.added.end {
                        block = self.block_at(at);
                    }
                    if at >= from {
                        let changed = self.changed(&block, at);
                        // WHY: one cell more than there is room for, so that a row that is cut still says so.
                        let body = match cols {
                            Some(cols) if body.len() > COLOURED_LINE_MAX => {
                                prefix_within(body, cols.saturating_add(1))
                            }
                            Some(_) | None => body,
                        };
                        out.push(self.look.row((*side, *number, body), changed, &mut state));
                    } else {
                        self.look.runs(*side, body, &mut state);
                    }
                }
            }
        }
        out
    }

    fn heights(&self, width: u16) -> impl Iterator<Item = usize> {
        let plain = DiffLook {
            lang: Lang::Plain,
            ..self.look
        };
        self.items.iter().map(move |item| match item {
            DiffItem::Hunk { at } => wrap_cells(&plain.gap(*at).line, &Line::new(), width).len(),
            DiffItem::Mark { text } => {
                let row = plain.mark(text);
                wrap_cells(&row.line, &row.hang, width).len()
            }
            DiffItem::Row { side, number, body } => {
                let lead = plain.code_from();
                if lead < width {
                    return wrapped_count(body, (width - lead, width), hang_within(lead, width));
                }
                let row = plain.row((*side, *number, body), None, &mut Sides::default());
                wrap_cells(&row.line, &row.hang, width).len()
            }
        })
    }
}

fn bracket(arm: Arm, palette: Palette) -> Style {
    match arm {
        Arm::Arming => palette.heat(5).bold(),
        Arm::Armed => palette.style(Role::Accent),
    }
}

// WHY: fewer cells of a name or a command than this tell one call from another no more than the mark alone does.
const NAME_MIN: u16 = 6;

fn holds(text: &str, room: u16) -> bool {
    room >= NAME_MIN.min(display_width(text))
}

fn is_blank(text: &str) -> bool {
    text.split_whitespace()
        .all(|word| display_width(&clean(word)) == 0)
}

fn from_first_word(text: &str) -> &str {
    let mut rest = command::body(text);
    while let Some((line, after)) = rest.split_once('\n')
        && is_blank(line)
    {
        rest = after;
    }
    rest
}

fn on_one_line(text: &str) -> String {
    // WHY: the first line's indent is left out as the blank lines above it are: neither is a part of what runs.
    clean(&exact_lines(from_first_word(text).trim_start_matches(' ')))
}

fn named_path(path: &str) -> String {
    if is_blank(path) {
        "(blank)".to_owned()
    } else {
        clean(&exact(path))
    }
}

fn blank_subject(approval: &Approval) -> Option<&'static str> {
    let (subject, words) = match &approval.ask {
        Ask::Command { command, .. } => (command, "a blank command"),
        Ask::Diff { path, .. } => (path, "a blank path"),
        Ask::Other { summary } => (summary, "a blank request"),
        Ask::Mcp { .. } => return None,
    };
    is_blank(subject).then_some(words)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Head,
    Row,
    Whole,
}

fn place_of(approval: &Approval, width: u16, palette: Palette) -> Place {
    let room = width.saturating_sub(BODY_LEAD);
    let fits = match &approval.ask {
        Ask::Command { .. } => head_words(approval, Place::Head, palette).width() <= room,
        Ask::Mcp { .. } | Ask::Diff { .. } => names_whole(approval, room, palette),
        Ask::Other { .. } => true,
    };
    if fits { Place::Head } else { Place::Row }
}

fn named_forms(approval: &Approval, palette: Palette) -> Vec<Line> {
    let mut forms = vec![head_words(approval, Place::Head, palette)];
    if let Some((verb, name)) = subject(approval) {
        let short = short_head(verb, &name, palette);
        let mut with_size = short.clone();
        with_size.append(&sizes(approval, palette));
        let bare = Line::styled(&name, palette.style(Role::Code));
        forms.extend([with_size, short, bare]);
    }
    forms
}

fn names_whole(approval: &Approval, room: u16, palette: Palette) -> bool {
    named_forms(approval, palette)
        .iter()
        .any(|form| form.width() <= room)
}

fn short_head(verb: &str, name: &str, palette: Palette) -> Line {
    let bold = palette.style(Role::Text).bold();
    let mut line = Line::styled(verb, bold);
    line.push_text(name, palette.style(Role::Code));
    line.push_text("?", bold);
    line
}

fn subject(approval: &Approval) -> Option<(&'static str, String)> {
    match &approval.ask {
        Ask::Mcp { .. } => place_words(approval).map(|name| ("Call ", name)),
        Ask::Diff { path, .. } => Some(("Change ", named_path(path))),
        Ask::Command { .. } | Ask::Other { .. } => None,
    }
}

fn head(approval: &Approval, room: u16, body: BodyShown, palette: Palette) -> Line {
    if let Some((verb, name)) = subject(approval) {
        let forms = named_forms(approval, palette);
        if let Some(line) = forms.into_iter().find(|form| form.width() <= room) {
            return line;
        }
        let name_room = room.saturating_sub(display_width(verb) + 2);
        if holds(&name, name_room) {
            let end = format!("…{}", suffix_within(&name, name_room));
            return short_head(verb, &end, palette);
        }
        let end = format!("…{}", suffix_within(&name, room.saturating_sub(1)));
        return Line::styled(&end, palette.style(Role::Code)).truncated(room);
    }
    match body {
        BodyShown::Some => {
            let place = place_of(approval, room.saturating_add(BODY_LEAD), palette);
            head_words(approval, place, palette).truncated(room)
        }
        BodyShown::None => {
            let first = on_one_line(approval.ask.summary());
            let what = blank_subject(approval).map_or(first, str::to_owned);
            let verb = match &approval.ask {
                Ask::Other { .. } => format!("Allow {} ", clean(&approval.tool)),
                Ask::Command { .. } | Ask::Mcp { .. } | Ask::Diff { .. } => "Run ".to_owned(),
            };
            let least = NAME_MIN.min(display_width(&what));
            let has_verb = display_width(&verb).saturating_add(least) < room
                && blank_subject(approval).is_none();
            let verb = if has_verb { verb } else { String::new() };
            let mut line = Line::styled(&verb, palette.style(Role::Text).bold());
            line.push_text(&what, palette.style(Role::Code));
            line.truncated(room)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyShown {
    Some,
    None,
}

fn place_words(approval: &Approval) -> Option<String> {
    match &approval.ask {
        Ask::Command { folder, .. } => folder
            .as_ref()
            .map(|folder| format!("in {}", clean(&exact(folder)))),
        Ask::Mcp { server, .. } => {
            let tool = approval
                .tool
                .strip_prefix(&format!("mcp__{server}__"))
                .map_or_else(
                    || shown_name(&approval.tool).into_owned(),
                    |tool| format!("{server} · {tool}"),
                );
            Some(clean(&tool))
        }
        Ask::Diff { .. } | Ask::Other { .. } => None,
    }
}

fn head_words(approval: &Approval, place: Place, palette: Palette) -> Line {
    let bold = palette.style(Role::Text).bold();
    let mut line = match &approval.ask {
        Ask::Command { .. } if approval.tool == "shell" => Line::styled("Run this command?", bold),
        Ask::Command { .. } => Line::styled(
            &format!("Run this command with {}?", clean(&approval.tool)),
            bold,
        ),
        Ask::Mcp { .. } => Line::styled("Call this MCP tool?", bold),
        Ask::Diff { .. } => Line::styled("Change this file?", bold),
        Ask::Other { .. } => Line::styled(&format!("Allow {}?", clean(&approval.tool)), bold),
    };
    if let Ask::Diff { path, .. } = &approval.ask {
        line.push_text("  ", Style::DEFAULT);
        line.push_text(&named_path(path), palette.style(Role::Code));
        line.append(&sizes(approval, palette));
    }
    if place == Place::Head
        && let Some(words) = place_words(approval)
    {
        line.push_text("  ", Style::DEFAULT);
        line.push_text(&words, palette.style(Role::Dim));
    }
    line
}

fn sizes(approval: &Approval, palette: Palette) -> Line {
    let mut line = Line::new();
    let Ask::Diff { diff, .. } = &approval.ask else {
        return line;
    };
    let (added, removed) = diff_size(diff);
    if added > 0 {
        line.push_text("  ", Style::DEFAULT);
        line.push_text(&format!("+{added}"), palette.style(Role::Ok));
    }
    if removed > 0 {
        line.push_text(if added > 0 { " " } else { "  " }, Style::DEFAULT);
        line.push_text(&format!("−{removed}"), palette.style(Role::Error));
    }
    line
}

fn body_row(arm: Arm, content: &Line, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("│  ", bracket(arm, palette));
    line.append(content);
    line.truncated(width).with_fill_color(content.fill())
}

fn command_parts(text: &str, inner: u16, palette: Palette) -> Vec<Line> {
    command_lines(command::body(text), inner)
        .iter()
        .map(|row| Line::styled(row, palette.style(Role::Code)))
        .collect()
}

fn command_rows(text: &str, inner: u16, palette: Palette) -> Vec<Line> {
    command_parts(text, inner, palette)
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let mark = if i == 0 { "$ " } else { "  " };
            let mut line = Line::styled(mark, palette.style(Role::Faint));
            line.append(part);
            line
        })
        .collect()
}

fn folder_rows(approval: &Approval, place: Place, inner: u16, palette: Palette) -> Vec<Line> {
    let words = match place {
        Place::Head => None,
        Place::Row | Place::Whole => place_words(approval),
    };
    let dim = palette.style(Role::Dim);
    let lead = Line::styled("  ", dim);
    words
        .iter()
        .flat_map(|words| {
            let room = inner.saturating_sub(lead.width());
            wrap_exact(words, room, Long::OnItsOwnRow)
        })
        .map(|part| {
            let mut line = lead.clone();
            line.push_text(&part, dim);
            line
        })
        .collect()
}

fn called_rows(approval: &Approval, place: Place, inner: u16, palette: Palette) -> Vec<Line> {
    let words = match place {
        Place::Head => None,
        Place::Row | Place::Whole => place_words(approval),
    };
    words
        .iter()
        .flat_map(|words| wrap_exact(words, inner, Long::OnItsOwnRow))
        .map(|part| Line::styled(&part, palette.style(Role::Text)))
        .collect()
}

fn guard_rows(approval: &Approval, inner: u16, palette: Palette) -> Vec<Line> {
    approval
        .guard
        .iter()
        .flat_map(|guard| {
            wrap_words(&clean(guard), inner)
                .into_iter()
                .map(|part| Line::styled(&part, palette.style(Role::Warn)))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Guard,
    Subject,
    Detail,
    // WHY: the lines of a change, and the arguments where an always covers any call, are what a card may leave out.
    Rest,
}

struct Body<'a> {
    lead: Vec<BodyRow>,
    diff: Option<DiffRows<'a>>,
    room: u16,
}

impl Body<'_> {
    fn len(&self) -> usize {
        self.lead.len() + self.diff.as_ref().map_or(0, DiffRows::len)
    }

    fn rows(&self, from: usize, count: usize) -> Vec<BodyRow> {
        let mut out: Vec<BodyRow> = self.lead.iter().skip(from).take(count).cloned().collect();
        if let Some(diff) = &self.diff {
            let skipped = from.saturating_sub(self.lead.len());
            let rest = diff.rows(skipped, count - out.len(), Some(self.room));
            out.extend(rest.into_iter().map(|hung| {
                let row = BodyRow {
                    part: Part::Detail,
                    hung,
                    is_cut: false,
                };
                row.within(self.room)
            }));
        }
        out
    }
}

#[derive(Clone)]
struct BodyRow {
    part: Part,
    hung: Hung,
    is_cut: bool,
}

impl BodyRow {
    fn all(part: Part, rows: Vec<Line>) -> impl Iterator<Item = BodyRow> {
        rows.into_iter().map(move |line| BodyRow {
            part,
            hung: Hung::flush(line),
            is_cut: false,
        })
    }

    fn within(mut self, room: u16) -> BodyRow {
        if self.hung.line.width() > room {
            self.hung.line = self.hung.line.truncated(room);
            self.is_cut = true;
        }
        self
    }
}

fn body(approval: &Approval, cols: u16, palette: Palette) -> Body<'_> {
    let inner = card_inner(cols);
    let place = place_of(approval, cols, palette);
    let mut body = whole_body(approval, cols, (inner, inner), place, palette);
    // WHY: the card starts a command at its first line that says something; the whole view has the blank ones above it.
    let starts_late = matches!(&approval.ask, Ask::Command { command, .. }
        if from_first_word(command).len() < command::body(command).len());
    for row in &mut body.lead {
        row.is_cut |= starts_late && row.part == Part::Subject;
    }
    body.room = cols.saturating_sub(BODY_LEAD);
    let lead = std::mem::take(&mut body.lead);
    body.lead = lead.into_iter().map(|row| row.within(body.room)).collect();
    body
}

fn whole_body(
    approval: &Approval,
    cols: u16,
    (inner, command_inner): (u16, u16),
    place: Place,
    palette: Palette,
) -> Body<'_> {
    let mut changes = None;
    let mut rows: Vec<BodyRow> =
        BodyRow::all(Part::Guard, guard_rows(approval, inner, palette)).collect();
    if let Some(words) = blank_subject(approval) {
        let says = wrap_words(words, inner)
            .iter()
            .map(|part| Line::styled(part, palette.style(Role::Warn)))
            .collect();
        rows.extend(BodyRow::all(Part::Subject, says));
    }
    match &approval.ask {
        Ask::Command { command, .. } => {
            let said = if place == Place::Whole {
                command
            } else {
                from_first_word(command)
            };
            if place == Place::Whole || !is_blank(said) {
                let part = command_rows(said, command_inner, palette);
                rows.extend(BodyRow::all(Part::Subject, part));
            }
            let folder = folder_rows(approval, place, command_inner, palette);
            rows.extend(BodyRow::all(Part::Detail, folder));
        }
        Ask::Mcp { arguments, .. } => {
            let called = called_rows(approval, place, inner, palette);
            rows.extend(BodyRow::all(Part::Subject, called));
            let arguments = command_rows(arguments, command_inner, palette);
            let covers_any = approval.always.as_deref().is_none_or(|it| it == ANY_CALL);
            let part = if covers_any { Part::Rest } else { Part::Detail };
            rows.extend(BodyRow::all(part, arguments));
        }
        Ask::Diff { path, diff } => {
            let named = match place {
                Place::Head => true,
                Place::Row => false,
                Place::Whole => names_whole(approval, title_room(cols, palette), palette),
            };
            if !named {
                let code = palette.style(Role::Code);
                let path = wrap_exact(&clean(&exact(path)), inner, Long::OnItsOwnRow)
                    .iter()
                    .map(|part| Line::styled(part, code))
                    .collect();
                rows.extend(BodyRow::all(Part::Subject, path));
            }
            changes = Some(DiffRows::new(diff, lang_of(path), inner, palette));
        }
        Ask::Other { summary } => {
            let code = palette.style(Role::Code);
            let said = clean(&exact(summary));
            // WHY: a word no row holds, a path most often, starts beside the verb before it, which alone names nothing.
            let parts = wrap_exact(&said, inner, Long::BesideTheLast);
            let said = parts.iter().map(|part| Line::styled(part, code)).collect();
            rows.extend(BodyRow::all(Part::Subject, said));
        }
    }
    Body {
        lead: rows,
        diff: changes,
        room: u16::MAX,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AlwaysSaid {
    InChoice,
    Above,
    Short,
    Keys,
}

fn always_said(approval: &Approval, width: u16, palette: Palette) -> AlwaysSaid {
    let row = choices_words(approval, Sight::Whole, AlwaysSaid::InChoice, palette);
    if row.width().saturating_add(BODY_LEAD) <= width {
        AlwaysSaid::InChoice
    } else {
        AlwaysSaid::Above
    }
}

fn choices_row(approval: &Approval, sight: Sight, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("╰─ ", bracket(approval.arm, palette));
    let said = always_said(approval, width, palette);
    line.append(&choices_within(
        approval,
        sight,
        said,
        width.saturating_sub(BODY_LEAD),
        palette,
    ));
    line.truncated(width)
}

fn choices_within(
    approval: &Approval,
    sight: Sight,
    said: AlwaysSaid,
    room: u16,
    palette: Palette,
) -> Line {
    first_fitting(
        [said, AlwaysSaid::Short, AlwaysSaid::Keys]
            .map(|said| choices_words(approval, sight, said, palette)),
        room,
    )
}

fn choices_words(approval: &Approval, sight: Sight, said: AlwaysSaid, palette: Palette) -> Line {
    let mut line = Line::new();
    let gap = match said {
        AlwaysSaid::InChoice | AlwaysSaid::Above => "   ",
        AlwaysSaid::Short | AlwaysSaid::Keys => "  ",
    };
    for (i, choice) in approval.choices(sight).into_iter().enumerate() {
        if i > 0 {
            line.push_text(gap, Style::DEFAULT);
        }
        let (key, word) = key_and_word(choice);
        let word = match (said, &approval.always) {
            (AlwaysSaid::InChoice, Some(always)) if choice == Decision::AllowAlways => {
                Cow::Owned(format!("{word} allow {}", clean(&exact(always))))
            }
            (AlwaysSaid::InChoice | AlwaysSaid::Above, _) => Cow::Borrowed(word),
            (AlwaysSaid::Short, _) => Cow::Borrowed(short_word(choice)),
            (AlwaysSaid::Keys, _) => Cow::Borrowed(""),
        };
        let between = if word.is_empty() { "" } else { " " };
        if choice == approval.selected {
            line.push_text(key, palette.on(Role::Hot, Tint::Selected).bold());
            line.push_text(between, palette.surface_style(Tint::Selected));
            line.push_text(
                &word,
                palette.on(Role::Text, Tint::Selected).bold().underline(),
            );
        } else {
            line.push_text(key, palette.style(Role::Hot));
            line.push_text(between, Style::DEFAULT);
            line.push_text(&word, palette.style(Role::Dim));
        }
    }
    line
}

fn card_inner(width: u16) -> u16 {
    width.saturating_sub(5).max(1)
}

fn whole_inner(width: u16) -> u16 {
    width.saturating_sub(2).max(1)
}

const COMMAND_MARK_CELLS: u16 = 2;

fn hang_within(hang: u16, width: u16) -> u16 {
    if hang.saturating_add(HANG_MIN_ROOM) <= width {
        hang
    } else {
        0
    }
}

// WHY: the rows `wrap_cells` makes of a text behind a lead, counted and not made: a change may have a line of a megabyte.
fn wrapped_count(text: &str, (first, width): (u16, u16), hang: u16) -> usize {
    let mut count = 1;
    let (mut cap, mut room) = (width, first);
    let mut rest = text;
    while !rest.is_empty() {
        let (piece, cells) = prefix_and_width(rest, room);
        let taken = if !piece.is_empty() {
            piece.len()
        } else if room < cap {
            count += 1;
            cap = width - hang;
            room = cap;
            continue;
        } else {
            rest.ceil_char_boundary(1)
        };
        let cells = if piece.is_empty() {
            display_width(&rest[..taken])
        } else {
            cells
        };
        room = room.saturating_sub(cells);
        rest = &rest[taken..];
    }
    count
}

fn wrap_cells(line: &Line, hang: &Line, width: u16) -> Vec<Line> {
    wrap_to(line, hang, width, usize::MAX)
}

fn wrap_to(line: &Line, hang: &Line, width: u16, most: usize) -> Vec<Line> {
    let mut out = vec![Line::new()];
    if width == 0 {
        return vec![line.clone()];
    }
    let hang = if hang_within(hang.width(), width) > 0 {
        hang.clone()
    } else {
        Line::new()
    };
    let later = width - hang.width();
    let mut cap = width;
    let mut room = width;
    for span in line.spans() {
        let mut rest = span.text();
        while !rest.is_empty() {
            let (mut piece, mut cells) = prefix_and_width(rest, room);
            if piece.is_empty() {
                if room < cap {
                    if out.len() >= most {
                        return out;
                    }
                    out.push(hang.clone());
                    cap = later;
                    room = later;
                    continue;
                }
                piece = rest
                    .char_indices()
                    .nth(1)
                    .map_or(rest, |(end, _)| &rest[..end]);
                cells = display_width(piece);
            }
            if let Some(row) = out.last_mut() {
                row.push_measured(piece.to_owned(), span.style(), cells);
            }
            room = room.saturating_sub(cells);
            rest = &rest[piece.len()..];
        }
    }
    out
}

struct WholeView<'a> {
    lead: Vec<Line>,
    diff: Option<DiffRows<'a>>,
    heights: Vec<usize>,
    always: Vec<Line>,
    inner: u16,
    needed: Option<(usize, usize)>,
}

impl WholeView<'_> {
    fn of(approval: &Approval, width: u16, palette: Palette) -> WholeView<'_> {
        let inner = whole_inner(width);
        let rooms = (inner, inner.saturating_sub(COMMAND_MARK_CELLS));
        let body = whole_body(approval, width, rooms, Place::Whole, palette);
        let is_named = subject(approval).is_some()
            && names_whole(approval, title_room(width, palette), palette);
        let heights = body.diff.as_ref();
        let mut view = WholeView {
            lead: Vec::new(),
            heights: heights.map_or_else(Vec::new, |diff| diff.heights(inner).collect()),
            diff: body.diff,
            always: Vec::new(),
            inner,
            needed: None,
        };
        for row in body.lead {
            let first = view.lead.len();
            let rows = wrap_cells(&row.hung.line, &row.hung.hang, inner);
            view.lead.extend(rows);
            let is_needed = match row.part {
                Part::Guard | Part::Detail => true,
                Part::Subject => !is_named,
                Part::Rest => false,
            };
            if is_needed {
                view.need(first);
            }
        }
        if let Some(always) = &approval.always {
            view.always.push(Line::new());
            let first = view.len();
            let line = always_line(always, palette);
            view.always.extend(wrap_cells(&line, &Line::new(), inner));
            view.need(first);
        }
        view
    }

    fn need(&mut self, first: usize) {
        let from = self.needed.map_or(first, |(from, _)| from);
        self.needed = Some((
            from,
            if self.always.is_empty() {
                self.lead.len()
            } else {
                self.len()
            },
        ));
    }

    fn len(&self) -> usize {
        self.lead.len() + self.heights.iter().sum::<usize>() + self.always.len()
    }

    fn rows(&self, top: usize, room: usize) -> Vec<Line> {
        let mut out: Vec<Line> = self.lead.iter().skip(top).take(room).cloned().collect();
        let mut above = top.saturating_sub(self.lead.len());
        if let Some(diff) = self.diff.as_ref().filter(|_| out.len() < room) {
            let first = self
                .heights
                .iter()
                .take_while(|height| {
                    let gone = above >= **height;
                    above -= if gone { **height } else { 0 };
                    gone
                })
                .count();
            let drawn = diff.rows(first, room - out.len() + 1, None);
            let most = above + room;
            let wrapped = drawn
                .iter()
                .flat_map(|row| wrap_to(&row.line, &row.hang, self.inner, most));
            out.extend(wrapped.skip(above).take(room - out.len()));
            above = if first < self.heights.len() { 0 } else { above };
        }
        out.extend(
            self.always
                .iter()
                .skip(above)
                .take(room - out.len())
                .cloned(),
        );
        out
    }

    fn sight(&self, approval: &Approval, top: usize, room: usize) -> Sight {
        let shows = self
            .needed
            .is_some_and(|(from, to)| top <= from && to <= top + room);
        if shows && blank_subject(approval).is_none() {
            Sight::Whole
        } else {
            Sight::Partial
        }
    }
}

// WHY: a space and `v all`, and one cell of the reason beside them.
const HINT_TAKES: u16 = 7;

// WHY: the card's body rows start under `│  `.
const BODY_LEAD: u16 = 3;

const ALWAYS_LEAD: &str = "a always allows ";

fn always_line(always: &str, palette: Palette) -> Line {
    let mut line = Line::styled("a", palette.style(Role::Hot));
    line.push_text(
        ALWAYS_LEAD.strip_prefix('a').unwrap_or(ALWAYS_LEAD),
        palette.style(Role::Dim),
    );
    line.push_text(&clean(&exact(always)), palette.style(Role::Dim));
    line
}

enum Covers {
    NoAlways,
    InChoice,
    Rows(Vec<Line>),
    NoRoom,
}

impl Covers {
    fn of(approval: &Approval, width: u16, palette: Palette) -> Self {
        let Some(always) = &approval.always else {
            return Self::NoAlways;
        };
        match always_said(approval, width, palette) {
            AlwaysSaid::InChoice => Self::InChoice,
            AlwaysSaid::Above | AlwaysSaid::Short | AlwaysSaid::Keys => {
                let rows = always_rows(always, width.saturating_sub(BODY_LEAD), palette);
                rows.map_or(Self::NoRoom, Self::Rows)
            }
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::NoAlways => 0,
            Self::InChoice | Self::NoRoom => 1,
            Self::Rows(rows) => rows.len(),
        }
    }
}

fn always_rows(always: &str, room: u16, palette: Palette) -> Option<Vec<Line>> {
    let line = always_line(always, palette);
    if line.width() <= room {
        return Some(vec![line]);
    }
    let dim = palette.style(Role::Dim);
    let text = line.plain();
    let words = text.strip_prefix("a ").unwrap_or(&text);
    let rows: Vec<Line> = wrap_exact(words, room.saturating_sub(2), Long::OnItsOwnRow)
        .iter()
        .enumerate()
        .map(|(at, part)| {
            let mut line = if at == 0 {
                Line::styled("a ", palette.style(Role::Hot))
            } else {
                Line::styled("  ", dim)
            };
            line.push_text(part, dim);
            line
        })
        .collect();
    rows.iter().all(|row| row.width() <= room).then_some(rows)
}

fn whole_frame(rows: u16) -> (u16, usize) {
    let top = if rows >= 6 { 2 } else { 1 };
    (top, usize::from(rows.saturating_sub(top + 1)))
}

fn whole_sight(
    approval: &Approval,
    top: usize,
    (cols, rows): (u16, u16),
    palette: Palette,
) -> Sight {
    WholeView::of(approval, cols, palette).sight(approval, top, whole_frame(rows).1)
}

fn whole_keys(palette: Palette) -> Line {
    hints(&[("↑↓", "scroll"), ("esc", "back")], palette)
}

fn title_room(width: u16, palette: Palette) -> u16 {
    let beside = width.saturating_sub(whole_keys(palette).width() + 2);
    if beside >= TITLE_MIN { beside } else { width }
}

const TITLE_MIN: u16 = 24;

pub(crate) fn whole_max_top(approval: &Approval, cols: u16, rows: u16, palette: Palette) -> usize {
    let (_, room) = whole_frame(rows);
    WholeView::of(approval, cols, palette)
        .len()
        .saturating_sub(room)
}

pub(crate) fn whole_page(rows: u16) -> usize {
    whole_frame(rows).1.max(1)
}

pub(crate) fn draw_whole(approval: &Approval, top: usize, buf: &mut Buffer, palette: Palette) {
    let (w, h) = (buf.width(), buf.height());
    if w == 0 || h == 0 {
        return;
    }
    let whole = WholeView::of(approval, w, palette);
    let total = whole.len();
    let (list_top, room) = whole_frame(h);
    let top = top.min(total.saturating_sub(room));
    let sight = whole.sight(approval, top, room);
    let choices = choices_within(approval, sight, AlwaysSaid::Above, w, palette);
    if h == 1 {
        buf.put_line(0, 0, &choices.truncated(w), w);
        return;
    }
    let keys = whole_keys(palette);
    let words = head(approval, title_room(w, palette), BodyShown::Some, palette);
    let mut title = Line::styled("tongs", palette.style(Role::Accent).bold());
    title.push_text(" · ", palette.style(Role::Faint));
    title.append(&words);
    let title = if title.width() + keys.width() + 2 <= w {
        title
    } else {
        words
    };
    put_pair(buf, 0, &title, Some(&keys));
    for (slot, row) in whole.rows(top, room).iter().enumerate() {
        let y = list_top + u16::try_from(slot).unwrap_or(u16::MAX);
        buf.put_line(2, y, row, w);
    }
    let end = (top + room).min(total);
    let position = Line::styled(
        &format!("{}-{end} of {}", top + 1, total),
        palette.style(Role::Dim),
    );
    put_pair(buf, h - 1, &choices, (total > room).then_some(&position));
}

const BLANK_ROWS: usize = 2;

struct Card {
    rows: Vec<Line>,
    sight: Sight,
}

fn hint_form(lead: &str, tail: &str, palette: Palette) -> Line {
    let mut line = Line::styled(lead, palette.style(Role::Dim));
    line.push_text("v", palette.style(Role::Hot));
    line.push_text(tail, palette.style(Role::Dim));
    line
}

fn cut_row(more: usize, has_warning: bool, width: u16, palette: Palette) -> Line {
    let unit = if more == 1 { "line" } else { "lines" };
    let mut full = Line::styled(&format!("… {more} more {unit}"), palette.style(Role::Dim));
    full.push_text(" · ", palette.style(Role::Faint));
    full.append(&hint_form("", " shows all", palette));
    let warned = [
        (
            format!("… {more} more {unit}, with a warning · "),
            " shows all",
        ),
        (format!("… {more} more, with a warning · "), " all"),
        ("… a warning · ".to_owned(), " all"),
    ];
    let warned = warned
        .into_iter()
        .filter(|_| has_warning)
        .map(|(lead, tail)| hint_form(&lead, tail, palette));
    first_fitting(
        warned.chain((!has_warning).then_some(full)).chain([
            hint_form("… ", " all", palette),
            hint_form("", " all", palette),
            hint_form("", "", palette),
        ]),
        width,
    )
}

fn whole_hint(width: u16, palette: Palette) -> Line {
    first_fitting(
        [" shows all", " all", ""].map(|tail| hint_form("", tail, palette)),
        width,
    )
}

fn reason_and_hint(reason: &Line, inner: u16, palette: Palette) -> Line {
    let mut hint = Line::styled(" ", Style::DEFAULT);
    hint.append(&hint_form("", " all", palette));
    let mut line = reason.clone();
    line.push_text("…", palette.style(Role::Warn));
    let mut line = line.truncated(inner.saturating_sub(hint.width()));
    line.append(&hint);
    line
}

// WHY: rows are left out from the end only, so the warnings are the last to go and the lines of a change the first. A row
// once laid out is never given up again: room for the row that says what was cut is taken first.
fn card(approval: &Approval, rows: u16, width: u16, palette: Palette) -> Card {
    let room = usize::from(rows.saturating_sub(2));
    let body = body(approval, width, palette);
    let covers = Covers::of(approval, width, palette);
    let covers_rows = covers.len();
    let above = match covers {
        Covers::InChoice => Some(Vec::new()),
        Covers::Rows(rows) => Some(rows),
        Covers::NoAlways | Covers::NoRoom => None,
    };
    let needed = || body.lead.iter().filter(|row| row.part != Part::Rest);
    let is_whole = blank_subject(approval).is_none() && !needed().any(|row| row.is_cut);
    if let Some(above) = above.filter(|_| is_whole) {
        let least = needed().count();
        let least = least + usize::from(least < body.len());
        if body.len() + above.len() <= room || least + above.len() < room {
            return lay(approval, (rows, width), (body, above, 0), palette);
        }
    }
    lay(
        approval,
        (rows, width),
        (body, Vec::new(), covers_rows),
        palette,
    )
}

fn lay(
    approval: &Approval,
    (rows, width): (u16, u16),
    (body, above, unsaid): (Body<'_>, Vec<Line>, usize),
    palette: Palette,
) -> Card {
    let room = usize::from(rows.saturating_sub(2));
    let head_room = width.saturating_sub(BODY_LEAD);
    let sight = if approval.always.is_some() && unsaid == 0 {
        Sight::Whole
    } else {
        Sight::Partial
    };
    let content = body.len() + above.len();
    // WHY: where the rows do not all fit the card says so below, whatever one of them had to cut.
    let all = body.rows(0, if content <= room { body.len() } else { 0 });
    let is_cut = unsaid > 0 || all.iter().any(|row| row.is_cut);
    let hint = is_cut.then(|| whole_hint(head_room, palette));
    let choices = choices_row(approval, sight, width, palette);
    let mut with_hint = choices.clone();
    let under = match hint {
        Some(hint) if choices.width() + 3 + hint.width() <= width => {
            with_hint.push_text("   ", Style::DEFAULT);
            with_hint.append(&hint);
            None
        }
        hint => hint,
    };
    if content + usize::from(under.is_some()) <= room {
        let head = head(approval, head_room, BodyShown::Some, palette);
        let has_blanks = content + BLANK_ROWS <= room;
        let blank = |is_there: bool| is_there.then(Line::new);
        let last_blank = blank(has_blanks && under.is_none());
        let inside = blank(has_blanks)
            .into_iter()
            .chain(all.into_iter().map(|row| row.hung.line))
            .chain(above)
            .chain(under)
            .chain(last_blank);
        return Card {
            rows: framed(approval.arm, &head, inside, with_hint, width, palette),
            sight,
        };
    }
    let count = |rows: &[BodyRow], part: Part| rows.iter().filter(|row| row.part == part).count();
    let (guards, asked) = (
        count(&body.lead, Part::Guard),
        count(&body.lead, Part::Subject),
    );
    let kept = room.saturating_sub(above.len() + 1).min(body.len());
    let more = body.len() - kept + unsaid;
    let hint = match body.lead.first() {
        Some(reason) if kept == 0 && guards > 0 && head_room > HINT_TAKES => {
            reason_and_hint(&reason.hung.line, head_room, palette)
        }
        Some(_) | None => cut_row(more, kept < guards, head_room, palette),
    };
    let mut shown_rows = body.rows(0, kept);
    if kept < guards
        && let Some(last) = shown_rows.last_mut()
    {
        last.hung.line.push_text("…", palette.style(Role::Warn));
    }
    let asked_kept = count(&shown_rows, Part::Subject);
    // WHY: one row of a longer command may be no more than `{`, so the head says the command on one line then.
    let shown = if asked_kept == asked || asked_kept > 1 {
        BodyShown::Some
    } else {
        BodyShown::None
    };
    let head = head(approval, head_room, shown, palette);
    let inside = shown_rows
        .into_iter()
        .map(|row| row.hung.line)
        .chain([hint])
        .chain(above);
    Card {
        rows: framed(approval.arm, &head, inside, choices, width, palette),
        sight,
    }
}

fn framed(
    arm: Arm,
    head: &Line,
    inside: impl Iterator<Item = Line>,
    choices: Line,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let mut first = Line::styled("╭─ ", bracket(arm, palette));
    first.append(head);
    let rows = inside.map(|row| {
        if row.is_empty() {
            Line::styled("│", bracket(arm, palette))
        } else {
            body_row(arm, &row, width, palette)
        }
    });
    std::iter::once(first.truncated(width))
        .chain(rows)
        .chain([choices])
        .collect()
}

// WHY: one row has no room to say what an always covers, so it offers none; `v` opens the view that does.
fn sight_of(approval: &Approval, rows: u16, width: u16, palette: Palette) -> Sight {
    if rows < 3 {
        Sight::Partial
    } else {
        card(approval, rows, width, palette).sight
    }
}

pub(crate) fn approval_rows(
    approval: &Approval,
    rows: u16,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    match rows {
        0 => Vec::new(),
        1 | 2 => vec![compact(approval, width, palette)],
        rows => card(approval, rows, width, palette).rows,
    }
}

pub(crate) fn approval_height(approval: &Approval, width: u16, palette: Palette) -> u16 {
    let covers = match Covers::of(approval, width, palette) {
        Covers::Rows(rows) => rows.len(),
        Covers::NoAlways | Covers::InChoice | Covers::NoRoom => 0,
    };
    let rows = body(approval, width, palette).len() + covers;
    u16::try_from(rows + BLANK_ROWS + 2).unwrap_or(u16::MAX)
}

const ASKS: &str = "? ";

fn compact(approval: &Approval, width: u16, palette: Palette) -> Line {
    let hot = palette.style(Role::Hot);
    let tag = Line::styled("[y/n/v]", hot);
    let Some(room) = width.checked_sub(display_width(ASKS) + tag.width() + 1) else {
        return first_fitting([tag, Line::styled("[y/n]", hot)], width);
    };
    let words = compact_words(approval, room, palette);
    let mut line = Line::styled(ASKS, palette.style(Role::Warn));
    line.append(&words);
    if !words.is_empty() {
        line.push_text(" ", hot);
    }
    line.append(&tag);
    line
}

fn compact_words(approval: &Approval, room: u16, palette: Palette) -> Line {
    let text = palette.style(Role::Text);
    let code = palette.style(Role::Code);
    let subject = match subject(approval) {
        Some((_, name)) => name,
        None => on_one_line(approval.ask.summary()),
    };
    let subject = blank_subject(approval).map_or(subject, str::to_owned);
    let tool = match &approval.ask {
        Ask::Mcp { .. } => None,
        Ask::Command { .. } | Ask::Diff { .. } | Ask::Other { .. } => Some(clean(&approval.tool)),
    };
    let least = NAME_MIN.min(display_width(&subject));
    let mut line = Line::new();
    if let Some(guard) = &approval.guard {
        let guard = Line::styled(&clean(guard), palette.style(Role::Warn));
        let spare = room.saturating_sub(least + 1);
        if spare >= NAME_MIN {
            line.append(&guard.truncated(spare));
            line.push_text(" ", Style::DEFAULT);
        }
    }
    let left = room.saturating_sub(line.width());
    if let Some(tool) = tool.filter(|tool| display_width(tool) + 1 + least <= left) {
        line.push_text(&tool, text);
        line.push_text(" ", text);
    }
    let left = room.saturating_sub(line.width());
    match &approval.ask {
        Ask::Mcp { arguments, .. } => {
            line.append(&name_within(&subject, text, left));
            let left = room.saturating_sub(line.width());
            if left > 1 && !arguments.is_empty() {
                line.push_text(" ", text);
                line.append(&Line::styled(&clean(&exact(arguments)), code).truncated(left - 1));
            }
        }
        Ask::Diff { .. } => line.append(&name_within(&subject, code, left)),
        Ask::Command { .. } | Ask::Other { .. } => {
            line.append(&Line::styled(&subject, code).truncated(left));
        }
    }
    line
}

fn name_within(text: &str, style: Style, room: u16) -> Line {
    let whole = Line::styled(text, style);
    if whole.width() <= room {
        return whole;
    }
    let end = suffix_within(text, room.saturating_sub(1)).trim_start_matches([' ', '·']);
    if end.is_empty() {
        return whole.truncated(room);
    }
    Line::styled(&format!("…{end}"), style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Color, Depth, Theme};

    fn rich_diff_rows(diff: &str, lang: Lang, inner: u16, palette: Palette) -> Vec<Hung> {
        DiffRows::new(diff, lang, inner, palette).rows(0, usize::MAX, None)
    }

    fn change_of(kept: &str, removed: &[&str], added: &[&str]) -> String {
        let (old, new) = (removed.len() + 1, added.len() + 1);
        let mut diff = format!("--- a/f\n+++ b/f\n@@ -1,{old} +1,{new} @@\n {kept}\n");
        for (sign, lines) in [('-', removed), ('+', added)] {
            for line in lines {
                diff.push(sign);
                diff.push_str(line);
                diff.push('\n');
            }
        }
        diff
    }

    // WHY: the row that did not change, the removed and the added rows, and what the changed ones show.
    type Change = (
        &'static str,
        &'static [&'static str],
        &'static [&'static str],
        &'static [&'static str],
    );

    const CHANGES: [Change; 31] = [
        (
            "kept",
            &["\tcc a.c"],
            &["# note", "    cc -O2 a.c"],
            &["␉   cc a.c", "# note", "    cc -O2 a.c"],
        ),
        (
            "kept",
            &["id1\tname1"],
            &["id2    name2"],
            &["id1␉   name1", "id2    name2"],
        ),
        (
            "kept",
            &["\tcc a.c", "    echo b", "x"],
            &["y", "\techo b", "    cc a.c"],
            &[
                "␉   cc a.c",
                "    echo b",
                "x",
                "y",
                "␉   echo b",
                "    cc a.c",
            ],
        ),
        (
            "kept",
            &[],
            &["ok = \"admin\u{200b}\"", "\tx"],
            &[r#"ok = "admin\u{200b}""#, "    x"],
        ),
        (
            "kept",
            &["Note: x"],
            &["⚠️ Note: x"],
            &["Note: x", "⚠️ Note: x"],
        ),
        ("kept", &["a"], &["👩🏽‍💻 ❤️‍🔥 1️⃣ 🏴‍☠️"], &["a", "👩🏽‍💻 ❤️‍🔥 1️⃣ 🏴‍☠️"]),
        (
            "kept",
            &["ad\u{200d}min\u{fe0f}"],
            &["⚠\u{fe0f}\u{fe0f}\u{200d}x"],
            &[r"ad\u{200d}min\u{fe0f}", "⚠️\\u{fe0f}\\u{200d}x"],
        ),
        (
            "kept",
            &["a\u{a0}b"],
            &["a\u{3000}b"],
            &[r"a\u{a0}b", r"a\u{3000}b"],
        ),
        ("kept", &["a\r"], &["a"], &["a␍", "a"]),
        (
            "kept",
            &["\tcc a.c"],
            &["    cc -O2 a.c", "\techo done"],
            &["␉   cc a.c", "    cc -O2 a.c", "␉   echo done"],
        ),
        (
            "kept",
            &["\tif a {"],
            &["\tif b {", "\t\treturn nil", "\t}"],
            &["    if a {", "    if b {", "        return nil", "    }"],
        ),
        (
            "kept",
            &["\tgo(a b)"],
            &["\tif ok {", "\t\tgo(a b)", "\t}"],
            &["    go(a b)", "    if ok {", "        go(a b)", "    }"],
        ),
        (
            "kept\r",
            &["\tone\r"],
            &["\ttwo\r"],
            &["    one", "    two"],
        ),
        ("kept\r", &["a\rb\r"], &["ab\r"], &["a␍b", "ab"]),
        (
            "kept",
            &["gcc a.c \\"],
            &["gcc a.c \\ "],
            &["gcc a.c \\", "gcc a.c \\␠"],
        ),
        ("kept", &["a ", "b"], &["a", "b "], &["a␠", "b", "a", "b␠"]),
        ("kept\r", &["old  \r"], &["new  \r"], &["old  ", "new␠␠"]),
        ("kept", &["\tx"], &[" x"], &["␉   x", " x"]),
        ("kept", &["\t x"], &[" \tx"], &["␉    x", " ␉   x"]),
        ("kept", &["x\t"], &["x"], &["x␉   ", "x"]),
        (
            "kept",
            &["\treturn nil, err"],
            &["\treturn nil, wrap(err)"],
            &["    return nil, err", "    return nil, wrap(err)"],
        ),
        (
            "kept",
            &["\tgone", "\t\tgone"],
            &[],
            &["    gone", "        gone"],
        ),
        (
            "kept",
            &["gcc a.c \\"],
            &["gcc -O2 a.c \\\t"],
            &["gcc a.c \\", "gcc -O2 a.c \\␉   "],
        ),
        ("echo", &[], &["#!/bin/sh\r"], &["#!/bin/sh␍"]),
        ("\tcc a.c", &[], &["    ld a.o"], &["    ld a.o"]),
        ("    ld a.o", &[], &["\tcc a.c"], &["␉   cc a.c"]),
        ("kept", &[], &["gcc a.c \\ "], &["gcc a.c \\␠"]),
        (
            "kept",
            &["gcc a.c \\ "],
            &["gcc -O2 a.c \\"],
            &["gcc a.c \\␠", "gcc -O2 a.c \\"],
        ),
        ("kept", &["gone "], &[], &["gone "]),
        (
            "\tName string   // the name",
            &["\treturn a"],
            &["\treturn b"],
            &["    return a", "    return b"],
        ),
        ("\tkept\r", &["\ta\r"], &["\tb\r"], &["    a", "    b"]),
    ];

    #[test]
    fn a_change_shows_its_blanks_where_they_could_be_missed_and_the_count_is_the_rows() {
        for (kept, removed, added, shown) in CHANGES {
            let diff = change_of(kept, removed, added);
            for lang in [Lang::Plain, Lang::Rust] {
                let rows = rich_diff_rows(&diff, lang, 60, palette());
                let lines: Vec<Line> = rows.into_iter().map(|row| row.line).collect();
                let text = plain(&lines);
                let bodies: Vec<&str> = text.iter().map(|row| &row[5..]).collect();
                let top = if kept == "\tcc a.c" {
                    "␉   cc a.c".to_owned()
                } else {
                    clean(kept.trim_end_matches('\r'))
                };
                assert_eq!(bodies[0], top, "the row that did not change");
                assert_eq!(bodies[1..], *shown, "{removed:?} to {added:?}");
            }
            let path = "f.rs".to_owned();
            let ask = Ask::Diff { path, diff };
            let card = Approval::new(1, "edit".to_owned(), ask, None, Mono(0));
            for width in 3..40 {
                whole_rows(&card, width, palette());
            }
        }
    }

    fn whole_rows(approval: &Approval, width: u16, palette: Palette) -> Vec<Line> {
        let whole = WholeView::of(approval, width, palette);
        let rows = whole.rows(0, whole.len());
        assert_eq!(
            rows.len(),
            whole.len(),
            "the count is the count of the rows"
        );
        rows
    }

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    fn command(always: bool) -> Approval {
        Approval::new(
            2,
            "shell".to_owned(),
            Ask::Command {
                command: "rm -rf target && cargo build --release".to_owned(),
                folder: Some("~/src/parser".to_owned()),
            },
            always.then(|| "this exact command".to_owned()),
            Mono(0),
        )
    }

    fn diff() -> Approval {
        Approval::new(
            3,
            "edit".to_owned(),
            Ask::Diff {
                path: "src/parse.rs".to_owned(),
                diff: "--- a/src/parse.rs\n+++ b/src/parse.rs\n@@ -12,3 +12,6 @@\n fn parse(src: &str) {\n+    if src.is_empty() {\n+        return Ok(Vec::new());\n+    }\n-    todo()\n     scan(src)\n".to_owned(),
            },
            None,
            Mono(0),
        )
    }

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::plain).collect()
    }

    const DEEP: &str = "/srv/builds/nightly/2026-12-16/4081/checkout/parser/tools/work";

    fn deep() -> Approval {
        Approval::new(
            2,
            "edit".to_owned(),
            Ask::Command {
                command: "touch notes.txt".to_owned(),
                folder: Some(DEEP.to_owned()),
            },
            Some(format!("edit writing in {DEEP}")),
            Mono(0),
        )
    }

    #[test]
    fn a_long_path_is_on_the_card_whole_over_as_many_rows_as_it_takes() {
        for width in [30, 40, 50, 66, 100] {
            let rows = approval_height(&deep(), width, palette());
            let shown = plain(&approval_rows(&deep(), rows, width, palette()));
            let flat: String = shown
                .iter()
                .map(|row| row.trim_start_matches(['│', ' ']))
                .collect();
            assert_eq!(flat.matches(DEEP).count(), 2, "{width} columns: {shown:?}");
            assert!(!flat.contains('…'), "{width} columns: {shown:?}");
        }
    }

    #[test]
    fn the_whole_view_shows_a_long_path_whole() {
        let rows: Vec<String> = whole_rows(&deep(), 66, palette())
            .iter()
            .map(Line::plain)
            .collect();
        let joined: String = rows.concat();
        assert!(
            joined.contains(DEEP) && !joined.contains('…'),
            "the whole view loses nothing: {rows:?}"
        );
    }

    #[test]
    fn a_command_card_reads_top_to_bottom() {
        assert_eq!(
            plain(&approval_rows(&command(true), 8, 70, palette())),
            [
                "╭─ Run this command?  in ~/src/parser",
                "│",
                "│  $ rm -rf target && cargo build --release",
                "│",
                "╰─ y allow once   a always allow this exact command   n reject",
            ],
            "the question and where, what would run, each choice with what it does"
        );
        assert_eq!(
            plain(&approval_rows(&command(true), 4, 70, palette())),
            [
                "╭─ Run this command?  in ~/src/parser",
                "│  $ rm -rf target && cargo build --release",
                "╰─ y allow once   a always allow this exact command   n reject",
            ],
            "the blank rows go before a word does"
        );
        assert_eq!(
            plain(&approval_rows(&command(true), 8, 44, palette())),
            [
                "╭─ Run this command?  in ~/src/parser",
                "│",
                "│  $ rm -rf target && cargo build --release",
                "│  a always allows this exact command",
                "│",
                "╰─ y allow once   a always   n reject",
            ],
            "where the choices do not fit with what always covers, it has its own row"
        );
        assert_eq!(
            plain(&approval_rows(&command(false), 8, 60, palette()))
                .last()
                .map(String::as_str),
            Some("╰─ y allow once   n reject"),
            "no always when the call offers none"
        );
    }

    #[test]
    fn an_mcp_card_that_must_cut_its_arguments_keeps_what_always_covers_and_the_floor_is_three_rows()
     {
        let at = |rows: u16| {
            plain(&approval_rows(
                &mcp(LONG_ARGUMENTS, "files"),
                rows,
                40,
                palette(),
            ))
        };
        assert_eq!(
            at(6),
            [
                "╭─ Call this MCP tool?  files · search",
                "│  $ {\"query\":\"error recovery after an",
                "│    unclosed bracket in the",
                "│  … 4 more lines · v shows all",
                "│  a always allows any call of this tool",
                "╰─ y allow once   a always   n reject",
            ],
        );
        let three = at(5);
        assert_eq!(
            three,
            [
                "╭─ Call this MCP tool?  files · search",
                "│  $ {\"query\":\"error recovery after an",
                "│  … 5 more lines · v shows all",
                "│  a always allows any call of this tool",
                "╰─ y allow once   a always   n reject",
            ],
            "the floor keeps the line and gives the arguments one row"
        );
        let two = at(4);
        assert!(
            two.iter().all(|row| !row.contains("always allows")),
            "below the floor the body keeps the room: {two:?}"
        );
        assert_eq!(
            two.len(),
            4,
            "the head, one body row, the count, the choices: {two:?}"
        );
        let whole = at(20);
        assert!(
            whole
                .iter()
                .any(|row| row == "│  a always allows any call of this tool"),
            "a card with room shows all of it: {whole:?}"
        );
    }

    #[test]
    fn a_shell_card_that_must_cut_keeps_its_body_first_as_it_always_did() {
        let long = Approval::new(
            2,
            "shell".to_owned(),
            Ask::Command {
                command:
                    "rm -rf target && cargo build --release && cargo test --workspace --all-targets"
                        .to_owned(),
                folder: Some("~/src/parser".to_owned()),
            },
            Some("this exact command".to_owned()),
            Mono(0),
        );
        let rows = plain(&approval_rows(&long, 5, 24, palette()));
        assert!(
            rows.iter().all(|row| !row.contains("always allows")),
            "the line is the exact command, which the body shows: the body keeps the room, as before: {rows:?}"
        );
    }

    #[test]
    fn the_one_row_card_cuts_a_long_name_and_never_the_tag_with_the_choices() {
        for width in [20, 24, 30, 40] {
            let row = compact(&mcp(LONG_ARGUMENTS, "files"), width, palette());
            let text = row.plain();
            assert!(
                row.width() <= width && text.ends_with(" [y/n/v]"),
                "at {width} columns the tag stays: {text:?}"
            );
        }
        assert_eq!(
            compact(&mcp(LONG_ARGUMENTS, "files"), 20, palette()).plain(),
            "? …search {… [y/n/v]",
            "the name is cut to what the tag leaves, and an MCP tool's name keeps its end, which tells it from the others"
        );
        assert_eq!(
            compact(&mcp(LONG_ARGUMENTS, "files"), 24, palette()).plain(),
            "? files · search [y/n/v]",
            "with more room the whole name stays"
        );
        assert_eq!(
            compact(&command(true), 60, palette()).plain(),
            "? shell rm -rf target && cargo build --release [y/n/v]",
            "a short name and a summary that fits are as they were"
        );
        assert_eq!(
            compact(&command(true), 20, palette()).plain(),
            "? rm -rf ta… [y/n/v]",
            "the tool gives way to the command, and the command to the tag"
        );
    }

    #[test]
    fn a_tools_long_name_gives_way_to_the_command_it_would_run() {
        let long = Approval::new(
            2,
            "a_built_in_tool_with_a_long_name".to_owned(),
            Ask::Command {
                command: "x".to_owned(),
                folder: None,
            },
            Some("this exact command".to_owned()),
            Mono(0),
        );
        assert_eq!(
            compact(&long, 20, palette()).plain(),
            "? x [y/n/v]",
            "the command is what is asked about"
        );
    }

    #[test]
    fn an_mcp_tools_name_keeps_its_end_down_to_the_last_cell() {
        let name = |room: u16| name_within("files · search", Style::DEFAULT, room).plain();
        assert_eq!(
            name(13),
            "…les · search",
            "one cell short of the whole name"
        );
        assert_eq!(name(9), "…search");
        assert_eq!(name(7), "…search", "the tool is what tells two calls apart");
        assert_eq!(name(6), "…earch");
        assert_eq!(name(2), "…h");
        assert_eq!(name(1), "…", "one cell is the ellipsis");
    }

    #[test]
    fn the_one_row_card_keeps_the_tag_down_to_the_width_the_tag_itself_needs() {
        let row = |approval: &Approval, width: u16| compact(approval, width, palette()).plain();
        let with_always = mcp(LONG_ARGUMENTS, "files");
        let without = {
            let mut approval = mcp(LONG_ARGUMENTS, "files");
            approval.always = None;
            approval
        };
        assert_eq!(
            row(&with_always, 17),
            "? …search [y/n/v]",
            "one row has no room to say what an always covers, so it offers none"
        );
        for card in [&with_always, &without] {
            assert_eq!(row(card, 11), "? … [y/n/v]");
            assert_eq!(row(card, 10), "? [y/n/v]", "the prefix and the tag");
            assert_eq!(row(card, 9), "[y/n/v]");
            assert_eq!(row(card, 7), "[y/n/v]", "the narrowest the whole tag fits");
            assert_eq!(row(card, 6), "[y/n]", "`v` goes before the answers do");
            assert_eq!(row(card, 4), "[y/…");
        }
        for width in 1..=30 {
            let line = compact(&with_always, width, palette());
            assert!(
                line.width() <= width,
                "{width} columns: the row is never wider: {:?}",
                line.plain()
            );
        }
    }

    #[test]
    fn a_diff_card_counts_its_lines_and_cuts_with_a_count() {
        let rows = plain(&approval_rows(&diff(), 20, 60, palette()));
        assert_eq!(
            rows.first().map(String::as_str),
            Some("╭─ Change this file?  src/parse.rs  +3 −1"),
            "the head names the file and the size of the change"
        );
        assert_eq!(
            rows.len(),
            10,
            "six lines of the change and a blank row on each side: {rows:?}"
        );
        let short = plain(&approval_rows(&diff(), 5, 60, palette()));
        assert_eq!(
            short,
            [
                "╭─ Change this file?  src/parse.rs  +3 −1",
                "│  12   fn parse(src: &str) {",
                "│  13 +     if src.is_empty() {",
                "│  … 4 more lines · v shows all",
                "╰─ y allow once   n reject",
            ],
            "a short screen keeps the head, line-numbered context and choices"
        );
        let mut added_only = diff();
        added_only.ask = Ask::Diff {
            path: "src/parse.rs".to_owned(),
            diff: "@@ -1,1 +1,2 @@\n a\n+b".to_owned(),
        };
        assert_eq!(
            plain(&approval_rows(&added_only, 20, 60, palette()))
                .first()
                .map(String::as_str),
            Some("╭─ Change this file?  src/parse.rs  +1"),
            "a side with no lines is left out"
        );
        let mut dashes = diff();
        dashes.ask = Ask::Diff {
            path: "src/parse.rs".to_owned(),
            diff: "--- a/src/parse.rs\n+++ b/src/parse.rs\n@@ -1,2 +1 @@\n--- a comment\n x"
                .to_owned(),
        };
        assert_eq!(
            plain(&approval_rows(&dashes, 20, 60, palette())),
            [
                "╭─ Change this file?  src/parse.rs  −1",
                "│",
                "│   1 - -- a comment",
                "│   1   x",
                "│",
                "╰─ y allow once   n reject",
            ],
            "the file header goes; a removed line that starts with dashes keeps its line number"
        );
    }

    #[test]
    fn inline_word_diff_highlights_exact_changed_tokens_and_omits_numbers_when_narrow() {
        let edit = Approval::new(
            4,
            "edit".to_owned(),
            Ask::Diff {
                path: "src/lib.rs".to_owned(),
                diff: "@@ -10,1 +10,1 @@\n-let limit = 100;\n+let limit = 250;".to_owned(),
            },
            None,
            Mono(0),
        );
        let rows = approval_rows(&edit, 10, 60, palette());
        let del_row = &rows[2];
        let add_row = &rows[3];
        assert!(
            del_row.spans().iter().any(|s| s.text() == "100"
                && s.style() == palette().on(Role::Number, Tint::DiffDelWord).bold()),
            "removed token `100` gets DiffDelWord+bold in its own colour: {del_row:?}"
        );
        assert!(
            add_row.spans().iter().any(|s| s.text() == "250"
                && s.style() == palette().on(Role::Number, Tint::DiffAddWord).bold()),
            "added token `250` gets DiffAddWord+bold: {add_row:?}"
        );
        let narrow = plain(&approval_rows(&edit, 10, 19, palette()));
        assert!(
            narrow[2] == "│  ⋮ line 10" && narrow[3].starts_with("│  -let"),
            "a screen too narrow for the numbers says where the change starts: {narrow:?}"
        );
    }

    fn long_rows_diff() -> (Approval, [String; 3]) {
        let code = |tag: &str| {
            let tail: String = (0..100u32)
                .map(|k| char::from_u32(u32::from(b'a') + (k * 7 + 3) % 26).unwrap_or('?'))
                .collect();
            format!("{tag}{tail}")
        };
        let (context, removed, added) = (code("CTX"), code("DEL"), code("ADD"));
        let diff = format!("@@ -1,2 +1,2 @@\n {context}\n-{removed}\n+{added}\n");
        let card = Approval::new(
            3,
            "edit".to_owned(),
            Ask::Diff {
                path: "src/a.rs".to_owned(),
                diff,
            },
            None,
            Mono(0),
        );
        (card, [context, removed, added])
    }

    #[test]
    fn a_diff_has_one_number_a_row_the_new_one_and_the_old_one_where_it_was_removed() {
        let card = diff_card(
            "src/a.rs",
            "@@ -8,3 +9,3 @@\n fn a() {\n-    b();\n+    c();\n }\n@@ -40,2 +40,1 @@\n-x\n y\n",
        );
        for width in [24u16, 40, 80] {
            let rows = plain(&approval_rows(&card, 14, width, palette()));
            assert_eq!(
                rows[2..9],
                [
                    "│   9   fn a() {",
                    "│   9 -     b();",
                    "│  10 +     c();",
                    "│  11   }",
                    "│   ⋮",
                    "│  40 - x",
                    "│  40   y",
                ],
                "{width} columns: no header row, and a gap where lines are left out"
            );
        }
    }

    fn diff_card(path: &str, diff: &str) -> Approval {
        Approval::new(
            3,
            "edit".to_owned(),
            Ask::Diff {
                path: path.to_owned(),
                diff: diff.to_owned(),
            },
            None,
            Mono(0),
        )
    }

    fn role_runs(line: &Line) -> Vec<(String, Style)> {
        line.spans()
            .iter()
            .map(|span| (span.text().to_owned(), span.style()))
            .collect()
    }

    #[test]
    fn a_diff_wears_the_code_s_colours_on_the_row_s_tint_and_its_sign_says_the_side() {
        let p = palette();
        let rows = rich_diff_rows(
            "@@ -1,2 +1,2 @@\n-let a = 1;\n+// gone\n fn b() {}\n",
            Lang::Rust,
            60,
            p,
        );
        let has = |row: usize, text: &str, style: Style| {
            let runs = role_runs(&rows[row].line);
            assert!(
                runs.iter()
                    .any(|(run, worn)| run.contains(text) && *worn == style),
                "row {row}: `{text}` as {style:?} in {runs:?}"
            );
        };
        has(0, "-", p.on(Role::Error, Tint::DiffDel));
        has(0, "let", p.on(Role::Keyword, Tint::DiffDel));
        has(1, "+", p.on(Role::Ok, Tint::DiffAdd));
        has(1, "// gone", p.on(Role::Comment, Tint::DiffAdd));
        has(2, "fn", p.style(Role::Keyword));
    }

    #[test]
    fn a_file_of_no_known_language_and_a_screen_without_tints_keep_one_colour_a_row() {
        let change = "@@ -1,2 +1,2 @@\n-let a = 1;\n+let b = 2;\n fn c() {}\n";
        let bare = palette().with_surfaces(false);
        for (path, p) in [
            ("notes.txt", palette()),
            ("Makefile", palette()),
            ("a.rs", bare),
        ] {
            let rows = rich_diff_rows(change, lang_of(path), 60, p);
            for (row, role) in [(0, Role::Error), (1, Role::Ok), (2, Role::Dim)] {
                for (text, style) in role_runs(&rows[row].line).into_iter().skip(1) {
                    assert_eq!(style.fg, p.style(role).fg, "{path} row {row}: {text:?}");
                }
            }
        }
    }

    #[test]
    fn a_screen_of_the_whole_view_is_the_rows_it_would_be_in_the_whole() {
        let change = "@@ -1,9 +1,9 @@\n /* a comment that is open\n-over some rows\n-and a second\n+over many more rows, one wider than a narrow screen\n+and a third\n+ends */ let a = \"text\";\n let b = 2;\n@@ -40,2 +40,2 @@\n-let c = 3;\n+let c = 4;\n";
        let card = Approval::new(
            1,
            "edit".to_owned(),
            Ask::Diff {
                path: "src/a.rs".to_owned(),
                diff: change.to_owned(),
            },
            Some("edits under src/".to_owned()),
            Mono(0),
        )
        .guarded(Some(HOOK.to_owned()));
        for width in [20, 40, 80] {
            let all = whole_rows(&card, width, palette());
            let whole = WholeView::of(&card, width, palette());
            for room in 1..=6 {
                for top in 0..all.len() {
                    let want: Vec<Line> = all.iter().skip(top).take(room).cloned().collect();
                    assert_eq!(
                        whole.rows(top, room),
                        want,
                        "{width} columns, {top}, {room}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_comment_open_on_one_side_of_a_diff_does_not_colour_the_other() {
        let p = palette();
        let rows = rich_diff_rows(
            "@@ -1,2 +1,2 @@\n-/* open\n+let a = 1;\n let b = 2;\n@@ -9,1 +9,1 @@\n let c = 3;\n",
            Lang::Rust,
            60,
            p,
        );
        for (row, style) in [
            (1, p.on(Role::Keyword, Tint::DiffAdd)),
            (2, p.style(Role::Keyword)),
            (4, p.style(Role::Keyword)),
        ] {
            let runs = role_runs(&rows[row].line);
            assert!(
                runs.iter()
                    .any(|(run, worn)| run == "let" && *worn == style),
                "row {row}: {runs:?}"
            );
        }
    }

    #[test]
    fn a_wrapped_diff_row_continues_under_the_codes_first_column_at_every_width() {
        let (card, rows_of_code) = long_rows_diff();
        for width in [20u16, 24, 40, 59, 60, 80, 100] {
            let rows = plain(&whole_rows(&card, width, palette()));
            for code in &rows_of_code {
                let tag = &code[..3];
                let first = rows
                    .iter()
                    .position(|row| row.contains(tag))
                    .unwrap_or_else(|| panic!("{width}: no row holds {tag}: {rows:?}"));
                let first_row = &rows[first];
                let col = first_row
                    .find(tag)
                    .map(|at| first_row[..at].chars().count())
                    .unwrap_or_default();
                let mut rebuilt: String = first_row.chars().skip(col).collect();
                let mut wrapped = 0;
                for row in rows[first + 1..].iter().take_while(|row| !row.is_empty()) {
                    if !row.starts_with(&" ".repeat(col)) || row.contains('⋮') {
                        break;
                    }
                    rebuilt.extend(row.chars().skip(col));
                    wrapped += 1;
                }
                assert!(
                    wrapped > 0,
                    "{width} columns: a 103-character line wraps: {rows:?}"
                );
                assert_eq!(
                    &rebuilt, code,
                    "{width} columns: the wrapped pieces start at column {col}, under the code, and lose nothing: {rows:?}"
                );
                assert!(
                    rows.iter()
                        .all(|row| display_width(row) <= whole_inner(width)),
                    "{width} columns: no row is wider than the body: {rows:?}"
                );
            }
        }
    }

    #[test]
    fn the_wrapped_part_of_a_changed_row_keeps_the_signs_column_in_the_rows_tint() {
        let (card, _) = long_rows_diff();
        let rows = whole_rows(&card, 100, palette());
        let at = rows
            .iter()
            .position(|row| row.plain().contains("ADD"))
            .expect("the added row is there");
        let next = &rows[at + 1];
        let sign_column = &next.spans()[1];
        assert_eq!(
            (sign_column.text(), sign_column.style().bg),
            ("  ", palette().tint(Tint::DiffAdd)),
            "the sign's column of a continuation is inside the band: {next:?}"
        );
        assert_eq!(
            next.spans()[0].style().bg,
            Color::Default,
            "and the gutter's columns are on no surface"
        );
    }

    #[test]
    fn the_selected_choice_is_bold_and_underlined_and_moves() {
        let mut card = command(true);
        let style_of = |card: &Approval, word: &str| {
            let row = choices_row(card, Sight::Whole, 80, palette());
            row.spans()
                .iter()
                .find(|span| span.text() == word)
                .map(crate::text::Span::style)
        };
        let selected = palette().on(Role::Text, Tint::Selected).bold().underline();
        assert_eq!(
            style_of(&card, "allow once"),
            Some(selected),
            "Enter's choice starts on allow once"
        );
        let head_arming = approval_rows(&card, 10, 80, palette())[0].spans()[0].style();
        assert_eq!(
            head_arming,
            palette().heat(5).bold(),
            "arming bracket glows hot before settling"
        );
        card.tick(Mono(ARM_MS));
        let head_armed = approval_rows(&card, 10, 80, palette())[0].spans()[0].style();
        assert_eq!(
            head_armed,
            palette().style(Role::Accent),
            "armed bracket settles to the signature ember"
        );
        let all = card.choices(Sight::Whole);
        card.step(&all, true);
        card.step(&all, true);
        card.step(&all, true);
        assert_eq!(
            card.selected,
            Decision::Reject,
            "right walks the choices and stops at the last"
        );
        assert_eq!(
            style_of(&card, "reject"),
            Some(selected),
            "the mark follows"
        );
        card.step(&all, false);
        assert_eq!(card.selected, Decision::AllowAlways, "left walks back");
    }

    #[test]
    fn a_short_screen_gets_one_row() {
        assert_eq!(
            plain(&approval_rows(&command(true), 2, 40, palette())),
            ["? shell rm -rf target && cargo … [y/n/v]"],
            "the one-row form keeps the keys"
        );
        assert!(
            approval_rows(&command(true), 0, 40, palette()).is_empty(),
            "no rows, no card"
        );
        for width in 1..80 {
            for rows in 0..10 {
                for line in approval_rows(&diff(), rows, width, palette()) {
                    assert!(line.width() <= width, "width {width}: every row fits");
                }
            }
        }
    }

    fn protected() -> Approval {
        Approval::new(
            5,
            "write".to_owned(),
            Ask::Diff {
                path: ".git/config".to_owned(),
                diff: "@@ -1 +1,2 @@\n [core]\n+\tfsmonitor = x".to_owned(),
            },
            None,
            Mono(0),
        )
        .guarded(Some("protected: .git".to_owned()))
    }

    #[test]
    fn a_protected_card_says_why_it_asks_in_its_first_body_row_and_offers_no_always() {
        for (rows, width) in [(30_u16, 100_u16), (24, 80), (12, 40), (3, 20)] {
            let lines = plain(&approval_rows(&protected(), rows, width, palette()));
            let all = lines.join("\n");
            assert!(lines.len() <= usize::from(rows), "{width}x{rows}: {all}");
            assert!(
                all.contains("protected: .git") || all.contains("protected:"),
                "{width}x{rows}: the reason is on the card, in words: {all}"
            );
            assert!(
                !all.contains("always"),
                "{width}x{rows}: a protected write offers no always: {all}"
            );
            for line in approval_rows(&protected(), rows, width, palette()) {
                assert!(line.width() <= width, "{width}x{rows}: every row fits");
            }
        }
        let lines = plain(&approval_rows(&protected(), 24, 80, palette()));
        assert_eq!(
            lines.get(2).map(|line| line.trim_start_matches(['│', ' '])),
            Some("protected: .git"),
            "the reason is the first body row, under the head: {lines:?}"
        );
        let one = plain(&approval_rows(&protected(), 2, 60, palette()));
        assert!(
            one.len() == 1
                && one[0].starts_with("? protected: .git write")
                && one[0].ends_with("[y/n/v]"),
            "the one-row form carries the reason and the two keys: {one:?}"
        );
        let ordinary = plain(&approval_rows(&diff(), 12, 60, palette())).join("\n");
        assert!(
            !ordinary.contains("protected"),
            "an ordinary card says nothing of it"
        );
    }

    fn mcp(arguments: &str, server: &str) -> Approval {
        Approval::new(
            4,
            "mcp__files__search".to_owned(),
            Ask::Mcp {
                server: server.to_owned(),
                arguments: arguments.to_owned(),
            },
            Some("any call of this tool".to_owned()),
            Mono(0),
        )
    }

    const LONG_ARGUMENTS: &str = r#"{"query":"error recovery after an unclosed bracket in the lexer","paths":["src/lexer.rs","src/parser.rs","tests/recovery.rs"],"max_results":50,"include_hidden":false}"#;

    #[test]
    fn an_mcp_card_names_the_tool_the_server_and_all_of_a_long_argument_at_80_and_40_columns() {
        for width in [80_u16, 40] {
            let rows = plain(&approval_rows(
                &mcp(LONG_ARGUMENTS, "files"),
                20,
                width,
                palette(),
            ));
            assert_eq!(
                rows.first().map(String::as_str),
                Some("╭─ Call this MCP tool?  files · search"),
                "{width} columns: who asks"
            );
            for row in &rows {
                assert!(
                    display_width(row) <= width,
                    "{width} columns: every row fits: {row:?}"
                );
            }
            let end = rows
                .iter()
                .rposition(|row| row == "│")
                .unwrap_or_else(|| panic!("{width} columns: a blank row ends the body: {rows:?}"));
            let end = end - usize::from(width == 40);
            let shown: String = rows
                .iter()
                .skip(1)
                .take(end - 1)
                .flat_map(|row| row.trim_start_matches('│').chars())
                .filter(|c| !c.is_whitespace())
                .collect();
            let wanted: String = format!("${LONG_ARGUMENTS}")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            assert_eq!(
                shown, wanted,
                "{width} columns: the whole argument is shown, none cut"
            );
            assert!(
                rows.iter().any(|row| row.contains("any call of this tool")),
                "{width} columns: the card says what an always covers: {rows:?}"
            );
            let whole: Vec<String> = whole_rows(&mcp(LONG_ARGUMENTS, "files"), width, palette())
                .iter()
                .map(Line::plain)
                .collect();
            let flat: String = whole
                .iter()
                .flat_map(|row| row.chars())
                .filter(|c| !c.is_whitespace())
                .collect();
            assert!(
                flat.contains("files·search") && flat.contains("aalwaysallowsanycallofthistool"),
                "{width} columns: the whole view names the one tool of the one server an always covers: {whole:?}"
            );
            assert_eq!(
                rows.last().map(String::as_str),
                Some(if width == 40 {
                    "╰─ y allow once   a always   n reject"
                } else {
                    "╰─ y allow once   a always allow any call of this tool   n reject"
                })
            );
        }
    }

    #[test]
    fn nothing_a_server_or_a_model_wrote_reaches_the_terminal_as_itself_on_an_mcp_card() {
        let hostile =
            "{\"q\":\"\u{1b}[2J\u{7}\u{9b}31m\u{202e}\u{1b}]52;c;AAAA\u{7}\",\"t\":\"a\tb\"}";
        let card = Approval::new(
            5,
            "mcp__ev\u{1b}il__x".to_owned(),
            Ask::Mcp {
                server: "ev\u{1b}il".to_owned(),
                arguments: hostile.to_owned(),
            },
            Some("any call of this tool".to_owned()),
            Mono(0),
        );
        for width in [80_u16, 40] {
            let rows = plain(&approval_rows(&card, 20, width, palette()));
            for row in &rows {
                assert!(
                    !row.chars().any(crate::width::is_terminal_hazard),
                    "{width} columns: a control character or an override reached the card as itself: {row:?}"
                );
            }
            let text = rows.join("");
            assert!(
                text.contains('\u{241b}')
                    && text.contains('\u{2407}')
                    && text.contains(r"\u{9b}")
                    && text.contains(r"\u{202e}"),
                "{width} columns: each is shown as its visible symbol or its number: {text:?}"
            );
        }
    }

    const HOOK: &str = "hook `release-guard` asks: this repository is public, so an issue made here is read by everyone; say yes only when the text names no customer and no host";

    const STOPS: &str = "stops the model's jobs first, except kept ones";

    const CHANGE: &str = "@@ -12,2 +12,4 @@\n fn parse(src: &str) {\n+    if src.is_empty() { // …\n+        return Ok(Vec::with_capacity(src.len() / 4 + 16));\n+    }\n-    todo()\n";

    fn kinds() -> Vec<Approval> {
        let called = |tool: &str, arguments: &str| {
            let server = tool.split("__").nth(1).unwrap_or("").to_owned();
            let arguments = arguments.to_owned();
            (tool.to_owned(), Ask::Mcp { server, arguments })
        };
        let run = |command: &str, folder: Option<&str>| {
            let (command, folder) = (command.to_owned(), folder.map(str::to_owned));
            ("shell".to_owned(), Ask::Command { command, folder })
        };
        let change = |path: &str| {
            let (path, diff) = (path.to_owned(), CHANGE.to_owned());
            ("edit".to_owned(), Ask::Diff { path, diff })
        };
        let other = |summary: &str| {
            let summary = summary.to_owned();
            ("fetch".to_owned(), Ask::Other { summary })
        };
        let issue = r#"{"owner":"acme","title":"error recovery after an unclosed bracket…","body":"The lexer stops at the first one."}"#;
        let word = "x".repeat(140);
        let asks = [
            called("mcp__github__create_issue", issue),
            called("mcp__files__stat", "{}"),
            called(
                "mcp__문서__찾기",
                "{\"말\":\"닫히지 않은 괄호 다음의 오류 복구\"}",
            ),
            run("echo \"Loading…\"", None),
            run("echo \"Loading…\"", Some("~/src/parser")),
            run("touch notes.txt && touch other-notes.txt", Some(DEEP)),
            run(
                "cargo build --release && cargo test --workspace\ncargo doc",
                Some(DEEP),
            ),
            run("\n \n\ncargo test --workspace", None),
            run("\n\t\n  {\n  rm -rf target\n}", Some("~/src/parser")),
            run("\n\n\n", Some("~/src/parser")),
            run("", None),
            run(
                "한글로 된 아주 긴 명령을 실행합니다 그리고 또 실행합니다",
                Some("/작업/폴더/문서"),
            ),
            run(&word, None),
            run(&format!("sh {word}"), Some(DEEP)),
            run("ls", None),
            change("crates/parser/src/lexer/recovery.rs"),
            change("문서/한글/아주-긴-이름의-파일.md"),
            change(&format!("{DEEP}/…/mod.rs")),
            change(" "),
            other("https://example.com/reference/grammar.html"),
            other("…"),
            other("\n"),
            other(&format!(
                "change {DEEP}/mod.rs · no diff: the file is over 1024 KiB"
            )),
            run(
                "python3 ~/src/parser/tools/release/publish.py",
                Some("~/src/parser"),
            ),
            run("\u{200b}\u{200d}\n\u{200b}", Some("~/src/parser")),
            run(
                "rm -rf \"Client  A\" \"Client   B\"  &&  ls",
                Some("~/Client  A"),
            ),
            run("printf 'a\tb' > notes\t1\n\tcp  notes\t1  /srv/www", None),
            run("rm -rf notes \nls old  ", None),
            change("crates/Client  A/src\t/lexer/recovery.rs "),
            change("crates/\u{1b}[31m/\u{7}\u{8}\u{b}src/lexer/recovery.rs"),
            change(&format!("crates/{}/recovery.rs", "\u{7}".repeat(60))),
            run(
                "rm -rf \"Client\u{a0}A\" no\u{200b}tes",
                Some("~/Client\u{a0}A"),
            ),
            change("crates/Client\u{a0}A/le\u{200b}xer\u{3000}/recovery.rs"),
        ];
        let grants = [
            None,
            Some("this exact command".to_owned()),
            Some("any page of example.com …".to_owned()),
            Some(ANY_CALL.to_owned()),
            Some(format!("edit writing in {DEEP}")),
            Some(format!("any use of {word}")),
            Some("한글로 된 폴더에 쓰기 /작업/폴더/문서".to_owned()),
        ];
        let guards = [
            None,
            Some("protected: .git".to_owned()),
            Some(HOOK.to_owned()),
            Some("이 명령은 작업 폴더 밖의 파일을 지우므로 먼저 확인해 주세요".to_owned()),
            Some(STOPS.to_owned()),
            Some(format!("{STOPS} · {HOOK}")),
        ];
        let mut out = Vec::new();
        for (tool, ask) in asks {
            for always in &grants {
                for guard in &guards {
                    let at = u64::try_from(out.len()).expect("small");
                    let card =
                        Approval::new(at, tool.clone(), ask.clone(), always.clone(), Mono(0));
                    out.push(card.guarded(guard.clone()));
                }
            }
        }
        out
    }

    fn told(text: &str) -> String {
        clean(&exact_lines(text))
            .chars()
            .filter(|c| !c.is_whitespace() && !('\u{2400}'..='\u{243f}').contains(c))
            .collect()
    }

    fn start_of(text: &str) -> String {
        let text = told(text);
        prefix_within(&text, NAME_MIN + 1).to_owned()
    }

    fn end_of(text: &str) -> String {
        let text = told(text);
        suffix_within(&text, NAME_MIN - 1).to_owned()
    }

    struct Seen {
        size: String,
        all: String,
        rows: Vec<String>,
        flat: String,
        inside: Vec<String>,
        offers_always: bool,
        offers_whole: bool,
    }

    fn seen(card: &Approval, rows: u16, width: u16) -> Seen {
        let (drawn, sight) = if rows < 3 {
            (approval_rows(card, rows, width, palette()), Sight::Partial)
        } else {
            let drawn = super::card(card, rows, width, palette());
            (drawn.rows, drawn.sight)
        };
        let shown = plain(&drawn);
        assert!(
            shown.len() <= usize::from(rows) && shown.iter().all(|row| display_width(row) <= width),
            "{width}x{rows}, {card:?}: it fits: {shown:?}"
        );
        let text: Vec<String> = shown
            .iter()
            .map(|row| row.trim_start_matches(['│', '╭', '╰', '─']).to_owned())
            .collect();
        let is_hint = |row: &String| {
            let row = row.trim();
            row == "v" || row == "… v all" || row.ends_with("v all") || row.ends_with("v shows all")
        };
        let inside = if rows < 3 {
            &[]
        } else {
            &text[1..text.len() - 1]
        };
        Seen {
            offers_always: sight == Sight::Whole,
            offers_whole: text.iter().any(is_hint) || shown.iter().any(|row| row.ends_with("/v]")),
            flat: text.iter().map(|row| told(row)).collect(),
            inside: inside
                .iter()
                .filter(|row| !row.trim().is_empty())
                .cloned()
                .collect(),
            all: shown.join("\n"),
            rows: shown,
            size: format!("{width}x{rows}, kind {}", card.id),
        }
    }

    fn subject_of(card: &Approval) -> String {
        match &card.ask {
            Ask::Mcp { .. } => place_words(card).unwrap_or_default(),
            Ask::Command { command, .. } => command.clone(),
            Ask::Diff { path, .. } => path.clone(),
            Ask::Other { summary } => summary.clone(),
        }
    }

    fn names_subject(card: &Approval, seen: &Seen) -> bool {
        let subject = subject_of(card);
        let named = match &card.ask {
            Ask::Mcp { .. } | Ask::Diff { .. } => {
                let end = end_of(&subject);
                let least = NAME_MIN - if seen.inside.is_empty() { 2 } else { 1 };
                seen.flat.contains(suffix_within(&end, least))
            }
            Ask::Command { .. } | Ask::Other { .. } => {
                let least = NAME_MIN - if seen.inside.is_empty() { 3 } else { 1 };
                seen.flat
                    .contains(prefix_within(&start_of(&subject), least))
                    || seen
                        .all
                        .contains(prefix_within(&on_one_line(&subject), NAME_MIN - 1))
            }
        };
        named && !told(&subject).is_empty()
    }

    // WHY: read as a person reads the rows: a row that stops short ended at one space, and nothing else is known.
    fn is_read_from(rows: &[String], width: u16, text: &str) -> bool {
        let signs = |text: &str| text.replace('\u{2420}', " ").replace('\u{2409}', "\t");
        let mut rows = rows.iter().map(|row| row.trim_end()).peekable();
        text.split('\n').all(|line| {
            let line = line
                .replace('\u{a0}', r"\u{a0}")
                .replace('\u{200b}', r"\u{200b}")
                .replace('\u{200d}', r"\u{200d}")
                .replace('\u{3000}', r"\u{3000}");
            let line = clean(&line.replace('\t', "\u{2409}")).replace('\u{2409}', "\t");
            let indent = line.len() - line.trim_start_matches(' ').len();
            let hangs = indent + usize::from(HANG_MIN_ROOM) <= usize::from(width);
            let mut read = String::new();
            while let Some(row) = rows.next() {
                let row = if read.is_empty() || !hangs {
                    row
                } else {
                    row.get(indent..).unwrap_or("")
                };
                read.push_str(&signs(row));
                if read == line {
                    return true;
                }
                let pad = if hangs { indent } else { 0 };
                let next = rows.peek().and_then(|next| next.get(pad..)).unwrap_or("");
                let here = display_width(row)
                    + if read.len() == row.len() {
                        0
                    } else {
                        u16::try_from(pad).unwrap()
                    };
                let left = width.saturating_sub(here);
                let is_sign = row.ends_with('\u{2420}') || next.starts_with('\u{2420}');
                let is_wide = next
                    .chars()
                    .next()
                    .is_some_and(|c| display_width(&c.to_string()) > 1);
                if !is_sign && (left > 1 || left == 1 && !is_wide) {
                    read.push(' ');
                }
            }
            false
        })
    }

    fn is_spelled_out(card: &Approval, shown: &[String], lead: usize, room: u16) -> bool {
        let after = |row: &String, cells: usize| row.chars().skip(cells).collect::<String>();
        let starts = |text: &str, cells: usize| {
            (0..shown.len()).any(|at| {
                let rows: Vec<String> = shown[at..].iter().map(|row| after(row, cells)).collect();
                is_read_from(&rows, room, text)
            })
        };
        match &card.ask {
            Ask::Command { command, .. } => starts(command::body(command), lead + 2),
            Ask::Diff { path, .. } => {
                let name = clean(&exact(path));
                shown.iter().any(|row| row.contains(&name)) || starts(path, lead)
            }
            Ask::Mcp { .. } | Ask::Other { .. } => true,
        }
    }

    fn is_told_whole(card: &Approval, flat: &str) -> bool {
        let has = |text: &str| flat.contains(&told(text));
        let asked = match &card.ask {
            Ask::Command { folder, .. } => folder.as_ref().is_none_or(|folder| has(folder)),
            Ask::Mcp { arguments, .. } => {
                card.always.as_deref() == Some(ANY_CALL) || has(arguments)
            }
            Ask::Diff { .. } | Ask::Other { .. } => true,
        };
        asked
            && !told(&subject_of(card)).is_empty()
            && has(&subject_of(card))
            && card.guard.as_ref().is_none_or(|guard| has(guard))
            && card.always.as_ref().is_none_or(|always| has(always))
    }

    fn holds_all(card: &Approval, seen: &Seen) -> bool {
        let has = |text: &str| seen.flat.contains(&told(text));
        let asked = match &card.ask {
            Ask::Mcp { arguments, .. } => has(arguments),
            Ask::Command { command, folder } => {
                !command.trim_start_matches([' ', '\t']).starts_with('\n')
                    && folder.as_ref().is_none_or(|folder| has(folder))
            }
            Ask::Diff { diff, .. } => diff.lines().skip(1).all(|line| has(&line[1..])),
            Ask::Other { .. } => true,
        };
        asked
            && has(&subject_of(card))
            && card.guard.as_ref().is_none_or(|guard| has(guard))
            && card
                .always
                .as_ref()
                .is_none_or(|always| has(always) && seen.offers_always)
    }

    struct ToSay {
        body: usize,
        blank: usize,
        covers: usize,
        covers_in_choice: bool,
    }

    fn to_say(card: &Approval, width: u16) -> ToSay {
        let body = body(card, width, palette());
        let is_blank = |row: &&BodyRow| row.hung.line.plain().trim().is_empty();
        let covers = Covers::of(card, width, palette());
        ToSay {
            blank: body.rows(0, body.len()).iter().filter(is_blank).count(),
            body: body.len(),
            covers: covers.len(),
            covers_in_choice: matches!(covers, Covers::InChoice),
        }
    }

    // WHY: every size up to 46 columns, where a row more or less decides, and then one in nine.
    #[test]
    fn a_card_of_any_size_names_what_it_asks_about_and_hides_nothing_silently() {
        let kinds = kinds();
        std::thread::scope(|scope| {
            for part in kinds.chunks(kinds.len().div_ceil(8)) {
                scope.spawn(move || {
                    for card in part {
                        for width in (1_u16..=46).chain((47..=100).step_by(9)) {
                            let say = to_say(card, width);
                            for rows in 1_u16..=12 {
                                let seen = seen(card, rows, width);
                                offers_an_always_only_beside_its_subject_and_what_it_covers(
                                    card, width, rows, &seen,
                                );
                                offers_the_whole_view_when_it_leaves_anything_out(
                                    card, width, rows, &seen,
                                );
                                draws_each_row_or_counts_it(width, rows, &say, &seen);
                            }
                        }
                    }
                });
            }
        });
    }

    fn offers_an_always_only_beside_its_subject_and_what_it_covers(
        card: &Approval,
        width: u16,
        rows: u16,
        seen: &Seen,
    ) {
        assert!(
            !seen.offers_always
                || is_told_whole(card, &seen.flat)
                    && is_spelled_out(card, &seen.rows, 3, card_inner(width)),
            "an always for what is not all shown: {}\n{}",
            seen.size,
            seen.all
        );
        let starts_blank =
            matches!(&card.ask, Ask::Command { command, .. } if command.starts_with('\n'));
        assert!(!(seen.offers_always && starts_blank), "{}", seen.size);
        let has_warnings = card
            .guard
            .as_ref()
            .is_none_or(|guard| seen.flat.contains(&told(guard)));
        assert!(
            rows < 3
                || width < 28
                || has_warnings
                || seen.flat.contains("warning·v")
                || seen.flat.contains("…vall"),
            "a warning is left out without a word: {}\n{}",
            seen.size,
            seen.all
        );
        let choices = seen.all.lines().last().unwrap_or("").to_owned();
        assert!(
            seen.offers_always || (rows < 3 || !choices.contains(" a ")) && !choices.contains("/a"),
            "an always is drawn and not taken: {}\n{}",
            seen.size,
            seen.all
        );
        let is_blank = blank_subject(card).is_some();
        assert!(
            width < 28
                || names_subject(card, seen)
                || is_blank && (rows < 3 || seen.all.contains("bl")),
            "{width}x{rows} does not say what it asks about: {}\n{}",
            seen.size,
            seen.all
        );
    }

    fn offers_the_whole_view_when_it_leaves_anything_out(
        card: &Approval,
        width: u16,
        rows: u16,
        seen: &Seen,
    ) {
        let fits = if rows < 3 {
            width >= 7
        } else {
            width > BODY_LEAD
        };
        assert!(
            !fits || seen.offers_whole || holds_all(card, seen),
            "`v` is not offered: {}\n{}",
            seen.size,
            seen.all
        );
    }

    fn draws_each_row_or_counts_it(width: u16, rows: u16, say: &ToSay, seen: &Seen) {
        if rows < 3 || width <= BODY_LEAD {
            return;
        }
        let covers = if seen.offers_always && say.covers_in_choice {
            0
        } else {
            say.covers
        };
        let total = say.body + covers;
        let Some(hint) = seen
            .inside
            .iter()
            .find(|row| row.trim().starts_with("… ") && row.contains(" more"))
        else {
            let hints = ["v", "v all", "v shows all"];
            let drawn = seen
                .inside
                .iter()
                .filter(|row| !hints.contains(&row.trim()))
                .count();
            let counts = seen
                .inside
                .iter()
                .any(|row| row.ends_with("… v all") || row.ends_with("… a warning · v all"));
            let missing = if seen.offers_always { 0 } else { covers };
            assert!(
                counts || width < 28 || drawn + say.blank + missing >= total || rows == 3,
                "{drawn} of {total} rows and no count: {}\n{}",
                seen.size,
                seen.all
            );
            return;
        };
        let more: usize = hint
            .trim_start_matches(['…', ' '])
            .split(' ')
            .next()
            .and_then(|count| count.parse().ok())
            .unwrap_or(0);
        assert_eq!(
            more + seen.inside.len() - 1,
            total,
            "a row is neither drawn nor counted: {}\n{}",
            seen.size,
            seen.all
        );
    }

    #[test]
    fn the_whole_view_offers_an_always_only_while_all_it_rests_on_is_in_view() {
        let kinds = kinds();
        let is_whole_somewhere = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for part in kinds.chunks(kinds.len().div_ceil(8)) {
                let count = &is_whole_somewhere;
                scope.spawn(move || {
                    for card in part {
                        for (width, rows) in [20, 40, 80]
                            .into_iter()
                            .flat_map(|width| [1_u16, 3, 5, 9, 40].map(move |rows| (width, rows)))
                        {
                            let max = whole_max_top(card, width, rows, palette());
                            let offers = (0..=max)
                                .filter(|top| whole_view_offers(card, (width, rows), *top))
                                .count();
                            count.fetch_add(offers, std::sync::atomic::Ordering::Relaxed);
                            assert!(
                                rows < 40
                                    || width < 40
                                    || offers > 0
                                    || card.always.is_none()
                                    || blank_subject(card).is_some(),
                                "{width}x{rows}, {card:?}: never offered"
                            );
                        }
                    }
                });
            }
        });
        assert!(is_whole_somewhere.into_inner() > 1000);
    }

    fn whole_view_offers(card: &Approval, (width, rows): (u16, u16), top: usize) -> bool {
        let mut buf = Buffer::new(width, rows);
        draw_whole(card, top, &mut buf, palette());
        let shown: Vec<String> = (0..rows).map(|y| buf.row_text(y)).collect();
        let choices = shown.last().map_or("", String::as_str);
        let drawn = choices.contains(" a ") || choices.trim_end().ends_with(" a");
        let offers = card.always.is_some()
            && whole_sight(card, top, (width, rows), palette()) == Sight::Whole;
        let flat: String = shown.iter().map(|row| told(row)).collect();
        assert!(
            !drawn || offers,
            "{width}x{rows} at {top}: drawn and not taken: {shown:?}"
        );
        assert!(
            !offers
                || is_told_whole(card, &flat)
                    && is_spelled_out(
                        card,
                        &shown,
                        2,
                        whole_inner(width).saturating_sub(match card.ask {
                            Ask::Command { .. } => COMMAND_MARK_CELLS,
                            Ask::Mcp { .. } | Ask::Diff { .. } | Ask::Other { .. } => 0,
                        }),
                    ),
            "{width}x{rows} at {top}: an always for what is not in view: {shown:?}"
        );
        offers
    }

    #[test]
    fn a_path_that_cannot_be_previewed_is_named_and_not_the_word_before_it() {
        let card = Approval::new(
            2,
            "edit".to_owned(),
            Ask::Other {
                summary: format!("change {DEEP}/mod.rs · no diff: the file is over 1024 KiB"),
            },
            Some("edit writing in ~/src".to_owned()),
            Mono(0),
        );
        for rows in 4..=12 {
            let shown = plain(&approval_rows(&card, rows, 40, palette())).join("\n");
            assert!(
                shown.contains(&format!("change {}", &DEEP[..10])),
                "{rows}:\n{shown}"
            );
        }
    }

    #[test]
    fn a_command_cut_anywhere_offers_no_always() {
        let card = shell("python3 ~/src/parser/tools/release/publish.py", None);
        for rows in 1..=12 {
            let shown = plain(&approval_rows(&card, rows, 40, palette()));
            let flat: String = shown
                .iter()
                .map(|row| told(row.trim_start_matches('│')))
                .collect();
            let offers = sight_of(&card, rows, 40, palette()) == Sight::Whole;
            assert!(
                !offers || flat.contains("python3~/src/parser/tools/release/publish.py"),
                "{shown:?}"
            );
        }
        assert!(sight_of(&card, 12, 40, palette()) == Sight::Whole);
    }

    #[test]
    fn a_card_with_the_rows_it_asks_for_leaves_out_none() {
        for card in kinds() {
            for width in 1_u16..=100 {
                let rows = approval_height(&card, width, palette()).max(3);
                let seen = seen(&card, rows, width);
                assert!(
                    !seen.all.contains(" more line"),
                    "{}\n{}",
                    seen.size,
                    seen.all
                );
                assert!(
                    width < 40
                        || seen.offers_always
                        || card.always.is_none()
                        || blank_subject(&card).is_some()
                        || card.ask.summary().starts_with('\n'),
                    "{}\n{}",
                    seen.size,
                    seen.all
                );
            }
        }
    }

    #[test]
    fn a_hooks_long_reason_leaves_the_tool_and_its_arguments_on_the_card() {
        let card = Approval::new(
            9,
            "mcp__github__create_issue".to_owned(),
            Ask::Mcp {
                server: "github".to_owned(),
                arguments: r#"{"owner":"acme","repo":"parser","title":"error recovery after an unclosed bracket","body":"The lexer stops at the first one."}"#.to_owned(),
            },
            Some("any call of this tool".to_owned()),
            Mono(0),
        )
        .guarded(Some(HOOK.to_owned()));
        let rows = plain(&approval_rows(&card, 8, 40, palette()));
        assert_eq!(rows[0], "╭─ Call github · create_issue?");
        assert!(rows[1].starts_with("│  hook `release-guard`"), "{rows:?}");
        assert!(rows[5].ends_with("host"), "the whole reason: {rows:?}");
        assert!(
            rows.iter()
                .any(|row| row.ends_with("more lines · v shows all")),
            "{rows:?}"
        );
    }

    #[test]
    fn a_line_longer_than_four_kibibytes_has_no_mark_on_its_changed_word() {
        for (cells, marks) in [(40, true), (COLOURED_LINE_MAX + 1, false)] {
            let front = "a ".repeat(cells / 2);
            let diff = format!("@@ -1,1 +1,1 @@\n-{front}old\n+{front}new");
            let rows = rich_diff_rows(&diff, Lang::Plain, 60, palette());
            let word = palette().tint(Tint::DiffDelWord);
            let is_marked = rows
                .iter()
                .any(|row| row.line.spans().iter().any(|span| span.style().bg == word));
            assert_eq!(is_marked, marks, "{cells}");
        }
    }

    #[test]
    fn the_mark_of_a_file_with_no_last_newline_has_no_number_and_takes_none() {
        let change = "@@ -1,2 +1,2 @@\n a\n-let z = 1;\n\\ No newline at end of file\n+let z = 2;\n\\ No newline at end of file\n";
        let p = palette();
        let rows = rich_diff_rows(change, Lang::Rust, 60, p);
        let lines: Vec<Line> = rows.into_iter().map(|row| row.line).collect();
        assert_eq!(
            plain(&lines),
            [
                " 1   a",
                " 2 - let z = 1;",
                "     \\ No newline at end of file",
                " 2 + let z = 2;",
                "     \\ No newline at end of file",
            ]
        );
        for (row, word) in [(1, Tint::DiffDelWord), (3, Tint::DiffAddWord)] {
            assert!(
                lines[row]
                    .spans()
                    .iter()
                    .any(|span| span.style().bg == p.tint(word)),
                "row {row}: the changed word is still marked"
            );
        }
        assert!(
            [2, 4]
                .iter()
                .all(|row| lines[*row]
                    .spans()
                    .iter()
                    .all(|span| span.text().trim().is_empty()
                        || span.style().fg == p.style(Role::Dim).fg)),
            "the mark is no code"
        );
    }

    // WHY: a changed letter of several characters was drawn in two parts and counted as one, and the end of the change
    // could not be scrolled to.
    #[test]
    fn a_change_counts_the_rows_it_draws_and_its_end_can_be_reached() {
        let letters = [
            "x",
            "ab_9",
            " ",
            "한",
            "é",
            "e\u{301}",
            "\u{301}",
            "👍",
            "👍🏻",
            "👍🏽",
            "👩\u{200d}👩\u{200d}👧",
            "🇰🇷",
            "🇰",
            "☺\u{fe0f}",
            "\u{200d}",
            "\t",
            "\u{202e}",
            "\u{1b}",
            "\u{1100}\u{1161}",
            "\"",
            "// ",
            "0x1F",
        ];
        let mut seed = 7_usize;
        let mut pick = |of: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % of
        };
        let p = palette();
        for case in 0..1_500 {
            let shared: String = (0..pick(40))
                .map(|_| letters[pick(letters.len())])
                .collect();
            let ends: String = (0..pick(4)).map(|_| letters[pick(letters.len())]).collect();
            let shared = shared.repeat(if case % 60 == 0 { 400 } else { 1 });
            let mut line = || {
                let own: String = (0..pick(3)).map(|_| letters[pick(letters.len())]).collect();
                format!("{shared}{own}{ends}")
            };
            let (old, new) = (line(), line());
            let change = format!(
                "@@ -1,2 +1,2 @@\n {shared}\n-{old}\n+{new}\n\\ No newline at end of file\n"
            );
            let lang = [Lang::Plain, Lang::Rust, Lang::Json][case % 3];
            let widths = [1 + pick(12), 13 + pick(30), 43 + pick(60)];
            for width in widths.map(|width| u16::try_from(width).expect("small")) {
                let rows = DiffRows::new(&change, lang, width, p);
                let drawn: Vec<usize> = rows
                    .rows(0, rows.len(), None)
                    .iter()
                    .map(|row| wrap_cells(&row.line, &row.hang, width).len())
                    .collect();
                let counted: Vec<usize> = rows.heights(width).collect();
                assert_eq!(counted, drawn, "{width} columns: {change:?}");
            }
        }
    }

    #[test]
    fn the_whole_view_scrolls_to_the_end_of_a_change_in_an_emoji() {
        let head = format!("// {}+", "x".repeat(68));
        let diff = format!("@@ -1,1 +1,2 @@\n-{head}👍🏻\n+{head}👍🏽\n+the end\n");
        for width in 20..=100 {
            let ask = Ask::Diff {
                path: "a.rs".to_owned(),
                diff: diff.clone(),
            };
            let card = Approval::new(2, "edit".to_owned(), ask, None, Mono(0));
            let mut buf = Buffer::new(width, 6);
            draw_whole(
                &card,
                whole_max_top(&card, width, 6, palette()),
                &mut buf,
                palette(),
            );
            let shown = (0..6)
                .map(|y| buf.row_text(y))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(shown.contains("the end"), "{width} columns:\n{shown}");
        }
    }

    #[test]
    fn a_cut_change_in_the_transcript_points_at_no_place_that_does_not_hold_it() {
        let change = format!("~ +20 -0 +13\n@@ -1,0 +1,20 @@\n{}", "+x\n".repeat(7));
        let (_, rows) = transcript_diff_rows(&change, Lang::Plain, 0, 60, palette());
        assert_eq!(
            rows.last().map(Line::plain).as_deref(),
            Some("  … 13 more lines not shown")
        );
    }

    #[test]
    fn a_change_one_line_over_the_bound_is_shown_whole() {
        let rows_of = |count: usize| {
            let change = format!("@@ -1,0 +1,{count} @@\n{}", "+x\n".repeat(count));
            let (_, rows) = transcript_diff_rows(&change, Lang::Plain, 0, 60, palette());
            let last = rows.last().map(Line::plain).unwrap_or_default();
            (rows.len(), last)
        };
        let (rows, last) = rows_of(TRANSCRIPT_DIFF_MAX_ROWS + 1);
        assert_eq!(rows, TRANSCRIPT_DIFF_MAX_ROWS + 1);
        assert!(!last.contains("not shown"), "{last}");
        let (rows, last) = rows_of(TRANSCRIPT_DIFF_MAX_ROWS + 2);
        assert_eq!(rows, TRANSCRIPT_DIFF_MAX_ROWS + 1);
        assert_eq!(last, "  … 2 more lines not shown");
    }

    fn shell(text: &str, folder: Option<&str>) -> Approval {
        Approval::new(
            2,
            "shell".to_owned(),
            Ask::Command {
                command: text.to_owned(),
                folder: folder.map(str::to_owned),
            },
            Some("this exact command".to_owned()),
            Mono(0),
        )
    }

    #[test]
    fn an_ellipsis_in_a_command_is_no_cut_and_the_command_stays_on_a_full_card() {
        for (width, rows) in (20..=100).flat_map(|width| (3..=7).map(move |rows| (width, rows))) {
            let card = shell("echo \"Loading…\"", Some("~/src/parser"));
            let shown = plain(&approval_rows(&card, rows, width, palette())).join("\n");
            assert!(shown.contains("echo \"Load"), "{width}x{rows}:\n{shown}");
        }
    }

    #[test]
    fn a_full_card_that_offers_an_always_says_what_it_covers() {
        let mut card = deep();
        card.ask = Ask::Command {
            command: "touch notes.txt && touch other-notes.txt".to_owned(),
            folder: Some(DEEP.to_owned()),
        };
        for rows in 3..=12 {
            let shown = plain(&approval_rows(&card, rows, 40, palette()));
            let offers = sight_of(&card, rows, 40, palette()) == Sight::Whole;
            assert!(
                !offers || shown.iter().any(|row| row.contains("a always allows")),
                "{rows} rows: {shown:?}"
            );
        }
    }

    #[test]
    fn a_command_is_named_by_its_first_line_that_is_not_blank() {
        let late = shell("\n \n\ncargo test --workspace", None);
        for rows in 3..=12 {
            let shown = plain(&approval_rows(&late, rows, 60, palette())).join("\n");
            assert!(shown.contains("cargo test"), "{rows} rows:\n{shown}");
        }
        for blank in ["", "\n\n", " \n\t\n ", "\u{200b}\u{200d}\n\u{200b}"] {
            for rows in 1..=12 {
                let card = shell(blank, None);
                let shown = plain(&approval_rows(&card, rows, 60, palette())).join("\n");
                assert!(shown.contains("a blank command"), "{rows} rows:\n{shown}");
                assert_eq!(
                    sight_of(&card, rows, 60, palette()),
                    Sight::Partial,
                    "{rows} rows: no always for it"
                );
            }
        }
    }
}
