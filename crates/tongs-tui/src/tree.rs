//! The conversation tree: a model of the core's snapshot, the breadcrumb of the active path, and the overlay that shows
//! every node with its size and the price of moving to it.
//!
//! ```text
//! tongs · tree                                   ↑↓ move  ⏎ switch  e edit  esc close
//!
//!   ● start                                                1.2k  warm
//!   ├─● fix parser                                         4.8k  warm
//!   │ ├─◉ add test                                         8.8k  here
//!   │ └─○ use a table                                      7.1k  re-read up to 2.3k ~ 1 s
//! ▸ └─○ try nom                                            3.0k  re-read up to 14k ~ 6 s
//!
//! ⏎ switches to turn 2 · try nom · re-reads up to 14k tokens ~ 6 s
//! ```
//!
//! The path from the root to where the conversation is runs hot (ember); the rest of the tree is cold iron.

use crate::buffer::Buffer;
use crate::event::{Cost, NodeId, Price, Tail, Tokens, TreeNode, TreeSnapshot};
use crate::layout::{Cell, lines, span};
use crate::meter::{at_most, format_tokens};
use crate::sessions::{hints, overlay_title};
use crate::style::{Palette, Role, Style};
use crate::text::{Line, first_fitting};
use crate::width::{clean, display_width};
use std::collections::BTreeMap;

/// One displayed row of the tree.
#[derive(Debug)]
struct TreeRow {
    node: usize,
    guides: String,
    /// The guides' width: each guide character is one column, so this is their count, kept to spare a frame the
    /// grapheme walk over a deep row's guides.
    guides_width: u16,
    on_path: bool,
}

/// Where the overlay's selection is, by row. It follows the active node until the person moves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Selection {
    /// On the active node's row, and it moves with it when a new snapshot arrives.
    Active(usize),
    /// On a row the person chose; a new snapshot keeps it on that node.
    Chosen(usize),
}

impl Default for Selection {
    fn default() -> Self {
        Self::Active(0)
    }
}

impl Selection {
    fn row(self) -> usize {
        match self {
            Self::Active(row) | Self::Chosen(row) => row,
        }
    }
}

/// The tree and the overlay's selection. What the screen needs from the snapshot (the rows in display order, the
/// active path's labels, the column widths) is derived once when a snapshot arrives, never per frame: a frame draws
/// only the rows in view, and the breadcrumb only the labels that fit.
#[derive(Debug, Default)]
pub(crate) struct TreeModel {
    snapshot: TreeSnapshot,
    selection: Selection,
    rows: Vec<TreeRow>,
    /// The breadcrumb: the active path's labels, root first, cleaned, with their widths.
    crumbs: Crumbs,
    /// The widths of the size and price columns.
    columns: (u16, u16),
}

/// The breadcrumb's labels, and where they come from.
#[derive(Debug)]
enum Crumbs {
    /// The snapshot's active path.
    Snapshot(Vec<(String, u16)>),
    /// Ahead of the snapshot: the branch an edit sent (see [`TreeModel::follow_edit`]). The next snapshot replaces
    /// them, and is no move of its own.
    Ahead(Vec<(String, u16)>),
}

impl Default for Crumbs {
    fn default() -> Crumbs {
        Crumbs::Snapshot(Vec::new())
    }
}

impl Crumbs {
    fn labels(&self) -> &[(String, u16)] {
        match self {
            Crumbs::Snapshot(labels) | Crumbs::Ahead(labels) => labels,
        }
    }
}

/// A label as the breadcrumb holds it: cleaned, with its width.
fn crumb(label: &str) -> (String, u16) {
    let label = clean(label);
    let width = display_width(&label);
    (label, width)
}

impl TreeModel {
    pub(crate) fn is_empty(&self) -> bool {
        self.snapshot.nodes.is_empty()
    }

    /// Takes a new snapshot. A selection the person moved stays on its node when that is still there; one they have
    /// not moved follows the active node, so a tree opened before a run's refresh arrives is not left on the old turn.
    pub(crate) fn set(&mut self, snapshot: TreeSnapshot) {
        let keep = self.selected_id();
        self.snapshot = snapshot;
        self.rows = self.derive_rows();
        self.crumbs = Crumbs::Snapshot(
            self.path_to(self.snapshot.active)
                .iter()
                .map(|node| crumb(&node.label))
                .collect(),
        );
        self.columns = self.rows.iter().fold((0u16, 0u16), |(tw, pw), row| {
            self.snapshot.nodes.get(row.node).map_or((tw, pw), |node| {
                let active = node.id == self.snapshot.active;
                (
                    tw.max(display_width(&tokens_text(node.tokens))),
                    pw.max(display_width(&price_text(node.price, active).0)),
                )
            })
        });
        self.selection = match (self.selection, keep.and_then(|id| self.row_of(id))) {
            (Selection::Chosen(_), Some(row)) => Selection::Chosen(row),
            (Selection::Active(_), _) | (Selection::Chosen(_), None) => self.on_active(),
        };
    }

    fn id_of(&self, row: &TreeRow) -> Option<NodeId> {
        self.snapshot.nodes.get(row.node).map(|node| node.id)
    }

    /// The breadcrumb follows an edit sent as a branch before the tree after it is read (the run holds the session):
    /// the path to the edited node's parent, then the edited message's first line, as the core labels a turn. The
    /// snapshot read after the run replaces it. Nothing happens for a node the tree does not hold.
    pub(crate) fn follow_edit(&mut self, node: NodeId, text: &str) {
        let Some(edited) = self.node(node) else {
            return;
        };
        let mut crumbs: Vec<(String, u16)> = match edited.parent {
            Some(parent) => self
                .path_to(parent)
                .iter()
                .map(|node| crumb(&node.label))
                .collect(),
            None => Vec::new(),
        };
        let first = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        crumbs.push(crumb(first));
        self.crumbs = Crumbs::Ahead(crumbs);
    }

    /// Whether the breadcrumb went ahead of the snapshot ([`TreeModel::follow_edit`]).
    pub(crate) const fn is_ahead(&self) -> bool {
        match self.crumbs {
            Crumbs::Ahead(_) => true,
            Crumbs::Snapshot(_) => false,
        }
    }

    /// The nodes from the root to `id`.
    fn path_to(&self, id: NodeId) -> Vec<&TreeNode> {
        let by_id: BTreeMap<NodeId, &TreeNode> = self
            .snapshot
            .nodes
            .iter()
            .map(|node| (node.id, node))
            .collect();
        let mut path = Vec::new();
        let mut at = by_id.get(&id).copied();
        while let Some(node) = at {
            if path.len() > self.snapshot.nodes.len() {
                break;
            }
            path.push(node);
            at = node.parent.and_then(|parent| by_id.get(&parent).copied());
        }
        path.reverse();
        path
    }

    /// The tree in display order: children after their parent, with the guide characters of each row.
    fn derive_rows(&self) -> Vec<TreeRow> {
        let nodes = &self.snapshot.nodes;
        let ids: BTreeMap<NodeId, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (node.id, i))
            .collect();
        let mut children: BTreeMap<Option<NodeId>, Vec<usize>> = BTreeMap::new();
        for (i, node) in nodes.iter().enumerate() {
            let parent = node.parent.filter(|p| ids.contains_key(p));
            children.entry(parent).or_default().push(i);
        }
        let on_path: Vec<NodeId> = self
            .path_to(self.snapshot.active)
            .iter()
            .map(|node| node.id)
            .collect();
        let mut rows = Vec::new();
        let roots = children.get(&None).cloned().unwrap_or_default();
        let mut stack: Vec<(usize, String, bool, bool)> = roots
            .iter()
            .rev()
            .enumerate()
            .map(|(n, i)| (*i, String::new(), true, n == 0))
            .collect();
        while let Some((index, guides, is_root, last)) = stack.pop() {
            let Some(node) = nodes.get(index) else {
                continue;
            };
            let connector = if is_root {
                ""
            } else if last {
                "└─"
            } else {
                "├─"
            };
            let row_guides = format!("{guides}{connector}");
            rows.push(TreeRow {
                node: index,
                guides_width: u16::try_from(row_guides.chars().count()).unwrap_or(u16::MAX),
                guides: row_guides,
                on_path: on_path.contains(&node.id),
            });
            let child_guides = if is_root {
                String::new()
            } else {
                format!("{guides}{}", if last { "  " } else { "│ " })
            };
            let kids = children.get(&Some(node.id)).cloned().unwrap_or_default();
            for (n, kid) in kids.iter().rev().enumerate() {
                stack.push((*kid, child_guides.clone(), false, n == 0));
            }
        }
        rows
    }

    pub(crate) fn selected_id(&self) -> Option<NodeId> {
        self.rows
            .get(self.selection.row())
            .and_then(|row| self.id_of(row))
    }

    /// The selected node, if the person moved the selection to it; `None` while it follows the active node.
    pub(crate) fn chosen_id(&self) -> Option<NodeId> {
        match self.selection {
            Selection::Chosen(_) => self.selected_id(),
            Selection::Active(_) => None,
        }
    }

    /// Opens the overlay with the selection on the active node.
    pub(crate) fn select_active(&mut self) {
        self.selection = self.on_active();
    }

    /// The selection on the active node's row, to follow it.
    fn on_active(&self) -> Selection {
        Selection::Active(self.row_of(self.snapshot.active).unwrap_or(0))
    }

    /// The row that shows the node `id`.
    fn row_of(&self, id: NodeId) -> Option<usize> {
        self.rows.iter().position(|row| self.id_of(row) == Some(id))
    }

    pub(crate) fn move_selection(&mut self, down: bool) {
        let last = self.rows.len().saturating_sub(1);
        let row = self.selection.row();
        self.selection = Selection::Chosen(if down {
            (row + 1).min(last)
        } else {
            row.saturating_sub(1)
        });
    }

    /// The node the overlay's selection is on.
    pub(crate) fn selected_node(&self) -> Option<&TreeNode> {
        self.rows
            .get(self.selection.row())
            .and_then(|row| self.snapshot.nodes.get(row.node))
    }

    /// A node's parent, when it is in the snapshot.
    pub(crate) fn parent_of(&self, node: &TreeNode) -> Option<&TreeNode> {
        let parent = node.parent?;
        self.snapshot.nodes.iter().find(|other| other.id == parent)
    }

    /// A node of the snapshot, by id.
    pub(crate) fn node(&self, id: NodeId) -> Option<&TreeNode> {
        self.snapshot.nodes.iter().find(|node| node.id == id)
    }

    /// The node the conversation is at.
    pub(crate) fn active(&self) -> NodeId {
        self.snapshot.active
    }

    /// The path as one line that fits: `a › b › c`, the leftmost segments dropped for `…` as the width shrinks. The
    /// active end is the ember, or `heat` while it glows after a move.
    pub(crate) fn breadcrumb(&self, width: u16, palette: Palette, heat: Option<u8>) -> Line {
        let end = heat.map_or_else(|| palette.style(Role::Accent), |level| palette.heat(level));
        let crumbs = self.crumbs.labels();
        let Some((active, _)) = crumbs.last() else {
            return Line::new();
        };
        // The width with the labels from `from` on: the separators, and the elision mark when the root is cut.
        let mut need = crumbs.iter().map(|(_, w)| usize::from(*w)).sum::<usize>()
            + 3 * crumbs.len().saturating_sub(1);
        let mut from = None;
        for (i, (_, w)) in crumbs.iter().enumerate() {
            let elision = if i > 0 { 4 } else { 0 };
            if need + elision <= usize::from(width) {
                from = Some(i);
                break;
            }
            need = need.saturating_sub(usize::from(*w) + 3);
        }
        let Some(from) = from else {
            return Line::styled(active, end).truncated(width);
        };
        let mut line = Line::new();
        if from > 0 {
            line.push_text("… › ", palette.style(Role::Dim));
        }
        let last = crumbs.len() - 1;
        for (i, (label, _)) in crumbs.iter().enumerate().skip(from) {
            if i > from {
                line.push_text(" › ", palette.style(Role::Dim));
            }
            let style = if i == last {
                end
            } else {
                palette.style(Role::Dim)
            };
            line.push_known(label.clone(), style);
        }
        line
    }

    /// One row of the overlay: the selection mark, the guides (hot on the path), the node, its size and its price,
    /// the last two in right-aligned columns.
    fn row_line(
        &self,
        row: &TreeRow,
        index: usize,
        columns: (u16, u16),
        w: u16,
        palette: Palette,
    ) -> Line {
        let Some(node) = self.snapshot.nodes.get(row.node) else {
            return Line::new();
        };
        let selected = index == self.selection.row();
        let active = node.id == self.snapshot.active;
        let mut line = if selected {
            Line::styled("▸ ", palette.style(Role::Hot))
        } else {
            Line::styled("  ", Style::DEFAULT)
        };
        let guides = if row.guides_width > w / 2 {
            let keep = usize::from(w / 2).saturating_sub(1);
            let tail: Vec<char> = row.guides.chars().rev().take(keep).collect();
            format!("…{}", tail.into_iter().rev().collect::<String>())
        } else {
            row.guides.clone()
        };
        let connector = guides.chars().rev().take(2).count();
        let split = guides.chars().count().saturating_sub(connector);
        let (trunk, branch): (String, String) = (
            guides.chars().take(split).collect(),
            guides.chars().skip(split).collect(),
        );
        line.push_text(&trunk, palette.style(Role::Faint));
        let hot = if row.on_path {
            palette.style(Role::Accent)
        } else {
            palette.style(Role::Faint)
        };
        line.push_text(&branch, hot);
        let (glyph, glyph_style) = if active {
            ("◉", palette.style(Role::Hot))
        } else if row.on_path {
            ("●", palette.style(Role::Accent))
        } else {
            ("○", palette.style(Role::Faint))
        };
        line.push_text(glyph, glyph_style);
        line.push_text(" ", Style::DEFAULT);
        let mut label_style = if row.on_path {
            palette.style(Role::Text)
        } else {
            palette.style(Role::Dim)
        };
        if selected {
            label_style = palette.style(Role::Text).bold();
        }
        let (tokens_w, price_w) = columns;
        let right_w = tokens_w + 2 + price_w;
        let room = w.saturating_sub(line.width() + right_w + 2);
        if room >= 6 {
            line.append(&Line::styled(&clean(&node.label), label_style).truncated(room));
            let pad = w.saturating_sub(line.width() + right_w);
            line.push_text(&" ".repeat(usize::from(pad)), Style::DEFAULT);
            let tokens = tokens_text(node.tokens);
            let tokens_pad = tokens_w.saturating_sub(display_width(&tokens));
            line.push_text(&" ".repeat(usize::from(tokens_pad)), Style::DEFAULT);
            line.push_text(&tokens, palette.style(Role::Dim));
            line.push_text("  ", Style::DEFAULT);
            line.append(&price_line(node.price, active, palette));
        } else {
            let room = w.saturating_sub(line.width());
            line.append(&Line::styled(&clean(&node.label), label_style).truncated(room));
        }
        line.truncated(w)
    }

    /// Draws the overlay over the whole buffer: a title, the tree with the selected row in view, and the selected move
    /// in words on the last row.
    pub(crate) fn draw(&self, buf: &mut Buffer, palette: Palette) {
        let (w, h) = (buf.width(), buf.height());
        if h == 0 || w == 0 {
            return;
        }
        let rows = &self.rows;
        let keys = hints(
            &[
                ("↑↓", "move"),
                ("⏎", "switch"),
                ("e", "edit"),
                ("esc", "close"),
            ],
            palette,
        );
        let title = overlay_title("tree", palette);
        buf.put_line(0, 0, &title.truncated(w), w);
        if title.width() + keys.width() + 2 <= w {
            buf.put_line(w - keys.width(), 0, &keys, w);
        }
        let list_top = if h >= 6 { 2 } else { 1 };
        let footer = if h >= 6 { 2 } else { u16::from(h >= 3) };
        let list_h = h.saturating_sub(list_top + footer).max(1);
        if rows.is_empty() && list_top < h {
            // No tree is read yet: the host reads it after the session opens, and the overlay says it is read. Enter
            // closes it, with nowhere to go.
            let reading = Line::styled("reading the tree…", palette.style(Role::Dim));
            buf.put_line(0, list_top, &reading.truncated(w), w);
        }
        // The rows the list holds are the layout owner's: the selected row is always among them, and a line says how many
        // rows are hidden above and below.
        let columns = self.columns;
        let shown = span(
            rows.len(),
            self.selection.row(),
            usize::from(list_h),
            Cell::LINE,
        );
        let listed = lines(shown, palette, |index| {
            rows.get(index).map_or_else(Line::new, |row| {
                self.row_line(row, index, columns, w, palette)
            })
        });
        for (slot, line) in listed.iter().enumerate() {
            let y = list_top + u16::try_from(slot).unwrap_or(0);
            if y < h {
                buf.put_line(0, y, line, w);
            }
        }
        if footer > 0
            && let Some(node) = self.selected_node()
        {
            buf.put_line(0, h - 1, &self.detail(node, w, palette), w);
        }
    }

    /// The selected move in words, in the longest form that fits `width`: the label and the price's words go first.
    fn detail(&self, node: &TreeNode, width: u16, palette: Palette) -> Line {
        let dim = palette.style(Role::Dim);
        if node.id == self.snapshot.active {
            let forms = [" · the conversation is here", " · here", ""].map(|rest| {
                let mut line =
                    Line::styled(&format!("turn {}", node.turn), palette.style(Role::Hot));
                line.push_text(rest, dim);
                line
            });
            return first_fitting(forms, width);
        }
        let (long, short, role) = match node.price.cost() {
            Cost::Cold(reread) => {
                let tokens = at_most(reread.tokens);
                let secs = reread
                    .seconds
                    .map_or(String::new(), |s| format!(" ~ {s} s"));
                (
                    format!("re-reads {tokens} tokens{secs}"),
                    format!("re-reads {tokens}"),
                    Role::Cold,
                )
            }
            Cost::Warm(Tail::Nothing) => (
                "re-reads nothing: the engine still holds it".to_owned(),
                "warm".to_owned(),
                Role::Accent,
            ),
            Cost::Warm(Tail::Reads(reread)) => {
                let tokens = at_most(reread.tokens);
                (
                    format!("the engine keeps it and re-reads {tokens} tokens"),
                    format!("warm, re-reads {tokens}"),
                    Role::Accent,
                )
            }
            Cost::Unknown => ("price unknown".to_owned(), "price ?".to_owned(), Role::Dim),
        };
        let label = clean(&node.label);
        let form = |head: &str, label: Option<&str>, price: &str| {
            let mut line = Line::styled("⏎ ", palette.style(Role::Text));
            line.push_text(head, dim);
            if let Some(label) = label {
                line.push_text(" · ", palette.style(Role::Faint));
                line.push_text(label, palette.style(Role::Text));
            }
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(price, palette.style(role));
            line
        };
        let head = format!("switches to turn {}", node.turn);
        let turn = format!("turn {}", node.turn);
        first_fitting(
            [
                form(&head, Some(&label), &long),
                form(&head, Some(&label), &short),
                form(&head, None, &short),
                form(&turn, None, &short),
            ],
            width,
        )
    }
}

/// The tokens column's words: the count, or `?` when no count covers the node.
fn tokens_text(tokens: Option<Tokens>) -> String {
    tokens.map_or_else(|| "?".to_owned(), format_tokens)
}

/// The price column's words and role: `here`, `warm`, `warm, re-read up to 1.0k`, `re-read up to 6.2k`,
/// `re-read up to 6.2k ~ 3 s`, or `re-read ?` when the core has no reuse fact for the node (it stays in the tree,
/// reachable; the footer says "price unknown"). The cold colour is for a price the engine reads again more than it
/// keeps, as the session list says it ([`Price::cost`]).
fn price_text(price: Price, active: bool) -> (String, Role) {
    if active {
        return ("here".to_owned(), Role::Hot);
    }
    match price.cost() {
        Cost::Warm(Tail::Nothing) => ("warm".to_owned(), Role::Accent),
        Cost::Warm(Tail::Reads(reread)) => (
            format!("warm, re-read {}", at_most(reread.tokens)),
            Role::Accent,
        ),
        Cost::Cold(reread) => {
            let secs = reread
                .seconds
                .map_or(String::new(), |s| format!(" ~ {s} s"));
            (
                format!("re-read {}{secs}", at_most(reread.tokens)),
                Role::Cold,
            )
        }
        Cost::Unknown => ("re-read ?".to_owned(), Role::Dim),
    }
}

fn price_line(price: Price, active: bool, palette: Palette) -> Line {
    let (text, role) = price_text(price, active);
    Line::styled(&text, palette.style(role))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Tokens;
    use crate::style::{Depth, Theme};

    fn node(id: u64, parent: Option<u64>, label: &str, turn: u32, reread: u64) -> TreeNode {
        TreeNode {
            id: NodeId(id),
            parent: parent.map(NodeId),
            label: label.to_owned(),
            turn,
            tokens: Some(Tokens(u64::from(turn) * 1_000)),
            price: Price {
                reread: Some(Tokens(reread)),
                kept: None,
                seconds: None,
            },
            prompt: Some(format!("{label}, please")),
        }
    }

    fn sample() -> TreeModel {
        let mut model = TreeModel::default();
        model.set(TreeSnapshot {
            nodes: vec![
                node(1, None, "start", 1, 0),
                node(2, Some(1), "plan", 2, 0),
                node(3, Some(2), "try a", 3, 6_200),
                node(4, Some(2), "try b", 3, 0),
                node(5, Some(1), "side idea", 2, 900),
            ],
            active: NodeId(4),
        });
        model
    }

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    #[test]
    fn rows_come_in_display_order_with_guides() {
        let model = sample();
        let shown: Vec<String> = model
            .rows
            .iter()
            .map(|r| format!("{}{}", r.guides, model.snapshot.nodes[r.node].label))
            .collect();
        assert_eq!(
            shown,
            ["start", "├─plan", "│ ├─try a", "│ └─try b", "└─side idea"],
            "a tree with the last child closing its branch"
        );
    }

    #[test]
    fn breadcrumb_keeps_the_active_end() {
        let model = sample();
        assert_eq!(
            model.breadcrumb(40, palette(), None).plain(),
            "start › plan › try b",
            "the path from the root to the active node"
        );
        assert_eq!(
            model.breadcrumb(16, palette(), None).plain(),
            "… › plan › try b",
            "the root goes first when room is short"
        );
        assert_eq!(
            model.breadcrumb(6, palette(), None).plain(),
            "try b",
            "the active node is the last to go"
        );
        assert!(
            model.breadcrumb(3, palette(), None).width() <= 3,
            "and it is cut rather than overflow"
        );
    }

    fn moved_on(active: u64) -> TreeSnapshot {
        TreeSnapshot {
            nodes: vec![
                node(1, None, "start", 1, 0),
                node(2, Some(1), "plan", 2, 0),
                node(3, Some(2), "try a", 3, 6_200),
                node(4, Some(2), "try b", 3, 0),
                node(5, Some(1), "side idea", 2, 900),
                node(6, Some(1), "plan again", 2, 0),
            ],
            active: NodeId(active),
        }
    }

    #[test]
    fn a_selection_nobody_moved_follows_the_active_node_into_a_new_snapshot() {
        let mut model = sample();
        model.select_active();
        model.set(moved_on(6));
        assert_eq!(
            model.selected_id(),
            Some(NodeId(6)),
            "the overlay was opened before the run's snapshot came: it is on the new turn, not the old one"
        );
    }

    #[test]
    fn a_selection_the_person_moved_stays_on_its_node_in_a_new_snapshot() {
        let mut model = sample();
        model.select_active();
        model.move_selection(false);
        let chosen = model.selected_id();
        model.set(moved_on(6));
        assert_eq!(
            (chosen, model.selected_id()),
            (Some(NodeId(3)), Some(NodeId(3))),
            "a row the person chose is kept, whatever became active"
        );
    }

    #[test]
    fn selection_starts_on_the_active_node_and_stays_in_range() {
        let mut model = sample();
        model.select_active();
        assert_eq!(
            model.selected_id(),
            Some(NodeId(4)),
            "the overlay opens on the active node"
        );
        model.move_selection(true);
        model.move_selection(true);
        assert_eq!(
            model.selected_id(),
            Some(NodeId(5)),
            "down stops at the last row"
        );
        for _ in 0..9 {
            model.move_selection(false);
        }
        assert_eq!(
            model.selected_id(),
            Some(NodeId(1)),
            "up stops at the first row"
        );
    }

    #[test]
    fn overlay_shows_the_price_of_each_node() {
        let mut model = sample();
        model.select_active();
        model.move_selection(false);
        let mut buf = Buffer::new(64, 9);
        model.draw(&mut buf, palette());
        let text: Vec<String> = (0..9).map(|y| buf.row_text(y)).collect();
        assert!(
            text.iter()
                .any(|l| l.contains("try a") && l.contains("re-read up to 6.2k")),
            "the row of a cold node shows its price: {text:?}"
        );
        assert!(
            text.iter()
                .any(|l| l.contains("try b") && l.ends_with("here")),
            "the active node says it is here: {text:?}"
        );
        assert_eq!(
            text.last().map(String::as_str),
            Some("⏎ switches to turn 3 · try a · re-reads up to 6.2k tokens"),
            "the selected move is said in words"
        );
        let footer = |width: u16| {
            let mut buf = Buffer::new(width, 9);
            model.draw(&mut buf, palette());
            buf.row_text(8)
        };
        assert_eq!(
            footer(44),
            "⏎ switches to turn 3 · re-reads up to 6.2k",
            "a narrow footer drops the label and the price's words, never cuts a number"
        );
        assert_eq!(footer(30), "⏎ turn 3 · re-reads up to 6.2k");
    }
    /// The prices the engine can report for a node: every reread count against every kept count, and the sentinel zero.
    fn price_grid() -> Vec<Price> {
        let mut grid = Vec::new();
        for reread in [None, Some(0), Some(1_000), Some(5_000)] {
            for kept in [None, Some(0), Some(1_000), Some(5_000), Some(9_000)] {
                grid.push(Price {
                    reread: reread.map(Tokens),
                    kept: kept.map(Tokens),
                    seconds: Some(3),
                });
            }
        }
        grid
    }

    #[test]
    fn the_tree_says_warm_where_the_session_list_does_for_every_price() {
        use crate::event::Held;
        let model = sample();
        for price in price_grid() {
            let (column, role) = price_text(price, false);
            let warm = price.held() == Held::Warm;
            assert_eq!(
                column.starts_with("warm"),
                warm,
                "{price:?}: the column says `{column}`, the price is {:?}",
                price.held()
            );
            assert_eq!(
                role == Role::Cold,
                price.held() == Held::Cold,
                "{price:?}: the cold colour is for what has to be read again, not for a warm engine"
            );
            let mut moved = node(9, Some(1), "elsewhere", 9, 0);
            moved.price = price;
            let footer = model.detail(&moved, 120, palette()).plain();
            // The words of a warm engine, as the session list's footer has them: it holds the session, or keeps it and
            // reads a tail; a cold one says only what it reads again.
            let said_warm = ["warm", "holds it", "keeps it"]
                .iter()
                .any(|word| footer.contains(word));
            assert_eq!(
                said_warm,
                warm,
                "{price:?}: the footer says `{footer}`, the price is {:?}",
                price.held()
            );
        }
    }
}
