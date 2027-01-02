use std::collections::VecDeque;

use crate::buffer::Buffer;
use crate::command;
use crate::event::ToolFilter;
use crate::layout::window_slice;
use crate::msg::{Key, KeyCode};
use crate::sessions::{hints_within, put_pair};
use crate::status::elapsed;
use crate::style::{Palette, Role, Style, Tint};
use crate::text::Line;
use crate::width::{
    HANG_MIN_ROOM, clean, command_lines, display_width, exact, first_line, wrap_words,
};

const MAX_ENTRIES: usize = 64;
const MAX_BYTES: usize = 64 * 1024;
const MAX_ENTRY_BYTES: usize = 16 * 1024;
const MAX_LIST_ROWS: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InspectTab {
    #[default]
    All,
    Thoughts,
    Tools,
}

impl InspectTab {
    const fn next(self) -> Self {
        match self {
            Self::All => Self::Thoughts,
            Self::Thoughts => Self::Tools,
            Self::Tools => Self::All,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Thoughts => "thoughts",
            Self::Tools => "tools",
        }
    }

    const fn matches(self, kind: EntryKind) -> bool {
        match self {
            Self::All => true,
            Self::Thoughts => matches!(kind, EntryKind::Thought),
            Self::Tools => matches!(kind, EntryKind::Tool | EntryKind::Shell),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Thought,
    Tool,
    Shell,
    Told,
}

impl EntryKind {
    const fn tag(self) -> &'static str {
        match self {
            Self::Thought => "thought",
            Self::Tool => "tool",
            Self::Shell => "shell",
            Self::Told => "note",
        }
    }

    const fn role(self) -> Role {
        match self {
            Self::Thought => Role::Accent,
            Self::Tool => Role::Code,
            Self::Shell => Role::Warn,
            Self::Told => Role::Dim,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InspectEntry {
    kind: EntryKind,
    title: String,
    about: String,
    command: String,
    body: String,
    took_ms: Option<u64>,
}

impl InspectEntry {
    fn size(&self) -> usize {
        self.title.len() + self.about.len() + self.command.len() + self.body.len()
    }

    fn rows(&self, width: u16) -> Vec<String> {
        let mut rows = wrap_body(&self.about, width);
        if !self.command.is_empty() {
            rows.extend(command_lines(&self.command, width));
        }
        rows.extend(wrap_body(&self.body, width));
        rows
    }
}

#[derive(Debug, Default)]
pub(crate) struct InspectLog {
    entries: VecDeque<InspectEntry>,
    total_bytes: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InspectView {
    tab: InspectTab,
    selected: usize,
    scroll: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum InspectStep {
    Stay,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemDir {
    Next,
    Prev,
}

pub(crate) fn format_commas(n: usize) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn cap_utf8(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_owned();
    }
    let mut out = text
        .get(..text.floor_char_boundary(cap))
        .unwrap_or("")
        .to_owned();
    out.push_str("\n[truncated]");
    out
}

impl InspectLog {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    pub(crate) fn push_thought(&mut self, full: &str, lines: usize, took_ms: u64) {
        let trimmed = full.trim();
        if trimmed.is_empty() {
            return;
        }
        let first = first_line(trimmed).unwrap_or("thought");
        let title = if lines > 1 {
            format!("{first} ({lines} lines)")
        } else {
            first.to_owned()
        };
        self.push_entry(InspectEntry {
            kind: EntryKind::Thought,
            title: clean(&title),
            about: String::new(),
            command: String::new(),
            body: cap_utf8(trimmed, MAX_ENTRY_BYTES),
            took_ms: Some(took_ms),
        });
    }

    pub(crate) fn push_tool(
        &mut self,
        name: &str,
        command: Option<&str>,
        outcome: &str,
        reason: Option<&str>,
        filtered: Option<&ToolFilter>,
        took_ms: Option<u64>,
    ) {
        let title = match command {
            Some(cmd) if !cmd.is_empty() => format!("{name} {}", command::headline(&exact(cmd))),
            _ => name.to_owned(),
        };
        let mut about = format!("tool: {name}\nstatus: {outcome}");
        if let Some(filter) = filtered {
            about.push_str("\nfiltered by hook ");
            about.push_str(&clean(&filter.hook));
            about.push_str(": ");
            about.push_str(&format_commas(filter.original_bytes));
            about.push_str(" → ");
            about.push_str(&format_commas(filter.filtered_bytes));
            about.push_str(" bytes");
        }
        if let Some(reason) = reason {
            about.push_str("\nreason: ");
            let lines: Vec<String> = reason.trim().lines().map(clean).collect();
            about.push_str(&lines.join("\n"));
        }
        let command = command.unwrap_or("");
        if !command.is_empty() {
            about.push_str("\ncommand:");
        }
        self.push_entry(InspectEntry {
            kind: EntryKind::Tool,
            title: clean(&title),
            about: cap_utf8(&about, MAX_ENTRY_BYTES),
            command: cap_utf8(command, MAX_ENTRY_BYTES),
            body: String::new(),
            took_ms,
        });
    }

    pub(crate) fn push_shell(
        &mut self,
        command: &str,
        summary: &str,
        output: &str,
        took_ms: Option<u64>,
    ) {
        let mut body = format!("status: {summary}");
        let trimmed = output.trim_end();
        if !trimmed.is_empty() {
            body.push_str("\n\n");
            body.push_str(trimmed);
        }
        self.push_entry(InspectEntry {
            kind: EntryKind::Shell,
            title: clean(&exact(command)),
            about: String::new(),
            command: cap_utf8(&format!("$ {command}"), MAX_ENTRY_BYTES),
            body: cap_utf8(&body, MAX_ENTRY_BYTES),
            took_ms,
        });
    }

    pub(crate) fn push_told(&mut self, title: &str, text: &str) {
        self.push_entry(InspectEntry {
            kind: EntryKind::Told,
            title: clean(title),
            about: String::new(),
            command: String::new(),
            body: cap_utf8(text, MAX_ENTRY_BYTES),
            took_ms: None,
        });
    }

    fn push_entry(&mut self, entry: InspectEntry) {
        let size = entry.size();
        self.entries.push_front(entry);
        self.total_bytes = self.total_bytes.saturating_add(size);
        while self.entries.len() > MAX_ENTRIES
            || (self.total_bytes > MAX_BYTES && self.entries.len() > 1)
        {
            let last = self.entries.len().saturating_sub(1);
            let oldest = self
                .entries
                .iter()
                .rposition(|entry| entry.kind != EntryKind::Told)
                .filter(|at| *at > 0)
                .unwrap_or(last);
            let Some(old) = self.entries.remove(oldest) else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(old.size());
        }
    }

    fn visible(&self, tab: InspectTab) -> Vec<&InspectEntry> {
        self.entries
            .iter()
            .filter(|entry| tab.matches(entry.kind))
            .collect()
    }

    fn counts(&self) -> (usize, usize) {
        let count = |tab: InspectTab| {
            self.entries
                .iter()
                .filter(|entry| tab.matches(entry.kind))
                .count()
        };
        (count(InspectTab::Thoughts), count(InspectTab::Tools))
    }
}

impl InspectView {
    pub(crate) fn at_last_thought(log: &InspectLog) -> Option<InspectView> {
        let selected = log.visible(InspectTab::Thoughts).len().checked_sub(1)?;
        Some(InspectView {
            tab: InspectTab::Thoughts,
            selected,
            scroll: 0,
        })
    }

    pub(crate) fn key(&mut self, log: &InspectLog, key: Key) -> InspectStep {
        let close = matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
            || (key.mods.ctrl && matches!(key.code, KeyCode::Char('c' | 'x')));
        if close {
            return InspectStep::Close;
        }
        let count = log.visible(self.tab).len();
        let ctrl = key.mods.ctrl && !key.mods.alt;
        match key.code {
            KeyCode::Tab => {
                self.tab = self.tab.next();
                self.selected = 0;
                self.scroll = 0;
            }
            KeyCode::Char('n') if ctrl => self.step_item(ItemDir::Next, count),
            KeyCode::Char('p') if ctrl => self.step_item(ItemDir::Prev, count),
            KeyCode::Char('n' | ']') | KeyCode::Right => self.step_item(ItemDir::Next, count),
            KeyCode::Char('p' | '[') | KeyCode::Left => self.step_item(ItemDir::Prev, count),
            KeyCode::Down | KeyCode::Char('j') => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Home | KeyCode::Char('g') => self.scroll = 0,
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Esc
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::End => {}
        }
        InspectStep::Stay
    }

    fn step_item(&mut self, dir: ItemDir, count: usize) {
        if count == 0 {
            self.selected = 0;
            return;
        }
        let last = count - 1;
        self.selected = match dir {
            ItemDir::Next => (self.selected + 1).min(last),
            ItemDir::Prev => self.selected.saturating_sub(1),
        };
        self.scroll = 0;
    }

    pub(crate) fn draw(&self, log: &InspectLog, buf: &mut Buffer, palette: Palette) {
        let (w, h) = (buf.width(), buf.height());
        if w == 0 || h == 0 {
            return;
        }
        draw_overlay_bar(self.tab, buf, palette);

        let visible = log.visible(self.tab);
        if visible.is_empty() {
            if h >= 3 {
                let empty = Line::styled(
                    "  no reasoning or tool activity recorded in this session yet",
                    palette.style(Role::Dim),
                );
                buf.put_line(0, 2, &empty.truncated(w), w);
            }
            return;
        }

        let selected = self.selected.min(visible.len() - 1);
        let list_top: u16 = if h >= 8 { 2 } else { 1 };
        let footer_rows: u16 = u16::from(h >= 8);
        let body_limit = h.saturating_sub(footer_rows);
        let list_budget = if h >= 12 {
            visible.len().min(MAX_LIST_ROWS)
        } else if h >= 6 {
            visible.len().min(2)
        } else {
            1
        };
        let slice = window_slice(visible.len(), selected, list_budget);
        let mut y = list_top;
        if slice.above > 0 && y < body_limit {
            let more = Line::styled(
                &format!("  +{} newer", slice.above),
                palette.style(Role::Dim),
            );
            buf.put_line(0, y, &more.truncated(w), w);
            y += 1;
        }
        for idx in slice.start..slice.end {
            if y >= body_limit {
                break;
            }
            if let Some(entry) = visible.get(idx) {
                let line = format_list_row(entry, idx == selected, w, palette);
                buf.put_line(0, y, &line, w);
                y += 1;
            }
        }
        if slice.below > 0 && y < body_limit {
            let more = Line::styled(
                &format!("  +{} older", slice.below),
                palette.style(Role::Dim),
            );
            buf.put_line(0, y, &more.truncated(w), w);
            y += 1;
        }

        if let Some(entry) = visible.get(selected)
            && y < body_limit
        {
            if h >= 12 && y + 3 < body_limit {
                y += 1;
            }
            let wrap_w = w.saturating_sub(4).max(1);
            let wrapped = entry.rows(wrap_w);
            let has_header = y + 1 < body_limit;
            let body_top = if has_header { y + 1 } else { y };
            let content_top = if has_header && body_top + 1 < body_limit && h >= 14 {
                body_top + 1
            } else {
                body_top
            };
            let content_h = usize::from(body_limit.saturating_sub(content_top));
            let scroll_info = ScrollInfo {
                top: self.scroll.min(wrapped.len().saturating_sub(content_h)),
                shown: content_h,
                total: wrapped.len(),
            };
            if has_header {
                draw_detail_header(buf, y, entry, scroll_info, palette);
            }
            for (slot, row_text) in wrapped
                .iter()
                .skip(scroll_info.top)
                .take(scroll_info.shown)
                .enumerate()
            {
                let row_y = content_top + u16::try_from(slot).unwrap_or(0);
                let line = style_body_line(row_text, palette);
                buf.put_line(0, row_y, &line.truncated(w), w);
            }
            if footer_rows > 0 {
                draw_footer(
                    log,
                    buf,
                    h - 1,
                    selected,
                    visible.len(),
                    scroll_info,
                    palette,
                );
            }
        }
    }
}

fn draw_overlay_bar(active_tab: InspectTab, buf: &mut Buffer, palette: Palette) {
    let mut title = Line::styled("tongs", palette.style(Role::Accent).bold());
    title.push_text(" ∙ ", palette.style(Role::Faint));
    title.push_text("inspect", palette.style(Role::Text).bold());
    title.push_text("  ", Style::DEFAULT);
    for tab in [InspectTab::All, InspectTab::Thoughts, InspectTab::Tools] {
        let active = tab == active_tab;
        let style = if active {
            palette.style(Role::Accent).bold()
        } else {
            palette.style(Role::Dim)
        };
        title.push_text(if active { "[" } else { " " }, style);
        title.push_text(tab.label(), style);
        title.push_text(if active { "]" } else { " " }, style);
    }
    let pairs = [
        ("tab", "filter"),
        ("n/p", "item"),
        ("j/k", "scroll"),
        ("esc", "close"),
    ];
    let room = buf.width().saturating_sub(title.width() + 2);
    let key_hints = hints_within(&pairs, room, palette);
    put_pair(buf, 0, &title, key_hints.as_ref());
}

fn draw_footer(
    log: &InspectLog,
    buf: &mut Buffer,
    y: u16,
    selected: usize,
    visible_len: usize,
    scroll: ScrollInfo,
    palette: Palette,
) {
    let (thoughts, tools) = log.counts();
    let mut left = Line::styled("  ", Style::DEFAULT);
    left.push_text(
        &format!("item {}/{}", selected + 1, visible_len),
        palette.style(Role::Text),
    );
    left.push_text("  ∙  ", palette.style(Role::Faint));
    let thought_word = if thoughts == 1 { "thought" } else { "thoughts" };
    let tool_word = if tools == 1 { "tool" } else { "tools" };
    left.push_text(
        &format!("{thoughts} {thought_word} ∙ {tools} {tool_word}"),
        palette.style(Role::Dim),
    );
    let right = if scroll.total > scroll.shown && scroll.shown > 0 {
        let end = (scroll.top + scroll.shown).min(scroll.total);
        Some(Line::styled(
            &format!("lines {}-{}/{}  ", scroll.top + 1, end, scroll.total),
            palette.style(Role::Dim),
        ))
    } else {
        None
    };
    put_pair(buf, y, &left, right.as_ref());
}

#[derive(Clone, Copy)]
struct ScrollInfo {
    top: usize,
    shown: usize,
    total: usize,
}

fn format_took(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else {
        elapsed(ms)
    }
}

fn draw_detail_header(
    buf: &mut Buffer,
    y: u16,
    entry: &InspectEntry,
    scroll: ScrollInfo,
    palette: Palette,
) {
    let w = buf.width();
    let tag_style = palette.on(entry.kind.role(), Tint::Code).bold();
    let faint_style = palette.on(Role::Faint, Tint::Code);
    let text_style = palette.on(Role::Text, Tint::Code).bold();
    let dim_style = palette.on(Role::Dim, Tint::Code);
    let space_style = palette.surface_style(Tint::Code);

    let count_text = if scroll.total > scroll.shown && scroll.shown > 0 {
        let end = (scroll.top + scroll.shown).min(scroll.total);
        format!("{}-{}/{}", scroll.top + 1, end, scroll.total)
    } else if scroll.total == 1 {
        "1 line".to_owned()
    } else {
        format!("{} lines", scroll.total)
    };
    let right_w = u16::try_from(count_text.len() + 2).unwrap_or(0);

    let mut line = Line::styled("  ", space_style);
    line.push_text(entry.kind.tag(), tag_style);
    line.push_text(" ∙ ", faint_style);
    let title_room = w.saturating_sub(line.width() + right_w + 2);
    let title = Line::styled(&entry.title, text_style).truncated(title_room);
    line.append(&title);
    let pad = w.saturating_sub(line.width() + right_w);
    if pad > 0 {
        line.push_known(" ".repeat(usize::from(pad)), space_style);
    }
    if line.width() + right_w <= w {
        line.push_text(&count_text, dim_style);
        line.push_known("  ".to_owned(), space_style);
    }
    let line = line.truncated(w).with_row_tint(Tint::Code, palette);
    buf.put_line(0, y, &line, w);
}

fn style_body_line(text: &str, palette: Palette) -> Line {
    let mut line = Line::styled("  ", Style::DEFAULT);
    if let Some(cmd) = text.strip_prefix("$ ") {
        line.push_text("$ ", palette.style(Role::Accent).bold());
        line.push_text(cmd, palette.style(Role::Code));
        return line;
    }
    if let Some(val) = text.strip_prefix("status: ") {
        line.push_text("status: ", palette.style(Role::Dim));
        let role = if val == "exit 0" || val == "done" {
            Role::Ok
        } else if val.starts_with("exit ")
            || val.starts_with("failed")
            || val.starts_with("rejected")
            || val.starts_with("denied")
            || val.starts_with("timed out")
            || val.starts_with("signal")
        {
            Role::Error
        } else {
            Role::Text
        };
        line.push_text(val, palette.style(role));
        return line;
    }
    if let Some(val) = text.strip_prefix("tool: ") {
        line.push_text("tool: ", palette.style(Role::Dim));
        line.push_text(val, palette.style(Role::Code));
        return line;
    }
    if text == "command:" {
        line.push_text(text, palette.style(Role::Dim));
        return line;
    }
    line.push_text(text, palette.style(Role::Text));
    line
}

fn format_list_row(entry: &InspectEntry, selected: bool, width: u16, palette: Palette) -> Line {
    let tag_width: usize = 8;
    let time = entry.took_ms.map_or_else(String::new, format_took);
    let (lead_style, tag_style, text_style, dim_style, space_style) = if selected {
        (
            palette.on(Role::Accent, Tint::Selected).bold(),
            palette.on(entry.kind.role(), Tint::Selected).bold(),
            palette.on(Role::Text, Tint::Selected).bold(),
            palette.on(Role::Dim, Tint::Selected),
            palette.surface_style(Tint::Selected),
        )
    } else {
        (
            Style::DEFAULT,
            palette.style(entry.kind.role()),
            palette.style(Role::Text),
            palette.style(Role::Dim),
            Style::DEFAULT,
        )
    };
    let mut line = Line::styled(if selected { "  ▸ " } else { "    " }, lead_style);
    line.push_text(&format!("{:<tag_width$}", entry.kind.tag()), tag_style);
    let tail_w = if time.is_empty() {
        0
    } else {
        u16::try_from(time.len() + 2).unwrap_or(0)
    };
    let room = width.saturating_sub(line.width() + tail_w + 2);
    let title = Line::styled(&entry.title, text_style).truncated(room);
    line.append(&title);
    if !time.is_empty() {
        let pad = width.saturating_sub(line.width() + tail_w);
        if pad > 0 {
            line.push_known(" ".repeat(usize::from(pad)), space_style);
        }
        line.push_text(&time, dim_style);
        line.push_known("  ".to_owned(), space_style);
    }
    let line = line.truncated(width);
    if selected {
        line.with_row_tint(Tint::Selected, palette)
    } else {
        line
    }
}

fn wrap_body(body: &str, width: u16) -> Vec<String> {
    let mut out = Vec::new();
    for raw in body.lines() {
        let cleaned = clean(raw);
        let text = cleaned.trim_start_matches(' ');
        if text.is_empty() {
            out.push(String::new());
            continue;
        }
        let indent = u16::try_from(cleaned.len() - text.len()).unwrap_or(u16::MAX);
        let indent = if indent.saturating_add(HANG_MIN_ROOM) <= width {
            indent
        } else {
            0
        };
        let pad = " ".repeat(usize::from(indent));
        if display_width(text) <= width - indent {
            out.push(format!("{pad}{text}"));
            continue;
        }
        out.extend(
            wrap_words(text, width - indent)
                .into_iter()
                .map(|row| format!("{pad}{row}")),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Depth, Theme};

    #[test]
    fn inspector_records_filters_and_scrolls_bounded_entries() {
        let mut log = InspectLog::default();
        log.push_thought("first line\nsecond line\nthird line", 3, 2_400);
        log.push_tool("read", Some("src/main.rs"), "ok", None, None, Some(12));
        log.push_shell("cargo test", "exit 0", "ok 42 passed", Some(900));

        let mut view = InspectView::default();
        assert_eq!(log.visible(view.tab).len(), 3);
        let mut buf = Buffer::new(80, 16);
        let pal = Palette::new(Theme::Dark, Depth::TrueColor);
        view.draw(&log, &mut buf, pal);
        let text: Vec<String> = (0..16).map(|y| buf.row_text(y)).collect();
        assert!(
            text.iter().any(|r| r.contains("cargo test")),
            "newest entry shown first: {text:?}"
        );
        assert!(
            text.iter().any(|r| r.contains("ok 42 passed")),
            "selected entry body rendered below divider: {text:?}"
        );

        assert_eq!(view.key(&log, Key::plain(KeyCode::Tab)), InspectStep::Stay);
        assert_eq!(view.tab, InspectTab::Thoughts);
        assert_eq!(log.visible(view.tab).len(), 1);
        buf.clear();
        view.draw(&log, &mut buf, pal);
        let text: Vec<String> = (0..16).map(|y| buf.row_text(y)).collect();
        assert!(
            text.iter().any(|r| r.contains("third line")),
            "full multi-line thought is inspectable: {text:?}"
        );

        assert_eq!(view.key(&log, Key::plain(KeyCode::Esc)), InspectStep::Close);
    }

    #[test]
    fn a_failed_calls_entry_carries_the_reason_line_and_an_ordinary_one_has_none() {
        let mut log = InspectLog::default();
        log.push_tool("read", Some("a.rs"), "ok", None, None, Some(3));
        log.push_tool(
            "shell",
            Some("cp a ~/www/"),
            "exit 1",
            Some("cp: x: Permission denied \u{1b}[31m"),
            None,
            Some(900),
        );
        let bodies: Vec<String> = log
            .entries
            .iter()
            .map(|entry| entry.rows(200).join("\n"))
            .collect();
        assert_eq!(
            bodies[0],
            "tool: shell\nstatus: exit 1\nreason: cp: x: Permission denied \u{241b}[31m\ncommand:\ncp a ~/www/",
            "the reason follows the status, neutralised, before the command"
        );
        assert!(
            !bodies[1].contains("reason"),
            "a call with nothing to say has no reason line: {}",
            bodies[1]
        );
    }

    #[test]
    fn what_the_start_told_outlives_the_calls_that_push_the_oldest_out() {
        let mut log = InspectLog::default();
        log.push_told("the work folder is your home", "it is wide");
        for at in 0..MAX_ENTRIES * 2 {
            log.push_tool("read", Some(&format!("{at}.rs")), "ok", None, None, None);
        }
        let big = "x".repeat(MAX_ENTRY_BYTES);
        for _ in 0..8 {
            log.push_shell("cat big", "exit 0", &big, None);
        }
        assert!(
            log.entries
                .iter()
                .any(|entry| entry.title == "the work folder is your home"),
            "the note is said once, so nothing brings it back"
        );
        assert!(
            log.entries.len() <= MAX_ENTRIES && log.total_bytes <= MAX_BYTES,
            "and the bounds hold: {} entries, {} bytes",
            log.entries.len(),
            log.total_bytes
        );
    }

    #[test]
    fn only_the_command_of_an_entry_is_drawn_exactly_and_output_and_prose_carry_no_sign() {
        let deep = format!("{}rm  x", " ".repeat(60));
        let command = format!("ls\n{deep}\ncp a\r\nmv \"Client\u{a0}A\"");
        let padded =
            "CONTAINER ID   IMAGE          \n3f2a1b         한글 이미지 이름이 아주 긴 것   ";
        let prose = "이 명령은 작업 폴더 밖의 파일을 지우므로 먼저 확인해 주세요";
        for width in 2..80 {
            let mut log = InspectLog::default();
            log.push_shell(&command, "exit 0", padded, None);
            log.push_tool("shell", Some(&command), "exit 1", Some(prose), None, None);
            log.push_thought(prose, 1, 1);
            let rows: Vec<Vec<String>> = log.entries.iter().map(|e| e.rows(width)).collect();
            assert!(
                !rows[0].concat().contains('\u{2420}'),
                "a thought at {width}"
            );
            let (about, drawn) = (&rows[1], rows[1].concat());
            let at = drawn.find("command:").expect("the command follows");
            assert!(!drawn[..at].contains('\u{2420}'), "a reason at {width}");
            let tail = about.concat();
            for sign in ["\u{240d}", "\\u{a0}"] {
                assert!(tail.contains(sign), "{sign} at {width}: {about:?}");
            }
            let drawn = rows[2].concat();
            let at = drawn.find("status:").unwrap_or(drawn.len());
            assert!(!drawn[at..].contains('\u{2420}'), "output at {width}");
            if width == 40 {
                let blanks = drawn[..at].matches([' ', '\u{2420}']).count();
                assert!(blanks >= 60, "the deep indent is there: {:?}", rows[2]);
            }
        }
    }
}
