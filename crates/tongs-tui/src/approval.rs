use crate::buffer::Buffer;
use crate::command;
use crate::event::{Ask, Mono};
use crate::msg::{Decision, Key, KeyCode};
use crate::sessions::{hints, put_pair};
use crate::style::{Palette, Role, Style, Tint};
use crate::text::Line;
use crate::width::{
    clean, display_width, fit_ending_path, prefix_within, suffix_within, wrap_words,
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
        palette: Palette,
    ) -> Response {
        let top = match view {
            CardView::Inline => return self.card_key(view, key, at),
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
            | KeyCode::Esc => return self.card_key(view, key, at),
        };
        *top = scrolled.min(max);
        Response::Kept
    }

    fn card_key(&mut self, view: &mut CardView, key: Key, at: Mono) -> Response {
        match key.code {
            KeyCode::Char('c') if key.mods.ctrl => Response::Stop,
            KeyCode::Char(_) if key.mods.ctrl || key.mods.alt => Response::Kept,
            KeyCode::Char('y' | 'Y') => self.once_armed(Decision::AllowOnce, at),
            KeyCode::Char('a' | 'A') if self.always.is_some() => {
                self.once_armed(Decision::AllowAlways, at)
            }
            KeyCode::Char('n' | 'N') => self.once_armed(Decision::Reject, at),
            KeyCode::Enter => self.once_armed(self.selected, at),
            KeyCode::Esc => Response::Decided(Decision::Reject),
            KeyCode::Char('v' | 'V') => {
                *view = CardView::Whole { top: 0 };
                Response::Kept
            }
            KeyCode::Left => {
                self.step(false);
                Response::Kept
            }
            KeyCode::Right | KeyCode::Tab => {
                self.step(true);
                Response::Kept
            }
            KeyCode::Char(_)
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

    pub(crate) fn choices(&self) -> Vec<Decision> {
        let mut out = vec![Decision::AllowOnce];
        if self.always.is_some() {
            out.push(Decision::AllowAlways);
        }
        out.push(Decision::Reject);
        out
    }

    pub(crate) fn step(&mut self, right: bool) {
        let choices = self.choices();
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

enum DiffItem {
    Hunk(String),
    Context {
        old: Option<u32>,
        new: Option<u32>,
        body: String,
    },
    Del {
        old: Option<u32>,
        body: String,
    },
    Add {
        new: Option<u32>,
        body: String,
    },
}

fn parse_diff_items(diff: &str) -> (Vec<DiffItem>, u32, bool) {
    let mut items = Vec::new();
    let mut old_line: Option<u32> = None;
    let mut new_line: Option<u32> = None;
    let mut max_num = 0u32;
    let mut has_hunks = false;
    for raw in diff_lines(diff) {
        if raw.starts_with("@@") {
            if let Some((o, n)) = parse_hunk_header(raw) {
                old_line = Some(o);
                new_line = Some(n);
                has_hunks = true;
            }
            items.push(DiffItem::Hunk(clean(raw)));
        } else if let Some(rest) = raw.strip_prefix('-') {
            let num = old_line;
            if let Some(n) = &mut old_line {
                max_num = max_num.max(*n);
                *n = n.saturating_add(1);
            }
            items.push(DiffItem::Del {
                old: num,
                body: clean(rest),
            });
        } else if let Some(rest) = raw.strip_prefix('+') {
            let num = new_line;
            if let Some(n) = &mut new_line {
                max_num = max_num.max(*n);
                *n = n.saturating_add(1);
            }
            items.push(DiffItem::Add {
                new: num,
                body: clean(rest),
            });
        } else {
            let o = old_line;
            let n = new_line;
            if let Some(val) = &mut old_line {
                max_num = max_num.max(*val);
                *val = val.saturating_add(1);
            }
            if let Some(val) = &mut new_line {
                max_num = max_num.max(*val);
                *val = val.saturating_add(1);
            }
            items.push(DiffItem::Context {
                old: o,
                new: n,
                body: clean(raw),
            });
        }
    }
    (items, max_num, has_hunks)
}

// PIN(2026-12-13): design value read off the snapshots. The gutter is 8 columns (two numbers of two digits, a bar and the
// space after it). At 40 columns (`approval_diff_40x12`) it left a row 27 visible characters of code where the same row
// without it holds 35, so `Result<Vec<I…` became `Resu…`, and a wrapped row lost its alignment (`approval_whole_40x12`). It
// trades the line numbers on a narrow screen, where the hunk header (`@@ -12,6 +12,9 @@`) still gives where each change
// starts, for those 8 columns of code on every row.
const DIFF_GUTTER_MIN_COLS: u16 = 60;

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
    indent: u16,
    width: u16,
    palette: Palette,
) -> (Option<String>, Vec<Line>) {
    let (size, diff, extra_more) = parse_change_payload(change);
    let pad = indent.saturating_add(2);
    let inner = width.saturating_sub(pad).max(1);
    let all = rich_diff_rows(diff, width, inner, palette);
    let total = all.len();
    let omitted = total
        .saturating_sub(TRANSCRIPT_DIFF_MAX_ROWS)
        .saturating_add(extra_more);
    let prefix = " ".repeat(usize::from(pad));
    let mut out =
        Vec::with_capacity(total.min(TRANSCRIPT_DIFF_MAX_ROWS) + usize::from(omitted > 0));
    for hung in all.into_iter().take(TRANSCRIPT_DIFF_MAX_ROWS) {
        let mut line = Line::styled(&prefix, Style::DEFAULT);
        line.append(&hung.line);
        out.push(line.truncated(width).with_fill_color(hung.line.fill()));
    }
    if omitted > 0 {
        let noun = if omitted == 1 { "line" } else { "lines" };
        let mut cut = Line::styled(&prefix, Style::DEFAULT);
        cut.push_text(
            &format!("… {omitted} more {noun} · ctrl-x shows the call"),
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

    fn diff(line: Line, gutter: u16, tint: Option<Tint>, palette: Palette) -> Self {
        let mut hang = Line::new();
        hang.push_known(" ".repeat(usize::from(gutter)), Style::DEFAULT);
        hang.push_known(
            " ".to_owned(),
            tint.map_or(Style::DEFAULT, |tint| palette.surface_style(tint)),
        );
        Self { line, hang }
    }
}

fn push_diff_body(
    line: &mut Line,
    sign: &str,
    body: &str,
    role: Role,
    tints: (Tint, Tint),
    changed: Option<(usize, usize)>,
    palette: Palette,
) {
    let base = palette.on(role, tints.0);
    line.push_known(sign.to_owned(), base);
    if let Some((start, end)) = changed {
        if let Some(pre) = body.get(..start)
            && !pre.is_empty()
        {
            line.push_known(pre.to_owned(), base);
        }
        if let Some(mid) = body.get(start..end)
            && !mid.is_empty()
        {
            line.push_known(mid.to_owned(), palette.on(role, tints.1).bold());
        }
        if let Some(suf) = body.get(end..)
            && !suf.is_empty()
        {
            line.push_known(suf.to_owned(), base);
        }
    } else if !body.is_empty() {
        line.push_known(body.to_owned(), base);
    }
}

fn push_diff_gutter(
    line: &mut Line,
    old: Option<u32>,
    new: Option<u32>,
    digits: usize,
    palette: Palette,
) {
    let o_txt = old.map_or_else(|| " ".repeat(digits), |v| format!("{v:>digits$}"));
    let n_txt = new.map_or_else(|| " ".repeat(digits), |v| format!("{v:>digits$}"));
    line.push_known(format!("{o_txt} {n_txt}"), palette.style(Role::Dim));
    line.push_known(" │".to_owned(), palette.style(Role::Faint));
}

fn push_change_block(
    dels: &[DiffItem],
    adds: &[DiffItem],
    digits: Option<usize>,
    palette: Palette,
    out: &mut Vec<Hung>,
) {
    let gutter = gutter_cols(digits);
    let pairs = dels.len().min(adds.len());
    let mut del_spans = vec![None; dels.len()];
    let mut add_spans = vec![None; adds.len()];
    for p in 0..pairs {
        if let (Some(DiffItem::Del { body: old_b, .. }), Some(DiffItem::Add { body: new_b, .. })) =
            (dels.get(p), adds.get(p))
            && let Some((ds, as_)) = inline_changed_spans(old_b, new_b)
        {
            if let Some(slot) = del_spans.get_mut(p) {
                *slot = Some(ds);
            }
            if let Some(slot) = add_spans.get_mut(p) {
                *slot = Some(as_);
            }
        }
    }
    let (del_sign, add_sign) = if digits.is_some() {
        (" -", " +")
    } else {
        ("-", "+")
    };
    for (offset, item) in dels.iter().enumerate() {
        if let DiffItem::Del { old, body } = item {
            let mut line = Line::new();
            if let Some(d) = digits {
                push_diff_gutter(&mut line, *old, None, d, palette);
            }
            push_diff_body(
                &mut line,
                del_sign,
                body,
                Role::Error,
                (Tint::DiffDel, Tint::DiffDelWord),
                del_spans.get(offset).copied().flatten(),
                palette,
            );
            out.push(Hung::diff(
                line.with_row_tint(Tint::DiffDel, palette),
                gutter,
                Some(Tint::DiffDel),
                palette,
            ));
        }
    }
    for (offset, item) in adds.iter().enumerate() {
        if let DiffItem::Add { new, body } = item {
            let mut line = Line::new();
            if let Some(d) = digits {
                push_diff_gutter(&mut line, None, *new, d, palette);
            }
            push_diff_body(
                &mut line,
                add_sign,
                body,
                Role::Ok,
                (Tint::DiffAdd, Tint::DiffAddWord),
                add_spans.get(offset).copied().flatten(),
                palette,
            );
            out.push(Hung::diff(
                line.with_row_tint(Tint::DiffAdd, palette),
                gutter,
                Some(Tint::DiffAdd),
                palette,
            ));
        }
    }
}

fn gutter_cols(digits: Option<usize>) -> u16 {
    digits.map_or(0, |d| u16::try_from(d * 2 + 4).unwrap_or(u16::MAX))
}

pub(crate) fn rich_diff_rows(diff: &str, cols: u16, inner: u16, palette: Palette) -> Vec<Hung> {
    let (items, max_num, has_hunks) = parse_diff_items(diff);
    let digits = digit_count(max_num).max(2);
    let gutter_width = u16::try_from(digits * 2 + 4).unwrap_or(u16::MAX);
    let num_digits =
        (has_hunks && cols >= DIFF_GUTTER_MIN_COLS && inner >= gutter_width.saturating_add(14))
            .then_some(digits);
    let gutter = gutter_cols(num_digits);
    let dim = palette.style(Role::Dim);
    let add_sign = if num_digits.is_some() { " +" } else { "+" };

    let mut out = Vec::with_capacity(items.len());
    let mut i = 0usize;
    while i < items.len() {
        match items.get(i) {
            Some(DiffItem::Hunk(text)) => {
                out.push(Hung::flush(
                    Line::styled(text, palette.on(Role::Cold, Tint::Code))
                        .with_row_tint(Tint::Code, palette),
                ));
                i += 1;
            }
            Some(DiffItem::Context { old, new, body }) => {
                let mut line = Line::new();
                if let Some(d) = num_digits {
                    push_diff_gutter(&mut line, *old, *new, d, palette);
                    line.push_known(" ".to_owned(), dim);
                }
                line.push_known(body.clone(), dim);
                out.push(Hung::diff(line, gutter, None, palette));
                i += 1;
            }
            Some(DiffItem::Del { .. }) => {
                let del_start = i;
                while matches!(items.get(i), Some(DiffItem::Del { .. })) {
                    i += 1;
                }
                let add_start = i;
                while matches!(items.get(i), Some(DiffItem::Add { .. })) {
                    i += 1;
                }
                push_change_block(
                    items.get(del_start..add_start).unwrap_or(&[]),
                    items.get(add_start..i).unwrap_or(&[]),
                    num_digits,
                    palette,
                    &mut out,
                );
            }
            Some(DiffItem::Add { new, body }) => {
                let mut line = Line::new();
                if let Some(d) = num_digits {
                    push_diff_gutter(&mut line, None, *new, d, palette);
                }
                push_diff_body(
                    &mut line,
                    add_sign,
                    body,
                    Role::Ok,
                    (Tint::DiffAdd, Tint::DiffAddWord),
                    None,
                    palette,
                );
                out.push(Hung::diff(
                    line.with_row_tint(Tint::DiffAdd, palette),
                    gutter,
                    Some(Tint::DiffAdd),
                    palette,
                ));
                i += 1;
            }
            None => break,
        }
    }
    out
}

fn bracket(arm: Arm, palette: Palette) -> Style {
    match arm {
        Arm::Arming => palette.heat(5).bold(),
        Arm::Armed => palette.style(Role::Accent),
    }
}

fn head(approval: &Approval, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("╭─ ", bracket(approval.arm, palette));
    line.append(&head_words(approval, palette));
    line.truncated(width)
}

fn head_words(approval: &Approval, palette: Palette) -> Line {
    let mut line = Line::styled(&clean(&approval.tool), palette.style(Role::Text).bold());
    match &approval.ask {
        Ask::Command { .. } | Ask::Mcp { .. } => {
            line.push_text(" wants to run", palette.style(Role::Text));
        }
        Ask::Diff { path, diff } => {
            line.push_text(" wants to change ", palette.style(Role::Text));
            line.push_text(&clean(path), palette.style(Role::Code));
            let (added, removed) = diff_size(diff);
            if added > 0 {
                line.push_text("  ", Style::DEFAULT);
                line.push_text(&format!("+{added}"), palette.style(Role::Ok));
            }
            if removed > 0 {
                line.push_text(if added > 0 { " " } else { "  " }, Style::DEFAULT);
                line.push_text(&format!("−{removed}"), palette.style(Role::Error));
            }
        }
        Ask::Other { .. } => line.push_text(" wants to", palette.style(Role::Text)),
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

fn command_rows(
    text: &str,
    folder: Option<&str>,
    (inner, whole): (u16, bool),
    palette: Palette,
) -> Vec<Line> {
    let mut rows = Vec::new();
    for (i, part) in command_parts(text, inner, palette).iter().enumerate() {
        let mut line = Line::styled(if i == 0 { "$ " } else { "  " }, palette.style(Role::Faint));
        line.append(part);
        rows.push(line);
    }
    if let Some(folder) = folder {
        let mut line = Line::styled("  in ", palette.style(Role::Dim));
        let folder = clean(folder);
        // WHY: the whole view wraps what the card cuts, and a card that cuts a path keeps its tail, at a `/`.
        let shown = if whole {
            folder
        } else {
            fit_ending_path(&folder, inner.saturating_sub(line.width()))
        };
        line.push_text(&shown, palette.style(Role::Dim));
        rows.push(line);
    }
    rows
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

fn body(approval: &Approval, cols: u16, inner: u16, palette: Palette) -> Vec<Line> {
    hung_body(approval, cols, (inner, inner), false, palette)
        .into_iter()
        .map(|row| row.line)
        .collect()
}

fn hung_body(
    approval: &Approval,
    cols: u16,
    (inner, command_inner): (u16, u16),
    whole: bool,
    palette: Palette,
) -> Vec<Hung> {
    let flush = |rows: Vec<Line>| rows.into_iter().map(Hung::flush).collect::<Vec<_>>();
    let mut rows = flush(guard_rows(approval, inner, palette));
    match &approval.ask {
        Ask::Command { command, folder } => {
            rows.extend(flush(command_rows(
                command,
                folder.as_deref(),
                (command_inner, whole),
                palette,
            )));
        }
        Ask::Mcp { server, arguments } => {
            rows.extend(flush(command_rows(
                arguments,
                Some(&format!("MCP server {server}")),
                (command_inner, whole),
                palette,
            )));
        }
        Ask::Diff { diff, .. } => {
            rows.extend(rich_diff_rows(diff, cols, inner, palette));
        }
        Ask::Other { summary } => {
            for part in wrap_words(&clean(summary), inner) {
                rows.push(Hung::flush(Line::styled(&part, palette.style(Role::Code))));
            }
        }
    }
    rows
}

fn choices_row(approval: &Approval, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("╰─ ", bracket(approval.arm, palette));
    line.append(&choices_words(approval, palette));
    line.truncated(width)
}

fn choices_words(approval: &Approval, palette: Palette) -> Line {
    let mut line = Line::new();
    for (i, choice) in approval.choices().into_iter().enumerate() {
        if i > 0 {
            line.push_text("   ", Style::DEFAULT);
        }
        let (key, word) = key_and_word(choice);
        if choice == approval.selected {
            line.push_text(key, palette.on(Role::Hot, Tint::Selected).bold());
            line.push_text(" ", palette.surface_style(Tint::Selected));
            line.push_text(
                word,
                palette.on(Role::Text, Tint::Selected).bold().underline(),
            );
        } else {
            line.push_text(key, palette.style(Role::Hot));
            line.push_text(" ", Style::DEFAULT);
            line.push_text(word, palette.style(Role::Dim));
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

fn whole_rows(approval: &Approval, width: u16, palette: Palette) -> Vec<Line> {
    let inner = whole_inner(width);
    let rooms = (inner, inner.saturating_sub(COMMAND_MARK_CELLS));
    let mut rows: Vec<Line> = hung_body(approval, width, rooms, true, palette)
        .iter()
        .flat_map(|row| wrap_cells(&row.line, &row.hang, inner))
        .collect();
    if let Some(always) = &approval.always {
        rows.push(Line::new());
        rows.extend(wrap_cells(
            &always_line(always, None, palette),
            &Line::new(),
            inner,
        ));
    }
    rows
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

pub(crate) fn whole_max_top(approval: &Approval, cols: u16, rows: u16, palette: Palette) -> usize {
    let (_, room) = whole_frame(rows);
    whole_rows(approval, cols, palette)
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
    let choices = choices_words(approval, palette);
    if h == 1 {
        buf.put_line(0, 0, &choices.truncated(w), w);
        return;
    }
    let keys = hints(&[("↑↓", "scroll"), ("esc", "back")], palette);
    let words = head_words(approval, palette);
    let mut title = Line::styled("tongs", palette.style(Role::Accent).bold());
    title.push_text(" · ", palette.style(Role::Faint));
    title.append(&words);
    let title = if title.width() + keys.width() + 2 <= w {
        title
    } else {
        words
    };
    put_pair(buf, 0, &title, Some(&keys));
    let rows = whole_rows(approval, w, palette);
    let (list_top, room) = whole_frame(h);
    let top = top.min(rows.len().saturating_sub(room));
    for (slot, row) in rows.iter().skip(top).take(room).enumerate() {
        let y = list_top + u16::try_from(slot).unwrap_or(u16::MAX);
        buf.put_line(2, y, row, w);
    }
    let end = (top + room).min(rows.len());
    let position = Line::styled(
        &format!("{}-{end} of {}", top + 1, rows.len()),
        palette.style(Role::Dim),
    );
    put_pair(
        buf,
        h - 1,
        &choices,
        (rows.len() > room).then_some(&position),
    );
}

const ALWAYS_FIRST_ROOM: usize = 3;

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
    let mut body = body(approval, width, card_inner(width), palette);
    let always = approval
        .always
        .as_ref()
        .map(|always| always_line(always, Some(width.saturating_sub(BODY_LEAD)), palette));
    let room = usize::from(rows - 2);
    let first = matches!(approval.ask, Ask::Mcp { .. }) && room >= ALWAYS_FIRST_ROOM;
    let always_fits = always.is_some() && (body.len() < room || first);
    let body_room = room - usize::from(always_fits);
    let guard_len = guard_rows(approval, card_inner(width), palette).len();
    if guard_len > 0 && body_room <= guard_len {
        body.truncate(body_room);
    } else if body.len() > body_room {
        let keep = body_room.saturating_sub(1).max(guard_len);
        let more = body.len() - keep;
        body.truncate(keep);
        let mut cut = Line::styled(&format!("… {more} more lines"), palette.style(Role::Dim));
        cut.push_text(" · ", palette.style(Role::Faint));
        cut.push_text("v", palette.style(Role::Hot));
        cut.push_text(" shows all", palette.style(Role::Dim));
        body.push(cut);
    }
    let mut out = vec![head(approval, width, palette)];
    out.extend(
        body.iter()
            .map(|row| body_row(approval.arm, row, width, palette)),
    );
    if always_fits && let Some(always) = always {
        out.push(body_row(approval.arm, &always, width, palette));
    }
    out.push(choices_row(approval, width, palette));
    out
}

pub(crate) fn approval_height(approval: &Approval, width: u16, palette: Palette) -> u16 {
    let body = body(approval, width, card_inner(width), palette).len()
        + usize::from(approval.always.is_some());
    u16::try_from(body + 2).unwrap_or(u16::MAX)
}

pub(crate) fn approval_compact(approval: &Approval, width: u16, palette: Palette) -> Line {
    let tag = if approval.always.is_some() {
        "[y/a/n]"
    } else {
        "[y/n]"
    };
    let tag_style = palette.style(Role::Hot);
    let mut line = Line::styled("? ", palette.style(Role::Warn));
    let tag_width = display_width(tag);
    let Some(room) = width.checked_sub(line.width() + tag_width) else {
        return Line::styled(tag, tag_style).truncated(width);
    };
    let mut tail = tag.to_owned();
    if let Some(mut name_room) = room.checked_sub(1).filter(|room| *room > 0) {
        if let Some(guard) = &approval.guard {
            let reason =
                Line::styled(&clean(guard), palette.style(Role::Warn)).truncated(name_room);
            name_room = name_room.saturating_sub(reason.width() + 1);
            line.append(&reason);
            if name_room > 0 {
                line.push_text(" ", Style::DEFAULT);
            }
        }
        if name_room > 0 {
            let text = clean(&approval.tool);
            let style = palette.style(Role::Text);
            let name = Line::styled(&text, style);
            if name.width() > name_room {
                line.append(&name_within(&text, style, &approval.ask, name_room));
            } else {
                line.append(&name);
                let summary_room = name_room.saturating_sub(name.width() + 1);
                if summary_room > 0 {
                    line.push_text(" ", style);
                    line.append(
                        &Line::styled(&clean(approval.ask.summary()), palette.style(Role::Code))
                            .truncated(summary_room),
                    );
                }
            }
        }
        tail.insert(0, ' ');
    }
    line.push_text(&tail, tag_style);
    line
}

fn name_within(text: &str, style: Style, ask: &Ask, room: u16) -> Line {
    let cut = || Line::styled(text, style).truncated(room);
    let Ask::Mcp { .. } = ask else {
        return cut();
    };
    let head = text
        .split_inclusive("__")
        .next()
        .filter(|head| head.len() < text.len())
        .unwrap_or_default();
    let kept = if display_width(head) + 2 <= room {
        head
    } else {
        ""
    };
    let end_room = room.saturating_sub(display_width(kept) + 1);
    let end = suffix_within(text.get(kept.len()..).unwrap_or_default(), end_room);
    if end.is_empty() {
        return cut();
    }
    Line::styled(&format!("{kept}…{end}"), style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Color, Depth, Theme};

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
                "╭─ edit wants to run",
                "│  $ touch notes.txt",
                "│    in …/nightly/2026-12-16/4081/checkout/parser/tools/work",
                "│  a always allows edit writing in …/checkout/parser/tools/work",
                "╰─ y allow once   a always   n reject",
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
            plain(&approval_rows(&command(true), 8, 60, palette())),
            [
                "╭─ shell wants to run",
                "│  $ rm -rf target && cargo build --release",
                "│    in ~/src/parser",
                "│  a always allows this exact command",
                "╰─ y allow once   a always   n reject",
            ],
            "who asks, what would run where, what always covers, the choices"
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
                "╭─ mcp__files__search wants to run",
                "│  $ {\"query\":\"error recovery after an",
                "│    unclosed bracket in the",
                "│  … 5 more lines · v shows all",
                "│  a always allows any call of search o…",
                "╰─ y allow once   a always   n reject",
            ],
        );
        let three = at(5);
        assert_eq!(
            three,
            [
                "╭─ mcp__files__search wants to run",
                "│  $ {\"query\":\"error recovery after an",
                "│  … 6 more lines · v shows all",
                "│  a always allows any call of search o…",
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
            whole.iter().any(|row| row == "│    in MCP server files")
                && whole
                    .iter()
                    .any(|row| row.starts_with("│  a always allows ")),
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
                row.width() <= width && text.ends_with(" [y/a/n]"),
                "at {width} columns the tag stays: {text:?}"
            );
        }
        assert_eq!(
            approval_compact(&mcp(LONG_ARGUMENTS, "files"), 20, palette()).plain(),
            "? mcp__…arch [y/a/n]",
            "the name is cut to what the tag leaves, and an MCP tool's name keeps its end, which tells it from the others"
        );
        assert_eq!(
            approval_compact(&mcp(LONG_ARGUMENTS, "files"), 24, palette()).plain(),
            "? mcp__…__search [y/a/n]",
            "with more room more of the end stays"
        );
        assert_eq!(
            approval_compact(&command(true), 60, palette()).plain(),
            "? shell rm -rf target && cargo build --release [y/a/n]",
            "a short name and a summary that fits are as they were"
        );
        assert_eq!(
            approval_compact(&command(true), 20, palette()).plain(),
            "? shell rm … [y/a/n]",
            "the summary gives way to the tag"
        );
    }

    #[test]
    fn a_built_in_tools_name_is_cut_at_its_end_as_it_was() {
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
            "? a_built_i… [y/a/n]",
            "only an MCP tool's name keeps its end"
        );
    }

    #[test]
    fn an_mcp_tools_name_keeps_its_first_part_and_its_end_down_to_the_room_for_them() {
        let name = |room: u16| {
            name_within(
                "mcp__files__search",
                Style::DEFAULT,
                &Ask::Mcp {
                    server: "files".to_owned(),
                    arguments: String::new(),
                },
                room,
            )
            .plain()
        };
        assert_eq!(
            name(17),
            "mcp__…les__search",
            "one cell short of the whole name"
        );
        assert_eq!(
            name(10),
            "mcp__…arch",
            "the head, the ellipsis, the end that fits"
        );
        assert_eq!(
            name(7),
            "mcp__…h",
            "one cell of the end is the least that keeps it"
        );
        assert_eq!(
            name(6),
            "…earch",
            "no room for the head and an end: the end alone"
        );
        assert_eq!(name(2), "…h");
        assert_eq!(name(1), "…", "one cell is the ellipsis");
    }

    #[test]
    fn the_one_row_card_keeps_the_tag_down_to_the_width_the_tag_itself_needs() {
        let row =
            |approval: &Approval, width: u16| approval_compact(approval, width, palette()).plain();
        let with_always = mcp(LONG_ARGUMENTS, "files");
        assert_eq!(
            row(&with_always, 11),
            "? … [y/a/n]",
            "a cell of name is the ellipsis"
        );
        assert_eq!(
            row(&with_always, 10),
            "? [y/a/n]",
            "no room for a name: the prefix and the tag"
        );
        assert_eq!(row(&with_always, 9), "? [y/a/n]");
        assert_eq!(
            row(&with_always, 8),
            "[y/a/n]",
            "the prefix gives way before the tag does"
        );
        assert_eq!(
            row(&with_always, 7),
            "[y/a/n]",
            "seven columns: the narrowest the whole tag fits"
        );
        assert_eq!(
            row(&with_always, 6),
            "[y/a/…",
            "below its own width the tag is cut, as any row is"
        );
        let without = {
            let mut approval = mcp(LONG_ARGUMENTS, "files");
            approval.always = None;
            approval
        };
        assert_eq!(row(&without, 9), "? … [y/n]");
        assert_eq!(row(&without, 8), "? [y/n]");
        assert_eq!(row(&without, 7), "? [y/n]");
        assert_eq!(row(&without, 6), "[y/n]");
        assert_eq!(
            row(&without, 5),
            "[y/n]",
            "five columns: the narrowest the whole tag fits"
        );
        assert_eq!(row(&without, 4), "[y/…");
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
            Some("╭─ edit wants to change src/parse.rs  +3 −1"),
            "the head names the file and the size of the change"
        );
        assert_eq!(
            rows.len(),
            9,
            "seven lines of the change between the head and the choices: {rows:?}"
        );
        let short = plain(&approval_rows(&diff(), 5, 60, palette()));
        assert_eq!(
            short,
            [
                "╭─ edit wants to change src/parse.rs  +3 −1",
                "│  @@ -12,3 +12,6 @@",
                "│  12 12 │  fn parse(src: &str) {",
                "│  … 5 more lines · v shows all",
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
            Some("╭─ edit wants to change src/parse.rs  +1"),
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
                "╭─ edit wants to change src/parse.rs  −1",
                "│  @@ -1,2 +1 @@",
                "│   1    │ --- a comment",
                "│   2  1 │  x",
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
                && s.style() == palette().on(Role::Error, Tint::DiffDelWord).bold()),
            "removed token `100` gets DiffDelWord+bold: {del_row:?}"
        );
        assert!(
            add_row.spans().iter().any(|s| s.text() == "250"
                && s.style() == palette().on(Role::Ok, Tint::DiffAddWord).bold()),
            "added token `250` gets DiffAddWord+bold: {add_row:?}"
        );
        let narrow = plain(&approval_rows(&edit, 10, 20, palette()));
        assert!(
            narrow[2].starts_with("│  -let"),
            "narrow screens drop line numbers to preserve diff text: {narrow:?}"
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
    fn a_diff_has_its_line_number_gutter_from_60_columns_and_not_below_so_narrow_code_keeps_its_room()
     {
        let (card, _) = long_rows_diff();
        let shown = |width| plain(&approval_rows(&card, 12, width, palette()));
        for width in [20u16, 40, 59] {
            let rows = shown(width);
            for row in &rows[2..5] {
                assert_eq!(
                    row.matches('│').count(),
                    1,
                    "{width} columns: only the card's own bar, no gutter bar: {row:?}"
                );
            }
        }
        let at_40 = &shown(40)[2];
        assert!(
            at_40.starts_with("│   CTX") && at_40.ends_with('…'),
            "40 columns: the code starts one marker column after the bar, with no numbers: {at_40:?}"
        );
        let code_cells = at_40.chars().count() - "│   ".chars().count() - 1;
        assert_eq!(
            code_cells, 35,
            "40 columns less the bar's three, the marker and the ellipsis: 35 characters of code, where the gutter left 27"
        );
        let at_60 = &shown(60)[2];
        assert!(
            at_60.starts_with("│   1  1 │  CTX"),
            "60 columns: the gutter is back, with both numbers: {at_60:?}"
        );
        let at_59 = &shown(59)[3];
        assert!(
            at_59.starts_with("│  -DEL"),
            "59 columns: the mark and the code, no numbers: {at_59:?}"
        );
        assert!(
            shown(60)[3].starts_with("│   2    │ -DEL"),
            "60 columns: a removed row is numbered on the old side"
        );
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
                    if !row.starts_with(&" ".repeat(col)) || row.contains("@@") {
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
            (" ", palette().tint(Tint::DiffAdd)),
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
            let row = choices_row(card, 80, palette());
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
        card.step(true);
        card.step(true);
        card.step(true);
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
        card.step(false);
        assert_eq!(card.selected, Decision::AllowAlways, "left walks back");
    }

    #[test]
    fn a_short_screen_gets_one_row() {
        assert_eq!(
            plain(&approval_rows(&command(true), 2, 40, palette())),
            ["? shell rm -rf target && cargo … [y/a/n]"],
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
            lines.get(1).map(|line| line.trim_start_matches(['│', ' '])),
            Some("protected: .git"),
            "the reason is the first body row, under the head: {lines:?}"
        );
        let one = plain(&approval_rows(&protected(), 2, 60, palette()));
        assert!(
            one.len() == 1
                && one[0].starts_with("? protected: .git write")
                && one[0].ends_with("[y/n]"),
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
            Some(format!("any call of search on the MCP server {server}")),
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
                Some("╭─ mcp__files__search wants to run"),
                "{width} columns: who asks"
            );
            for row in &rows {
                assert!(
                    display_width(row) <= width,
                    "{width} columns: every row fits: {row:?}"
                );
            }
            let server = rows
                .iter()
                .position(|row| row == "│    in MCP server files")
                .unwrap_or_else(|| panic!("{width} columns: the server is named: {rows:?}"));
            let shown: String = rows
                .iter()
                .skip(1)
                .take(server - 1)
                .flat_map(|row| row.trim_start_matches("│  ").chars())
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
            let always = rows.get(server + 1).map_or("", String::as_str);
            assert!(
                always.starts_with("│  a always allows "),
                "{width} columns: the card says what an always covers: {always:?}"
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
                flat.contains("aalwaysallowsanycallofsearchontheMCPserverfiles"),
                "{width} columns: the whole view names the one tool of the one server an always covers: {whole:?}"
            );
            assert_eq!(
                rows.last().map(String::as_str),
                Some("╰─ y allow once   a always   n reject")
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
            Some("any call of x on the MCP server ev\u{1b}il".to_owned()),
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
}
