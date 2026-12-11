//! The approval card: a tool call held until the person decides, drawn in the live region under the conversation so
//! what led to it stays in view.
//!
//! ```text
//! ╭─ shell wants to run
//! │  $ rm -rf target && cargo build --release
//! │    in ~/src/parser
//! ╰─ y allow once   a always   n reject
//! ```
//!
//! The card is held in an ember bracket (the iron is hot: decide). A command is shown whole, wrapped; a diff shows
//! its lines coloured by kind with its size in the head, cut with a count when the screen is short. The choice that
//! Enter takes is bold and underlined (no background is ever painted); `y`, `a` and `n` choose directly. A terminal
//! with fewer than three rows to spare gets the one-row form `? shell rm -rf… [y/a/n]`. Nothing is approved unseen:
//! `v` opens the whole call on the alternate screen, every line wrapped rather than cut, scrolled with the arrows and
//! decided with the same keys; `esc` goes back to the card.

use crate::buffer::Buffer;
use crate::event::{Ask, Mono};
use crate::msg::{Decision, Key, KeyCode};
use crate::sessions::{hints, put_pair};
use crate::style::{Palette, Role, Style};
use crate::text::Line;
use crate::width::{clean, display_width, prefix_within, suffix_within, wrap_words};

/// The keys that decide count only once the card has been up this long: a person typing when it appears does not
/// answer it by accident. Esc (reject), `v` and the arrows work at once.
pub(crate) const ARM_MS: u64 = 400;

/// Whether the keys that decide count yet. A card shows arming and arms on the first tick `ARM_MS` after it showed
/// ([`Approval::tick`]); the clock is read there only, and the keys and the clock's pace read the variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arm {
    /// Up for less than `ARM_MS`: `y`, `a`, `n` and Enter do nothing.
    Arming,
    /// The keys that decide count.
    Armed,
}

/// How a card that is up is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardView {
    /// In the live region, under the conversation.
    Inline,
    /// The whole call on the alternate screen, scrolled to body row `top`.
    Whole {
        /// The first body row in view.
        top: usize,
    },
}

/// What a key on a card leaves to the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Response {
    /// The card stays up; its selection or its view may have moved.
    Kept,
    /// The person decided.
    Decided(Decision),
    /// Ctrl-C on the card: the person asked the turn to stop.
    Stop,
}

/// A tool call waiting for the person.
#[derive(Debug)]
pub(crate) struct Approval {
    pub(crate) id: u64,
    pub(crate) tool: String,
    pub(crate) ask: Ask,
    pub(crate) always: Option<String>,
    /// Why the call asks whatever the mode and the rules say (`protected: .git`), the card's first row.
    pub(crate) guard: Option<String>,
    /// When it showed: the status line's elapsed counter starts here, and so does the arming.
    pub(crate) since: Mono,
    /// The choice Enter takes.
    pub(crate) selected: Decision,
    /// Whether the keys that decide count yet.
    pub(crate) arm: Arm,
}

impl Approval {
    /// A card that shows at `now`, arming, with "allow once" selected.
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

    /// The same card with `guard`, the words that say why it asks whatever the mode and the rules say.
    pub(crate) fn guarded(mut self, guard: Option<String>) -> Approval {
        self.guard = guard;
        self
    }

    /// The person was away from the keys (in their editor) and is back at `now`: the card counts its arming from here,
    /// as if it had just shown, so a key pressed leaving the editor is no decision.
    pub(crate) fn rearm(&mut self, now: Mono) {
        self.since = now;
        self.arm = Arm::Arming;
    }

    /// The clock reads `now`: a card up for `ARM_MS` arms.
    pub(crate) fn tick(&mut self, now: Mono) {
        self.arm = match self.arm {
            Arm::Arming if now.since(self.since) >= ARM_MS => Arm::Armed,
            Arm::Arming => Arm::Arming,
            Arm::Armed => Arm::Armed,
        };
    }

    /// A key typed at `at`, while the card is up and shown as `view`: the card's keys on the card, and on the whole
    /// view the scroll and the way back first, then the card's keys. `cols`, `rows` and `palette` size the whole
    /// view's scroll. The key's own instant is what the arming reads, not the clock's: a key typed before the card
    /// armed is not a decision however late it is read.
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
            // The card's keys decide from here too, and a decision takes the view with the card.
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

    /// A key on the card: `y`, `a` and `n` alone (no Ctrl, no Alt) choose and Enter takes the selection once it has
    /// armed, Esc rejects at once, the arrows and Tab move the selection, `v` shows the call whole, Ctrl-C asks the turn to stop.
    fn card_key(&mut self, view: &mut CardView, key: Key, at: Mono) -> Response {
        match key.code {
            KeyCode::Char('c') if key.mods.ctrl => Response::Stop,
            // A chord is not a decision: Ctrl-Y copies the last answer and Ctrl-A goes to the line's start in the
            // composer, and neither may allow a call because a card came up under the hand.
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

    /// `decision`, once the card had armed when the key was typed; nothing before. Both facts are read: the card has
    /// armed on the clock, and the key's instant is not before the arming's.
    fn once_armed(&self, decision: Decision, at: Mono) -> Response {
        match self.arm {
            Arm::Arming => Response::Kept,
            Arm::Armed if at.since(self.since) < ARM_MS => Response::Kept,
            Arm::Armed => Response::Decided(decision),
        }
    }

    /// The choices in the order they are shown; "always" only when the call offers it.
    pub(crate) fn choices(&self) -> Vec<Decision> {
        let mut out = vec![Decision::AllowOnce];
        if self.always.is_some() {
            out.push(Decision::AllowAlways);
        }
        out.push(Decision::Reject);
        out
    }

    /// Moves the selection one choice right (or left), stopping at the ends.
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

    /// The wait's words for the status line: `shell rm -rf target`.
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

/// `+3 −1` for a diff's added and removed lines; a side with none is left out.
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

/// A diff's lines without its file header: the `---` and `+++` lines before the first hunk. Inside a hunk a line
/// that starts with them is a removed `--…` line or an added `++…` one.
fn diff_lines(diff: &str) -> impl Iterator<Item = &str> {
    let mut in_hunk = false;
    diff.lines().filter(move |line| {
        in_hunk |= line.starts_with("@@");
        in_hunk || !(line.starts_with("---") || line.starts_with("+++"))
    })
}

fn bracket(palette: Palette) -> Style {
    palette.style(Role::Accent)
}

fn head(approval: &Approval, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("╭─ ", bracket(palette));
    line.append(&head_words(approval, palette));
    line.truncated(width)
}

/// What the call wants, in words: `edit wants to change src/parse.rs  +3 −1`.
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

/// One row of the card's body: the bracket's bar, then the content.
fn body_row(content: &Line, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("│  ", bracket(palette));
    line.append(content);
    line.truncated(width)
}

/// The rows of a call that is one line of text: `text` wrapped to `inner` columns after a `$`, then the folder or server
/// it is in.
fn command_rows(text: &str, folder: Option<&str>, inner: u16, palette: Palette) -> Vec<Line> {
    let mut rows = Vec::new();
    for (i, part) in wrap_words(&clean(text), inner).into_iter().enumerate() {
        let mut line = Line::styled(if i == 0 { "$ " } else { "  " }, palette.style(Role::Faint));
        line.push_text(&part, palette.style(Role::Code));
        rows.push(line);
    }
    if let Some(folder) = folder {
        let mut line = Line::styled("  in ", palette.style(Role::Dim));
        line.push_text(&clean(folder), palette.style(Role::Dim));
        rows.push(line);
    }
    rows
}

/// The rows that say why the call asks whatever the mode and the rules say (`protected: .git`), wrapped to `inner`; none
/// for an ordinary call. They are the first rows of the body, and the cut card keeps them before anything else.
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

/// The rows of what the call would do, all of them, a command wrapped to `inner` columns, after the reason it asks when
/// it has one; the caller keeps as many as fit.
fn body(approval: &Approval, inner: u16, palette: Palette) -> Vec<Line> {
    let mut rows = Vec::new();
    rows.extend(guard_rows(approval, inner, palette));
    match &approval.ask {
        Ask::Command { command, folder } => {
            rows.extend(command_rows(command, folder.as_deref(), inner, palette));
        }
        Ask::Mcp { server, arguments } => {
            rows.extend(command_rows(
                arguments,
                Some(&format!("MCP server {server}")),
                inner,
                palette,
            ));
        }
        Ask::Diff { diff, .. } => {
            for source in diff_lines(diff) {
                let role = match source.chars().next() {
                    Some('+') => Role::Ok,
                    Some('-') => Role::Error,
                    Some('@') => Role::Cold,
                    _ => Role::Dim,
                };
                rows.push(Line::styled(&clean(source), palette.style(role)));
            }
        }
        Ask::Other { summary } => {
            for part in wrap_words(&clean(summary), inner) {
                rows.push(Line::styled(&part, palette.style(Role::Code)));
            }
        }
    }
    rows
}

fn choices_row(approval: &Approval, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("╰─ ", bracket(palette));
    line.append(&choices_words(approval, palette));
    line.truncated(width)
}

/// The choices, the one Enter takes bold and underlined: `y allow once   a always   n reject`.
fn choices_words(approval: &Approval, palette: Palette) -> Line {
    let mut line = Line::new();
    for (i, choice) in approval.choices().into_iter().enumerate() {
        if i > 0 {
            line.push_text("   ", Style::DEFAULT);
        }
        let (key, word) = key_and_word(choice);
        line.push_text(key, palette.style(Role::Hot));
        line.push_text(" ", Style::DEFAULT);
        let style = if choice == approval.selected {
            palette.style(Role::Text).bold().underline()
        } else {
            palette.style(Role::Dim)
        };
        line.push_text(word, style);
    }
    line
}

/// The body's width inside the card's bracket.
fn card_inner(width: u16) -> u16 {
    width.saturating_sub(5).max(1)
}

/// The whole view's body width: the screen less a two-column margin.
fn whole_inner(width: u16) -> u16 {
    width.saturating_sub(2).max(1)
}

/// `line` broken into rows of at most `width` columns, cut between characters (a diff line is code, not prose), a
/// wide character never split.
fn wrap_cells(line: &Line, width: u16) -> Vec<Line> {
    let mut out = vec![Line::new()];
    if width == 0 {
        return vec![line.clone()];
    }
    let mut room = width;
    for span in line.spans() {
        let mut rest = span.text();
        while !rest.is_empty() {
            let mut piece = prefix_within(rest, room);
            if piece.is_empty() {
                if room < width {
                    out.push(Line::new());
                    room = width;
                    continue;
                }
                // A character wider than the whole row goes alone.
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

/// Every row of the whole view's body at `width`: the call wrapped, never cut, then what "always" covers.
fn whole_rows(approval: &Approval, width: u16, palette: Palette) -> Vec<Line> {
    let inner = whole_inner(width);
    let mut rows: Vec<Line> = body(approval, inner, palette)
        .iter()
        .flat_map(|row| wrap_cells(row, inner))
        .collect();
    if let Some(always) = &approval.always {
        let mut line = Line::styled("a", palette.style(Role::Hot));
        line.push_text(" always allows ", palette.style(Role::Dim));
        line.push_text(&clean(always), palette.style(Role::Dim));
        rows.push(Line::new());
        rows.extend(wrap_cells(&line, inner));
    }
    rows
}

/// Where the whole view's body starts and how many of its rows a `rows`-row screen shows.
fn whole_frame(rows: u16) -> (u16, usize) {
    let top = if rows >= 6 { 2 } else { 1 };
    (top, usize::from(rows.saturating_sub(top + 1)))
}

/// The furthest the whole view scrolls: its last row at the bottom.
pub(crate) fn whole_max_top(approval: &Approval, cols: u16, rows: u16, palette: Palette) -> usize {
    let (_, room) = whole_frame(rows);
    whole_rows(approval, cols, palette)
        .len()
        .saturating_sub(room)
}

/// How many rows one page of the whole view scrolls.
pub(crate) fn whole_page(rows: u16) -> usize {
    whole_frame(rows).1.max(1)
}

/// The call drawn whole over the screen, from body row `top`: what it wants as the title, every row of it, and the
/// choices with how far down the view is on the last row.
///
/// ```text
/// tongs · edit wants to change src/parse.rs  +40 −2                ↑↓ scroll  esc back
///
///   @@ -12,6 +12,48 @@
///    fn parse(src: &str) -> Result<Vec<Item>, Error> {
///   +    if src.is_empty() {
/// y allow once   a always   n reject                                       1-26 of 51
/// ```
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
    // The way back matters more than the wordmark.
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

/// The fewest rows between the head and the choices at which an MCP call's card keeps the words of what "always" covers
/// while it cuts the arguments: that line, one row of the arguments and the row that counts the rest. Below it the card
/// is as every card is: the body first, and what "always" covers only when the whole body leaves it a row.
const ALWAYS_FIRST_ROOM: usize = 3;

/// The card in `rows` rows at most: the head, as much of the body as fits (cut with a count), what "always" covers
/// when there is room, and the choices. Fewer than three rows give the one-row form.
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
    let mut body = body(approval, card_inner(width), palette);
    let always = approval.always.as_ref().map(|always| {
        let mut line = Line::styled("a", palette.style(Role::Hot));
        line.push_text(" always allows ", palette.style(Role::Dim));
        line.push_text(&clean(always), palette.style(Role::Dim));
        line
    });
    let room = usize::from(rows - 2);
    // What "always" covers is kept before the body when the call is an MCP tool's, whose "always" covers every argument
    // the tool may be given and is on no row of the body; the body gives a row to it. The floor is `ALWAYS_FIRST_ROOM`.
    let first = matches!(approval.ask, Ask::Mcp { .. }) && room >= ALWAYS_FIRST_ROOM;
    let always_fits = always.is_some() && (body.len() < room || first);
    let body_room = room - usize::from(always_fits);
    // The reason a call asks is read before what it would change: a card with room for little keeps it, and when only it
    // fits the count of the rows cut goes (a person who cannot see the change presses `v`, and the reason stays).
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
    out.extend(body.iter().map(|row| body_row(row, width, palette)));
    if always_fits && let Some(always) = always {
        out.push(body_row(&always, width, palette));
    }
    out.push(choices_row(approval, width, palette));
    out
}

/// How many rows the whole card wants at `width`.
pub(crate) fn approval_height(approval: &Approval, width: u16, palette: Palette) -> u16 {
    let body =
        body(approval, card_inner(width), palette).len() + usize::from(approval.always.is_some());
    u16::try_from(body + 2).unwrap_or(u16::MAX)
}

/// The card on one row: `? shell rm -rf target [y/a/n]`. The tag with the choices wins over everything else on the row:
/// a tool name too long for the row is cut (with `…`, see [`name_within`]) before the tag loses a column, and the summary
/// is what the row has left after the whole name. Below the width the `? ` and the tag need together, the `? ` goes; the
/// tag is cut only below its own width (`[y/a/n]` 7 columns, `[y/n]` 5).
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
    // The name, then the summary, each after a space, and the space before the tag: with no cell left for a name and that
    // space the row is `? ` and the tag.
    let mut tail = tag.to_owned();
    if let Some(mut name_room) = room.checked_sub(1).filter(|room| *room > 0) {
        // The reason the call asks goes first, so the row cut short still says it; the name and the summary take what
        // it leaves.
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

/// `text`, a tool's name (cleaned), cut to `room` cells (fewer than it has, so it is cut). A built-in tool's name is cut at
/// its end, as any text is. An MCP tool's is `mcp__<server>__<tool>`: what tells two such names apart is its end, the
/// tool, so it keeps what comes up to its first `__` and as much of its end as fits, and gives up the middle
/// (`mcp__…search`); where not even that fits, its end alone (`…search`).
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
    // The head, the `…` and at least one cell of the end, or the `…` and the end alone.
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
    use crate::style::{Depth, Theme};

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
        // At 40 columns the arguments wrap to six rows and `in MCP server files` is a seventh: seven rows of body.
        let at = |rows: u16| {
            plain(&approval_rows(
                &mcp(LONG_ARGUMENTS, "files"),
                rows,
                40,
                palette(),
            ))
        };
        // Six rows: room is four between the head and the choices. The line of what an always covers takes one, an
        // argument row gives way, and the body has three: two of its rows and the count of the five that are cut. The line
        // is cut to the card's width, as every row is; `v` shows it whole.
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
        // The floor is three rows of room: the line, one row of the arguments and the count of the rest.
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
        // Below it the card is as every card is: the body first, and the line only when the whole body leaves it a row.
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
        // A card with room for all of it shows every row of the body and then the line.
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
        // Eleven columns are `? `, a cell of name, a space and the tag: below them the name goes, then the `? `.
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
        // The tag without an always is five columns, and everything above moves with it.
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
                "│   fn parse(src: &str) {",
                "│  … 5 more lines · v shows all",
                "╰─ y allow once   n reject",
            ],
            "a short screen keeps the head and the choices and says how much is not shown"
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
                "│  --- a comment",
                "│   x",
                "╰─ y allow once   n reject",
            ],
            "the file header goes; a removed line that starts with dashes is a line of the change"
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
        let selected = palette().style(Role::Text).bold().underline();
        assert_eq!(
            style_of(&card, "allow once"),
            Some(selected),
            "Enter's choice starts on allow once"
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

    /// A write into `.git`, as the chat asks for it: the reason in words, no "always".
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

    /// The card of a call to a tool of an MCP server, as the chat asks for it.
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
            // Wrapping may break a long word, so the arguments are read back without the spaces the card adds: every
            // character of them is on the card, in order.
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
            // A card row longer than the card is cut with `…` (as a shell card's is); `v` shows the whole call and
            // what an always covers, wrapped and never cut.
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
        // An escape sequence (clear the screen, write the clipboard), a bell, a C1 control, a bidirectional override and a
        // tab, in the arguments, the tool's name, the server's name and what an always covers.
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
