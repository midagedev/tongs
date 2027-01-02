use std::borrow::Cow;
use std::ops::Range;

use crate::buffer::Buffer;
use crate::command;
use crate::event::{Ask, Mono};
use crate::highlight::{HlState, Lang, highlight_line};
use crate::mcp_call::shown_name;
use crate::msg::{Decision, Key, KeyCode};
use crate::sessions::{hints, put_pair};
use crate::style::{Color, Palette, Role, Style, Tint};
use crate::text::{Line, first_fitting};
use crate::width::{
    clean, clean_cow, display_width, fit_ending_path, prefix_within, suffix_within, wrap_words,
};

pub(crate) const ARM_MS: u64 = 400;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sight {
    Named,
    Unnamed,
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
            | KeyCode::Esc => return self.card_key(view, key, at, whole_sight(rows)),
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
        if self.always.is_some() && sight == Sight::Named {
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
        format!("{} {}", self.tool, clean(self.ask.summary()))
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

fn diff_lines(diff: &str) -> impl Iterator<Item = &str> {
    let mut in_hunk = false;
    diff.lines().filter(move |line| {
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

fn inline_changed_spans(a: &str, b: &str) -> Option<((usize, usize), (usize, usize))> {
    let min_len = a.len().min(b.len());
    let max_len = a.len().max(b.len());
    if max_len == 0 {
        return None;
    }
    let mut pre = 0usize;
    for ((ia, ca), (_, cb)) in a.char_indices().zip(b.char_indices()) {
        if ca != cb {
            break;
        }
        pre = ia + ca.len_utf8();
    }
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
    let a_tail = a.get(pre..).unwrap_or("");
    let b_tail = b.get(pre..).unwrap_or("");
    let mut suf = 0usize;
    let mut back_a = a_tail.chars().rev();
    let mut back_b = b_tail.chars().rev();
    while let (Some(ca), Some(cb)) = (back_a.next(), back_b.next()) {
        if ca != cb {
            break;
        }
        suf += ca.len_utf8();
    }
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

fn parse_diff_items(diff: &str) -> (Vec<DiffItem<'_>>, u32) {
    let mut items = Vec::new();
    let mut lines: Option<(u32, u32)> = None;
    let mut max_num = 0u32;
    for raw in diff_lines(diff) {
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
            body: clean_cow(body),
        });
    }
    (items, max_num)
}

// PIN(2027-01-02): design value read off the snapshots. The number column takes 3 cells (two digits and a space), so a
// 20-column card keeps 12 of code beside it. Where it does not fit, the row between two parts says the line instead.
const DIFF_CODE_MIN_COLS: u16 = 14;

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
    let omitted = total
        .saturating_sub(TRANSCRIPT_DIFF_MAX_ROWS)
        .saturating_add(extra_more);
    let prefix = " ".repeat(usize::from(pad));
    let mut out =
        Vec::with_capacity(total.min(TRANSCRIPT_DIFF_MAX_ROWS) + usize::from(omitted > 0));
    for hung in all.rows(0, TRANSCRIPT_DIFF_MAX_ROWS) {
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
        if self.lang == Lang::Plain {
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
        for (run, role) in self.runs(side, body, state) {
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
        let (old, new) = inline_changed_spans(body(old)?, body(new)?)?;
        Some(if is_old { old } else { new })
    }

    // WHY: a diff may have thousands of rows and the card is drawn many times a second: only the rows that show are built,
    // and the highlighter's state runs from the top as far as the last of them.
    fn rows(&self, from: usize, count: usize) -> Vec<Hung> {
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
                if display_width(body).saturating_add(plain.code_from()) <= width {
                    return 1;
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

fn head_start(approval: &Approval, palette: Palette) -> Line {
    Line::styled("╭─ ", bracket(approval.arm, palette))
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
        Ask::Mcp { .. } | Ask::Diff { .. } => named_forms(approval, palette)
            .iter()
            .any(|form| form.width() <= room),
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
        Ask::Diff { path, .. } => Some(("Change ", clean(path))),
        Ask::Command { .. } | Ask::Other { .. } => None,
    }
}

fn head(approval: &Approval, room: u16, body: BodyShown, palette: Palette) -> (Line, Sight) {
    let sight = |named: bool| if named { Sight::Named } else { Sight::Unnamed };
    if let Some((verb, name)) = subject(approval) {
        let forms = named_forms(approval, palette);
        if let Some(form) = forms.into_iter().find(|form| form.width() <= room) {
            return (form, Sight::Named);
        }
        let name_room = room.saturating_sub(display_width(verb) + 2);
        if holds(&name, name_room) {
            let cut = format!("…{}", suffix_within(&name, name_room));
            return (short_head(verb, &cut, palette), Sight::Named);
        }
        let end = format!("…{}", suffix_within(&name, room.saturating_sub(1)));
        let bare = Line::styled(&end, palette.style(Role::Code)).truncated(room);
        return (bare, sight(holds(&name, room.saturating_sub(1))));
    }
    let what = clean(
        command::body(approval.ask.summary())
            .split('\n')
            .next()
            .unwrap_or(""),
    );
    match body {
        BodyShown::Some => {
            let question = head_words(
                approval,
                place_of(approval, room.saturating_add(BODY_LEAD), palette),
                palette,
            );
            let under = room.saturating_sub(COMMAND_MARK_CELLS);
            (question.truncated(room), sight(holds(&what, under)))
        }
        BodyShown::None => {
            let code = palette.style(Role::Code);
            let verb = match &approval.ask {
                Ask::Other { .. } => format!("Allow {} ", clean(&approval.tool)),
                Ask::Command { .. } | Ask::Mcp { .. } | Ask::Diff { .. } => "Run ".to_owned(),
            };
            let verb = if holds(&what, room.saturating_sub(display_width(&verb))) {
                verb
            } else {
                String::new()
            };
            let mut line = Line::styled(&verb, palette.style(Role::Text).bold());
            line.push_text(&what, code);
            let named = holds(&what, room.saturating_sub(display_width(&verb)));
            (line.truncated(room), sight(named))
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
            .map(|folder| format!("in {}", clean(folder))),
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
        line.push_text(&clean(path), palette.style(Role::Code));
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
    let code = palette.style(Role::Code);
    command::body(text)
        .split('\n')
        .flat_map(|line| {
            let cleaned = clean(line);
            let words = cleaned.trim_start_matches(' ');
            let indent = u16::try_from(cleaned.len() - words.len()).unwrap_or(u16::MAX);
            let hang = if indent.saturating_add(HANG_MIN_ROOM) <= inner {
                indent
            } else {
                0
            };
            let pad = " ".repeat(usize::from(hang));
            wrap_words(words, inner - hang)
                .into_iter()
                .map(move |part| Line::styled(&format!("{pad}{part}"), code))
                .collect::<Vec<_>>()
        })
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

fn folder_row(approval: &Approval, place: Place, inner: u16, palette: Palette) -> Option<Line> {
    let words = place_words(approval)?;
    let dim = palette.style(Role::Dim);
    let mut line = Line::styled("  ", dim);
    // WHY: the whole view wraps what the card cuts, and a card that cuts a path keeps its tail, at a `/`.
    let shown = match place {
        Place::Head => return None,
        Place::Row => fit_ending_path(&words, inner.saturating_sub(line.width())),
        Place::Whole => words,
    };
    line.push_text(&shown, dim);
    Some(line)
}

fn called_rows(approval: &Approval, place: Place, inner: u16, palette: Palette) -> Vec<Line> {
    let words = match place {
        Place::Head => None,
        Place::Row | Place::Whole => place_words(approval),
    };
    words
        .iter()
        .flat_map(|words| wrap_words(words, inner))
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

struct Body<'a> {
    guards: usize,
    lead: Vec<Hung>,
    diff: Option<DiffRows<'a>>,
}

impl Body<'_> {
    fn len(&self) -> usize {
        self.lead.len() + self.diff.as_ref().map_or(0, DiffRows::len)
    }

    fn rows(&self, from: usize, count: usize) -> Vec<Line> {
        let lead = self.lead.iter().skip(from).take(count);
        let mut out: Vec<Line> = lead.map(|row| row.line.clone()).collect();
        if let Some(diff) = &self.diff {
            let skipped = from.saturating_sub(self.lead.len());
            let rest = diff.rows(skipped, count - out.len());
            out.extend(rest.into_iter().map(|row| row.line));
        }
        out
    }
}

fn body(approval: &Approval, cols: u16, inner: u16, palette: Palette) -> Body<'_> {
    hung_body(
        approval,
        cols,
        (inner, inner),
        place_of(approval, cols, palette),
        palette,
    )
}

fn hung_body(
    approval: &Approval,
    cols: u16,
    (inner, command_inner): (u16, u16),
    place: Place,
    palette: Palette,
) -> Body<'_> {
    let mut changes = None;
    let flush = |rows: Vec<Line>| rows.into_iter().map(Hung::flush).collect::<Vec<_>>();
    let mut rows = flush(guard_rows(approval, inner, palette));
    let guards = rows.len();
    match &approval.ask {
        Ask::Command { command, .. } => {
            rows.extend(flush(command_rows(command, command_inner, palette)));
            rows.extend(folder_row(approval, place, command_inner, palette).map(Hung::flush));
        }
        Ask::Mcp { arguments, .. } => {
            rows.extend(flush(called_rows(approval, place, inner, palette)));
            rows.extend(flush(command_rows(arguments, command_inner, palette)));
        }
        Ask::Diff { path, diff } => {
            let named = match place {
                Place::Head => true,
                Place::Row => false,
                Place::Whole => display_width(path).saturating_add(WHOLE_TITLE_TAKES) <= cols,
            };
            if !named {
                let code = palette.style(Role::Code);
                rows.extend(
                    wrap_words(&clean(path), inner)
                        .iter()
                        .map(|part| Hung::flush(Line::styled(part, code))),
                );
            }
            changes = Some(DiffRows::new(diff, lang_of(path), inner, palette));
        }
        Ask::Other { summary } => {
            for part in wrap_words(&clean(summary), inner) {
                rows.push(Hung::flush(Line::styled(&part, palette.style(Role::Code))));
            }
        }
    }
    Body {
        guards,
        lead: rows,
        diff: changes,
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
    let row = choices_words(approval, Sight::Named, AlwaysSaid::InChoice, palette);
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
                Cow::Owned(format!("{word} allow {}", clean(always)))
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

const HANG_MIN_ROOM: u16 = 4;
const COMMAND_MARK_CELLS: u16 = 2;

fn wrap_cells(line: &Line, hang: &Line, width: u16) -> Vec<Line> {
    let mut out = vec![Line::new()];
    if width == 0 {
        return vec![line.clone()];
    }
    let hang = if hang.width().saturating_add(HANG_MIN_ROOM) <= width {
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
            let mut piece = prefix_within(rest, room);
            if piece.is_empty() {
                if room < cap {
                    out.push(hang.clone());
                    cap = later;
                    room = later;
                    continue;
                }
                piece = rest
                    .char_indices()
                    .nth(1)
                    .map_or(rest, |(end, _)| &rest[..end]);
            }
            if let Some(row) = out.last_mut() {
                row.push_known(piece.to_owned(), span.style());
            }
            room = room.saturating_sub(display_width(piece));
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
}

impl WholeView<'_> {
    fn of(approval: &Approval, width: u16, palette: Palette) -> WholeView<'_> {
        let inner = whole_inner(width);
        let rooms = (inner, inner.saturating_sub(COMMAND_MARK_CELLS));
        let body = hung_body(approval, width, rooms, Place::Whole, palette);
        let lead = body.lead.iter();
        WholeView {
            lead: lead
                .flat_map(|row| wrap_cells(&row.line, &row.hang, inner))
                .collect(),
            heights: body
                .diff
                .as_ref()
                .map_or_else(Vec::new, |diff| diff.heights(inner).collect()),
            diff: body.diff,
            always: approval.always.iter().fold(Vec::new(), |mut rows, always| {
                rows.push(Line::new());
                let line = always_line(always, None, palette);
                rows.extend(wrap_cells(&line, &Line::new(), inner));
                rows
            }),
            inner,
        }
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
            let drawn = diff.rows(first, room - out.len() + 1);
            let wrapped = drawn
                .iter()
                .flat_map(|row| wrap_cells(&row.line, &row.hang, self.inner));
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
}

// WHY: the card's body rows start under `│  `.
const BODY_LEAD: u16 = 3;

// WHY: in the card the row is cut to the width and a path in it keeps its tail (`…/work`); the whole view wraps it whole.
fn always_line(always: &str, room: Option<u16>, palette: Palette) -> Line {
    let mut line = Line::styled("a", palette.style(Role::Hot));
    line.push_text(" always allows ", palette.style(Role::Dim));
    let words = clean(always);
    let words = match room {
        Some(room) => fit_ending_path(&words, room.saturating_sub(line.width())),
        None => words,
    };
    line.push_text(&words, palette.style(Role::Dim));
    line
}

fn whole_frame(rows: u16) -> (u16, usize) {
    let top = if rows >= 6 { 2 } else { 1 };
    (top, usize::from(rows.saturating_sub(top + 1)))
}

// WHY: with no row under its title the whole view names nothing it can be held to.
fn whole_sight(rows: u16) -> Sight {
    if whole_frame(rows).1 > 0 {
        Sight::Named
    } else {
        Sight::Unnamed
    }
}

const TITLE_MIN: u16 = 24;
// WHY: `Change `, `?` and the keys at the right stand beside the path in the title.
const WHOLE_TITLE_TAKES: u16 = 28;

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
    let choices = choices_within(approval, whole_sight(h), AlwaysSaid::Above, w, palette);
    if h == 1 {
        buf.put_line(0, 0, &choices.truncated(w), w);
        return;
    }
    let keys = hints(&[("↑↓", "scroll"), ("esc", "back")], palette);
    let beside = w.saturating_sub(keys.width() + 2);
    let words = if beside >= TITLE_MIN {
        head(approval, beside, BodyShown::Some, palette).0
    } else {
        head(approval, w, BodyShown::Some, palette).0
    };
    let mut title = Line::styled("tongs", palette.style(Role::Accent).bold());
    title.push_text(" · ", palette.style(Role::Faint));
    title.append(&words);
    let title = if title.width() + keys.width() + 2 <= w {
        title
    } else {
        words
    };
    put_pair(buf, 0, &title, Some(&keys));
    let whole = WholeView::of(approval, w, palette);
    let total = whole.len();
    let (list_top, room) = whole_frame(h);
    let top = top.min(total.saturating_sub(room));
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

const ALWAYS_FIRST_ROOM: usize = 3;
const BLANK_ROWS: usize = 2;

fn above(approval: &Approval, width: u16, palette: Palette) -> Option<&String> {
    match always_said(approval, width, palette) {
        AlwaysSaid::InChoice => None,
        AlwaysSaid::Above | AlwaysSaid::Short | AlwaysSaid::Keys => approval.always.as_ref(),
    }
}

struct CardRows {
    head: Line,
    body: Vec<Line>,
    always: Option<Line>,
    sight: Sight,
    hint: Option<Line>,
    spaced: bool,
}

fn hint_form(lead: &str, tail: &str, palette: Palette) -> Line {
    let mut line = Line::styled(lead, palette.style(Role::Dim));
    line.push_text("v", palette.style(Role::Hot));
    line.push_text(tail, palette.style(Role::Dim));
    line
}

fn cut_row(more: usize, width: u16, palette: Palette) -> Line {
    let unit = if more == 1 { "line" } else { "lines" };
    let mut full = Line::styled(&format!("… {more} more {unit}"), palette.style(Role::Dim));
    full.push_text(" · ", palette.style(Role::Faint));
    full.append(&hint_form("", " shows all", palette));
    first_fitting(
        [
            full,
            hint_form("… ", " all", palette),
            hint_form("", " all", palette),
        ],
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

fn card_rows(approval: &Approval, rows: u16, width: u16, palette: Palette) -> CardRows {
    let inner = card_inner(width);
    let body = body(approval, width, inner, palette);
    let always = above(approval, width, palette)
        .map(|always| always_line(always, Some(width.saturating_sub(BODY_LEAD)), palette));
    let room = usize::from(rows - 2);
    let guards = body.guards;
    let asks = body.len() - guards;
    let all = body.len() + usize::from(always.is_some());
    let head_room = width.saturating_sub(BODY_LEAD);
    if all <= room {
        let (head, sight) = head(approval, head_room, BodyShown::Some, palette);
        let elided = |line: &Line| line.width() > head_room || line.plain().contains('…');
        let body = body.rows(0, all);
        let hint = (body.iter().chain(&always).any(elided)).then(|| {
            first_fitting(
                [
                    hint_form("", " shows all", palette),
                    hint_form("", " all", palette),
                ],
                head_room,
            )
        });
        return CardRows {
            head,
            body,
            always: always.filter(|_| sight == Sight::Named),
            sight,
            hint,
            spaced: all + BLANK_ROWS <= room,
        };
    }
    let always_first = matches!(approval.ask, Ask::Mcp { .. }) && room >= ALWAYS_FIRST_ROOM;
    let always = always.filter(|_| always_first);
    let left = room - 1 - usize::from(always.is_some());
    let least = usize::from(left >= 2 || guards == 0).min(left);
    let guards_kept = guards.min(left - least);
    let asks_kept = asks.min(left - guards_kept);
    let more = all - guards_kept - asks_kept - usize::from(always.is_some());
    let reason = body.rows(0, usize::from(left == 0 && guards > 0)).pop();
    let asked = body.rows(guards, asks_kept);
    let mut body = body.rows(0, guards_kept);
    if guards_kept < guards
        && let Some(last) = guards_kept.checked_sub(1).and_then(|at| body.get_mut(at))
    {
        last.push_text("…", palette.style(Role::Warn));
    }
    body.extend(asked);
    body.push(match reason {
        Some(reason) => reason_and_hint(&reason, head_room, palette),
        None => cut_row(more, head_room, palette),
    });
    let shown = if asks_kept > 0 {
        BodyShown::Some
    } else {
        BodyShown::None
    };
    let (head, sight) = head(approval, head_room, shown, palette);
    CardRows {
        head,
        body,
        always: always.filter(|_| sight == Sight::Named),
        sight,
        hint: None,
        spaced: false,
    }
}

fn sight_of(approval: &Approval, rows: u16, width: u16, palette: Palette) -> Sight {
    match rows {
        0 => Sight::Unnamed,
        1 | 2 => compact(approval, width, palette).1,
        rows => card_rows(approval, rows, width, palette).sight,
    }
}

pub(crate) fn approval_rows(
    approval: &Approval,
    rows: u16,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    if rows < 3 {
        return if rows == 0 {
            Vec::new()
        } else {
            vec![approval_compact(approval, width, palette)]
        };
    }
    let card = card_rows(approval, rows, width, palette);
    let blank = || Line::styled("│", bracket(approval.arm, palette));
    let mut head = head_start(approval, palette);
    head.append(&card.head);
    let mut out = vec![head.truncated(width)];
    if card.spaced {
        out.push(blank());
    }
    out.extend(
        card.body
            .iter()
            .chain(&card.always)
            .map(|row| body_row(approval.arm, row, width, palette)),
    );
    if card.spaced {
        out.push(blank());
    }
    let mut choices = choices_row(approval, card.sight, width, palette);
    if let Some(hint) = card.hint {
        let beside = choices.width() + 3 + hint.width();
        if beside <= width {
            choices.push_text("   ", Style::DEFAULT);
            choices.append(&hint);
        } else {
            let row = body_row(approval.arm, &hint, width, palette);
            let full = out.len() + 1 >= usize::from(rows);
            match out.last_mut() {
                Some(last) if card.spaced || full => *last = row,
                _ => out.push(row),
            }
        }
    }
    out.push(choices);
    out
}

pub(crate) fn approval_height(approval: &Approval, width: u16, palette: Palette) -> u16 {
    let body = body(approval, width, card_inner(width), palette).len()
        + usize::from(above(approval, width, palette).is_some());
    u16::try_from(body + BLANK_ROWS + 2).unwrap_or(u16::MAX)
}

pub(crate) fn approval_compact(approval: &Approval, width: u16, palette: Palette) -> Line {
    compact(approval, width, palette).0
}

const ASKS: &str = "? ";

fn compact(approval: &Approval, width: u16, palette: Palette) -> (Line, Sight) {
    let hot = palette.style(Role::Hot);
    let lead = || Line::styled(ASKS, palette.style(Role::Warn));
    let tags = match approval.always {
        Some(_) => [("[y/a/n/v]", Sight::Named), ("[y/n/v]", Sight::Unnamed)],
        None => [("[y/n/v]", Sight::Named), ("[y/n/v]", Sight::Unnamed)],
    };
    for (tag, sight) in tags {
        let Some(room) = width.checked_sub(display_width(ASKS) + display_width(tag) + 1) else {
            continue;
        };
        let (words, seen) = compact_words(approval, room, palette);
        if seen == sight || sight == Sight::Unnamed {
            let mut line = lead();
            line.append(&words);
            if !words.is_empty() {
                line.push_text(" ", hot);
            }
            line.push_text(tag, hot);
            return (line, sight);
        }
    }
    let tag = first_fitting(
        ["[y/n/v]", "[y/n]"].map(|tag| Line::styled(tag, hot)),
        width,
    );
    (tag, Sight::Unnamed)
}

fn compact_words(approval: &Approval, room: u16, palette: Palette) -> (Line, Sight) {
    let text = palette.style(Role::Text);
    let code = palette.style(Role::Code);
    let subject = match subject(approval) {
        Some((_, name)) => name,
        None => clean(approval.ask.summary()),
    };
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
    let named = if left >= least {
        Sight::Named
    } else {
        Sight::Unnamed
    };
    match &approval.ask {
        Ask::Mcp { arguments, .. } => {
            line.append(&name_within(&subject, text, left));
            let left = room.saturating_sub(line.width());
            if left > 1 && !arguments.is_empty() {
                line.push_text(" ", text);
                line.append(&Line::styled(&clean(arguments), code).truncated(left - 1));
            }
        }
        Ask::Diff { .. } => line.append(&name_within(&subject, code, left)),
        Ask::Command { .. } | Ask::Other { .. } => {
            line.append(&Line::styled(&subject, code).truncated(left));
        }
    }
    (line, named)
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
        DiffRows::new(diff, lang, inner, palette).rows(0, usize::MAX)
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

    // WHY: red against the card that cut both rows with `…` inside a name (`…/nightly/2026-1…`, `…/checkout/par…`).
    #[test]
    fn a_card_cuts_a_long_path_at_a_folder_and_keeps_its_tail() {
        let rows = plain(&approval_rows(&deep(), 8, 66, palette()));
        assert_eq!(
            rows,
            [
                "╭─ Run this command with edit?",
                "│",
                "│  $ touch notes.txt",
                "│    in …/nightly/2026-12-16/4081/checkout/parser/tools/work",
                "│  a always allows edit writing in …/checkout/parser/tools/work",
                "│",
                "╰─ y allow once   a always   n reject   v shows all",
            ],
            "the folder is what a person judges: the tail that fits stays whole folders, cut at a `/`"
        );
        for width in [30, 40, 50, 66, 100] {
            for row in plain(&approval_rows(&deep(), 8, width, palette())) {
                assert!(
                    display_width(&row) <= width,
                    "{width} columns: {row:?} fits"
                );
            }
        }
        for width in [50, 66, 100] {
            let rows = plain(&approval_rows(&deep(), 8, width, palette()));
            for row in rows.iter().filter(|row| row.contains(" in ")) {
                assert!(
                    row.ends_with("/work")
                        && row
                            .split_once("in …")
                            .is_none_or(|(_, tail)| tail.starts_with('/')),
                    "{width} columns: the path ends at its folder and a cut is at a `/`: {row:?}"
                );
            }
        }
    }

    #[test]
    fn the_always_row_never_shows_the_end_of_a_name_where_the_last_folder_does_not_fit() {
        for width in 20..=100 {
            let rows = plain(&approval_rows(&deep(), 8, width, palette()));
            for row in rows.iter().filter(|row| row.contains("a always allows")) {
                if let Some((_, path)) = row.split_once("writing in ") {
                    assert!(
                        path == "…" || path.starts_with("…/") || path == DEEP,
                        "{width} columns: the grant's path is whole, cut at a `/`, or `…`: {row:?}"
                    );
                }
            }
        }
        let rows = plain(&approval_rows(&deep(), 8, 40, palette()));
        assert!(
            rows.iter()
                .any(|row| row == "│  a always allows edit writing in …"),
            "{rows:?}"
        );
    }

    #[test]
    fn the_whole_view_shows_the_path_whole_where_the_card_cuts_it() {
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
            let row = approval_compact(&mcp(LONG_ARGUMENTS, "files"), width, palette());
            let text = row.plain();
            assert!(
                row.width() <= width && text.ends_with(" [y/a/n/v]"),
                "at {width} columns the tag stays: {text:?}"
            );
        }
        assert_eq!(
            approval_compact(&mcp(LONG_ARGUMENTS, "files"), 20, palette()).plain(),
            "? …search [y/a/n/v]",
            "the name is cut to what the tag leaves, and an MCP tool's name keeps its end, which tells it from the others"
        );
        assert_eq!(
            approval_compact(&mcp(LONG_ARGUMENTS, "files"), 24, palette()).plain(),
            "? …es · search [y/a/n/v]",
            "with more room more of the end stays"
        );
        assert_eq!(
            approval_compact(&command(true), 60, palette()).plain(),
            "? shell rm -rf target && cargo build --release [y/a/n/v]",
            "a short name and a summary that fits are as they were"
        );
        assert_eq!(
            approval_compact(&command(true), 20, palette()).plain(),
            "? rm -rf … [y/a/n/v]",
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
            approval_compact(&long, 20, palette()).plain(),
            "? x [y/a/n/v]",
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
        let row =
            |approval: &Approval, width: u16| approval_compact(approval, width, palette()).plain();
        let with_always = mcp(LONG_ARGUMENTS, "files");
        let without = {
            let mut approval = mcp(LONG_ARGUMENTS, "files");
            approval.always = None;
            approval
        };
        assert_eq!(
            row(&with_always, 18),
            "? …earch [y/a/n/v]",
            "the narrowest that names the tool, so the narrowest with an always"
        );
        assert_eq!(
            row(&with_always, 17),
            "? …search [y/n/v]",
            "no always for a name cut shorter than that"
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
            let line = approval_compact(&with_always, width, palette());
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
            let row = choices_row(card, Sight::Named, 80, palette());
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
        let all = card.choices(Sight::Named);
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
            ["? shell rm -rf target && carg… [y/a/n/v]"],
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
                text.contains('\u{241b}') && text.contains('\u{2407}') && text.contains('\u{fffd}'),
                "{width} columns: each is shown as its visible symbol or the replacement character: {text:?}"
            );
        }
    }

    const HOOK: &str = "hook `release-guard` asks: this repository is public, so an issue made here is read by everyone; say yes only when the text names no customer and no host";

    fn kinds() -> Vec<(Approval, &'static str)> {
        let of = |tool: &str, ask: Ask, always: Option<&str>| {
            Approval::new(9, tool.to_owned(), ask, always.map(str::to_owned), Mono(0))
        };
        let issue = || {
            Ask::Mcp {
            server: "github".to_owned(),
            arguments: r#"{"owner":"acme","repo":"parser","title":"error recovery after an unclosed bracket","body":"The lexer stops at the first one."}"#.to_owned(),
        }
        };
        let long = || Ask::Command {
            command:
                "cargo build --release && cargo test --workspace --all-targets\ncargo doc --no-deps"
                    .to_owned(),
            folder: Some(DEEP.to_owned()),
        };
        let change = || {
            Ask::Diff {
            path: "crates/parser/src/lexer/recovery.rs".to_owned(),
            diff: "@@ -12,2 +12,4 @@\n fn parse(src: &str) {\n+    if src.is_empty() {\n+        return Ok(Vec::with_capacity(src.len() / 4 + 16));\n+    }\n-    todo()\n".to_owned(),
        }
        };
        let page = || Ask::Other {
            summary: "https://example.com/reference/grammar.html".to_owned(),
        };
        let tool = Some("any call of this tool");
        let same = Some("this exact command");
        let hooked = |card: Approval| card.guarded(Some(HOOK.to_owned()));
        vec![
            (of("mcp__github__create_issue", issue(), tool), "issue"),
            (
                hooked(of("mcp__github__create_issue", issue(), tool)),
                "issue",
            ),
            (of("shell", long(), same), "cargo"),
            (hooked(of("shell", long(), None)), "cargo"),
            (of("edit", change(), None), "ry.rs"),
            (hooked(of("edit", change(), None)), "ry.rs"),
            (
                of("fetch", page(), Some("any page of example.com")),
                "https",
            ),
            (hooked(of("fetch", page(), None)), "https"),
        ]
    }

    #[test]
    fn a_card_of_any_size_says_what_it_asks_about_or_offers_no_always() {
        for (card, about) in kinds() {
            for width in 1_u16..=100 {
                for rows in 1_u16..=24 {
                    let shown = plain(&approval_rows(&card, rows, width, palette())).join("\n");
                    let says = shown.contains(about);
                    let always = shown.contains("/a") || shown.contains(" a al");
                    assert!(
                        says || !always,
                        "{width}x{rows}: an always for what the card does not name:\n{shown}"
                    );
                    assert!(
                        says || width < 28,
                        "{width}x{rows}: the card does not say what it asks about:\n{shown}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_card_that_cuts_anything_offers_the_whole_view() {
        for (card, _) in kinds() {
            for width in 20_u16..=100 {
                for rows in 1_u16..=24 {
                    let shown = plain(&approval_rows(&card, rows, width, palette())).join("\n");
                    let offers = shown.contains("v shows all")
                        || shown.contains("v all")
                        || shown.contains("/v]");
                    assert!(
                        offers || (rows > 2 && !shown.contains('…')),
                        "{width}x{rows}: something is cut and `v` is not offered:\n{shown}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_hooks_long_reason_leaves_the_tool_and_its_arguments_on_the_card() {
        let (card, _) = kinds().remove(1);
        let rows = plain(&approval_rows(&card, 8, 40, palette()));
        assert_eq!(rows[0], "╭─ Call github · create_issue?");
        assert!(rows[1].starts_with("│  hook `release-guard`"), "{rows:?}");
        assert!(
            rows.iter().any(|row| row.starts_with("│  $ {\"owner\"")),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|row| row.ends_with("more lines · v shows all")),
            "{rows:?}"
        );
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

    #[test]
    fn a_cut_change_in_the_transcript_points_at_no_place_that_does_not_hold_it() {
        let change = format!("~ +20 -0 +13\n@@ -1,0 +1,20 @@\n{}", "+x\n".repeat(7));
        let (_, rows) = transcript_diff_rows(&change, Lang::Plain, 0, 60, palette());
        assert_eq!(
            rows.last().map(Line::plain).as_deref(),
            Some("  … 13 more lines not shown")
        );
    }
}
