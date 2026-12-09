//! The screen as a function of the state.
//!
//! Inline, the live region is stacked from the top: the tail of the streaming message, a reasoning row, running tools,
//! the approval card, the status line, the composer. A terminal with few rows keeps them in that order of importance:
//! the composer and the status line first, then the approval card, running tools, the reasoning row, and what is left
//! is the tail. With the tree open the whole screen is the overlay.

use crate::buffer::Buffer;
use crate::cards::{approval_card, approval_compact};
use crate::composer::PROMPT_WIDTH;
use crate::event::WaitKind;
use crate::present::Frame;
use crate::state::{Phase, State};
use crate::status::{ember, wait_line, working_line};
use crate::style::{Role, Style};
use crate::text::Line;
use crate::width::{display_width, suffix_within};

/// How the rows of the live region are shared out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Rows the streaming tail may take.
    pub(crate) tail: u16,
    /// A reasoning row (0 or 1).
    pub(crate) reasoning: u16,
    /// Running-tool rows.
    pub(crate) tools: u16,
    /// Approval card rows (0, 1 or 2).
    pub(crate) approval: u16,
    /// The status line (0 or 1).
    pub(crate) status: u16,
    /// Composer rows shown.
    pub(crate) composer: u16,
    /// The first composer row shown, so the caret's row is in view.
    pub(crate) composer_first: usize,
}

const COMPOSER_MAX_ROWS: u16 = 5;
const TOOL_ROWS: u16 = 2;

/// Shares out the rows of a terminal.
pub(crate) fn plan(state: &State) -> Plan {
    let rows = state.rows;
    let status = u16::from(rows >= 2);
    let wanted = u16::try_from(state.composer.rows(state.cols).len()).unwrap_or(u16::MAX);
    let cap = rows.saturating_sub(status + 1).clamp(1, COMPOSER_MAX_ROWS);
    let composer = wanted.clamp(1, cap);
    let mut free = rows.saturating_sub(status + composer);
    let approval = if state.approval.is_some() {
        2.min(free)
    } else {
        0
    };
    free -= approval;
    let tools = u16::try_from(state.tools.len())
        .unwrap_or(TOOL_ROWS)
        .min(TOOL_ROWS)
        .min(free);
    free -= tools;
    let reasoning = u16::from(state.reasoning.is_some()).min(free);
    free -= reasoning;
    let (_, caret_row) = state.composer.caret(state.cols);
    let composer_first = (caret_row + 1).saturating_sub(usize::from(composer));
    Plan {
        tail: free,
        reasoning,
        tools,
        approval,
        status,
        composer,
        composer_first,
    }
}

/// The status line of a wait or a running turn; `None` when idle (the caller shows the hint that fits).
fn status_left(state: &State, width: u16) -> Option<Line> {
    let palette = state.palette;
    if let Some((kind, since)) = &state.wait {
        return Some(wait_line(
            kind,
            state.now.since(*since),
            state.now,
            state.motion,
            width,
            palette,
        ));
    }
    if let Some(approval) = &state.approval {
        let kind = WaitKind::Approval {
            what: format!("{} {}", approval.tool, approval.summary),
        };
        return Some(wait_line(
            &kind,
            state.now.since(approval.since),
            state.now,
            state.motion,
            width,
            palette,
        ));
    }
    if let Phase::Running { since } = state.phase {
        return Some(working_line(
            state.now.since(since),
            state.now,
            state.motion,
            palette,
        ));
    }
    None
}

/// The idle hint, longest first: the first that fits is shown whole, never cut.
const HINTS: [&str; 3] = [
    "⏎ send · ⇧⏎ newline · ^T tree",
    "⏎ send · ^T tree",
    "⏎ send",
];

fn draw_status(state: &State, buf: &mut Buffer, y: u16) {
    let width = buf.width();
    let crumb_room = if width >= 30 && !state.tree.is_empty() {
        (width / 2).min(40)
    } else {
        0
    };
    let crumb = (crumb_room >= 8).then(|| state.tree.breadcrumb(crumb_room, state.palette));
    let room = width.saturating_sub(crumb.as_ref().map_or(0, |crumb| crumb.width() + 2));
    let left = if let Some(line) = status_left(state, room) {
        line.truncated(room)
    } else {
        let hint = HINTS
            .iter()
            .find(|hint| display_width(hint) <= room)
            .copied()
            .unwrap_or("");
        Line::styled(hint, state.palette.style(Role::Dim))
    };
    buf.put_line(0, y, &left, width);
    if let Some(crumb) = crumb {
        buf.put_line(width.saturating_sub(crumb.width()), y, &crumb, width);
    }
}

fn draw_tools(state: &State, buf: &mut Buffer, y: u16, rows: u16) {
    let width = buf.width();
    let palette = state.palette;
    for (slot, tool) in state.tools.iter().take(usize::from(rows)).enumerate() {
        let row = y + u16::try_from(slot).unwrap_or(0);
        let more = state.tools.len() - usize::from(rows);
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
        let (glyph, role) = ember(state.now, state.motion);
        let mut line = Line::styled(glyph, palette.style(role));
        line.push_text(" ", Style::DEFAULT);
        line.push_text(&tool.name, palette.style(Role::Text));
        let tail = format!(" ({})", crate::status::elapsed(state.now.since(tool.since)));
        let room = width
            .saturating_sub(line.width() + u16::try_from(tail.chars().count()).unwrap_or(0) + 1);
        if let Some(command) = &tool.command {
            let shown = Line::styled(command, palette.style(Role::Code)).truncated(room);
            if !shown.is_empty() {
                line.push_text(" ", Style::DEFAULT);
                line.append(&shown);
            }
        }
        line.push_text(&tail, palette.style(Role::Dim));
        buf.put_line(0, row, &line.truncated(width), width);
    }
}

/// Draws the screen into `buf` (resized to the terminal) and says which rows are the live region and where the cursor
/// goes. Nothing here depends on how much text the conversation holds: only the live region is drawn.
pub fn view(state: &State, buf: &mut Buffer) -> Frame {
    buf.resize(state.cols, state.rows);
    buf.clear();
    if state.overlay {
        state.tree.draw(buf, state.palette);
        return Frame {
            rows: state.rows,
            cursor: None,
            overlay: true,
        };
    }
    let width = state.cols;
    let plan = plan(state);
    let palette = state.palette;
    let blank = Line::new();
    let tail: Vec<&Line> = state
        .stream
        .lead_blank()
        .then_some(&blank)
        .into_iter()
        .chain(state.stream.live().iter().map(|row| &row.line))
        .collect();
    let shown_tail = tail.len().min(usize::from(plan.tail));
    let mut y = 0u16;
    for line in tail.iter().skip(tail.len() - shown_tail) {
        buf.put_line(0, y, line, width);
        y += 1;
    }
    if plan.reasoning > 0
        && let Some(reasoning) = &state.reasoning
    {
        let head = "· thinking: ";
        let room = width.saturating_sub(u16::try_from(head.chars().count()).unwrap_or(0));
        let style = palette.style(Role::Dim).italic();
        let mut line = Line::styled(head, style);
        line.push_text(suffix_within(reasoning.shown(), room), style);
        buf.put_line(0, y, &line, width);
        y += 1;
    }
    draw_tools(state, buf, y, plan.tools);
    y += plan.tools;
    if let Some(approval) = &state.approval {
        if plan.approval >= 2 {
            for (slot, line) in approval_card(&approval.tool, &approval.summary, width, palette)
                .iter()
                .enumerate()
            {
                buf.put_line(0, y + u16::try_from(slot).unwrap_or(0), line, width);
            }
        } else if plan.approval == 1 {
            buf.put_line(
                0,
                y,
                &approval_compact(&approval.tool, &approval.summary, width, palette),
                width,
            );
        }
        y += plan.approval;
    }
    if plan.status > 0 {
        draw_status(state, buf, y);
        y += 1;
    }
    let rows = state.composer.rows(width);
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
            &Line::styled(if first { "› " } else { "  " }, palette.style(Role::Accent)),
            width,
        );
        buf.put_str(
            PROMPT_WIDTH,
            at,
            state.composer.row_text(row),
            Style::DEFAULT,
            width,
        );
    }
    let (col, caret_row) = state.composer.caret(width);
    let caret_y = y + u16::try_from(caret_row.saturating_sub(plan.composer_first)).unwrap_or(0);
    let cursor = (state.approval.is_none()).then(|| {
        (
            PROMPT_WIDTH
                .saturating_add(col)
                .min(width.saturating_sub(1)),
            caret_y,
        )
    });
    Frame {
        rows: y + plan.composer,
        cursor,
        overlay: false,
    }
}
