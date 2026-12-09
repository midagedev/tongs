//! The conversation tree: a model of the core's snapshot, the breadcrumb of the active path, and the overlay that shows
//! every node with the price of moving to it.

use crate::buffer::Buffer;
use crate::event::{NodeId, Price, TreeNode, TreeSnapshot};
use crate::meter::format_tokens;
use crate::style::{Palette, Role};
use crate::text::Line;
use crate::width::display_width;
use std::collections::BTreeMap;

/// One displayed row of the tree.
#[derive(Debug)]
struct TreeRow {
    node: usize,
    guides: String,
    on_path: bool,
}

/// The tree and the overlay's selection.
#[derive(Debug, Default)]
pub(crate) struct TreeModel {
    snapshot: TreeSnapshot,
    selected: usize,
}

impl TreeModel {
    pub(crate) fn is_empty(&self) -> bool {
        self.snapshot.nodes.is_empty()
    }

    /// Takes a new snapshot; the selection stays on the same node when it is still there.
    pub(crate) fn set(&mut self, snapshot: TreeSnapshot) {
        let keep = self.selected_id();
        self.snapshot = snapshot;
        self.selected = keep
            .and_then(|id| {
                self.rows()
                    .iter()
                    .position(|row| self.id_of(row) == Some(id))
            })
            .unwrap_or(0);
    }

    fn id_of(&self, row: &TreeRow) -> Option<NodeId> {
        self.snapshot.nodes.get(row.node).map(|node| node.id)
    }

    /// The nodes from the root to the active one.
    fn path(&self) -> Vec<&TreeNode> {
        let by_id: BTreeMap<NodeId, &TreeNode> = self
            .snapshot
            .nodes
            .iter()
            .map(|node| (node.id, node))
            .collect();
        let mut path = Vec::new();
        let mut at = by_id.get(&self.snapshot.active).copied();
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
    fn rows(&self) -> Vec<TreeRow> {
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
        let on_path: Vec<NodeId> = self.path().iter().map(|node| node.id).collect();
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
                "└─ "
            } else {
                "├─ "
            };
            rows.push(TreeRow {
                node: index,
                guides: format!("{guides}{connector}"),
                on_path: on_path.contains(&node.id),
            });
            let child_guides = if is_root {
                String::new()
            } else {
                format!("{guides}{}", if last { "   " } else { "│  " })
            };
            let kids = children.get(&Some(node.id)).cloned().unwrap_or_default();
            for (n, kid) in kids.iter().rev().enumerate() {
                stack.push((*kid, child_guides.clone(), false, n == 0));
            }
        }
        rows
    }

    pub(crate) fn selected_id(&self) -> Option<NodeId> {
        self.rows()
            .get(self.selected)
            .and_then(|row| self.id_of(row))
    }

    /// Opens the overlay with the selection on the active node.
    pub(crate) fn select_active(&mut self) {
        let active = self.snapshot.active;
        self.selected = self
            .rows()
            .iter()
            .position(|row| self.id_of(row) == Some(active))
            .unwrap_or(0);
    }

    pub(crate) fn move_selection(&mut self, down: bool) {
        let last = self.rows().len().saturating_sub(1);
        self.selected = if down {
            (self.selected + 1).min(last)
        } else {
            self.selected.saturating_sub(1)
        };
    }

    /// The path as one line that fits: `a › b › c`, the leftmost segments dropped for `…` as the width shrinks.
    pub(crate) fn breadcrumb(&self, width: u16, palette: Palette) -> Line {
        let labels: Vec<&str> = self.path().iter().map(|node| node.label.as_str()).collect();
        let build = |from: usize| {
            let mut line = Line::new();
            if from > 0 {
                line.push_text("… › ", palette.style(Role::Dim));
            }
            for (i, label) in labels.iter().enumerate().skip(from) {
                if i > from {
                    line.push_text(" › ", palette.style(Role::Dim));
                }
                let role = if i + 1 == labels.len() {
                    Role::Accent
                } else {
                    Role::Dim
                };
                line.push_text(label, palette.style(role));
            }
            line
        };
        let fitted = (0..labels.len())
            .map(build)
            .find(|line| line.width() <= width);
        fitted.unwrap_or_else(|| {
            let active = labels.last().copied().unwrap_or("");
            Line::styled(active, palette.style(Role::Accent)).truncated(width)
        })
    }

    /// Draws the overlay over the whole buffer: a title, the tree with the selected row in view, and the price of the
    /// selected move in words.
    pub(crate) fn draw(&self, buf: &mut Buffer, palette: Palette) {
        let (w, h) = (buf.width(), buf.height());
        if h == 0 || w == 0 {
            return;
        }
        let rows = self.rows();
        let title = Line::styled("tree", palette.style(Role::Accent).bold());
        let mut head = title;
        head.push_text("  ↑↓ move · ⏎ switch · esc close", palette.style(Role::Dim));
        buf.put_line(0, 0, &head.truncated(w), w);
        let list_h = if h >= 3 { h - 2 } else { h.saturating_sub(1) };
        let first_y = 1u16;
        let start = self
            .selected
            .saturating_sub(usize::from(list_h) / 2)
            .min(rows.len().saturating_sub(usize::from(list_h)));
        for (slot, (index, row)) in rows
            .iter()
            .enumerate()
            .skip(start)
            .take(usize::from(list_h))
            .enumerate()
        {
            let Some(node) = self.snapshot.nodes.get(row.node) else {
                continue;
            };
            let y = first_y + u16::try_from(slot).unwrap_or(0);
            let selected = index == self.selected;
            let active = node.id == self.snapshot.active;
            let mut line = Line::styled(
                if selected { "› " } else { "  " },
                palette.style(Role::Accent),
            );
            let guides = if display_width(&row.guides) > w / 2 {
                let keep = usize::from(w / 2).saturating_sub(1);
                let tail: String = row
                    .guides
                    .chars()
                    .rev()
                    .take(keep)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                format!("…{tail}")
            } else {
                row.guides.clone()
            };
            line.push_text(&guides, palette.style(Role::Dim));
            let glyph = if active { "● " } else { "○ " };
            let glyph_role = if row.on_path { Role::Accent } else { Role::Dim };
            line.push_text(glyph, palette.style(glyph_role));
            let label_role = if row.on_path { Role::Text } else { Role::Dim };
            let price = if active {
                "here".to_owned()
            } else {
                price_words(node.price)
            };
            let price_w = display_width(&price);
            let room = w.saturating_sub(line.width()).saturating_sub(price_w + 2);
            let label =
                Line::styled(&node.label, palette.style(label_role)).truncated(if room >= 4 {
                    room
                } else {
                    w.saturating_sub(line.width())
                });
            line.append(&label);
            buf.put_line(0, y, &line, w);
            if room >= 4 {
                let price_role = if active {
                    Role::Accent
                } else if node.price.reread.0 == 0 {
                    Role::Ok
                } else {
                    Role::Warn
                };
                buf.put_line(
                    w.saturating_sub(price_w),
                    y,
                    &Line::styled(&price, palette.style(price_role)),
                    w,
                );
            }
        }
        if h >= 3 {
            let detail = rows
                .get(self.selected)
                .and_then(|row| self.snapshot.nodes.get(row.node))
                .map(|node| {
                    let active = node.id == self.snapshot.active;
                    if active {
                        format!("turn {} is where the conversation is now", node.turn)
                    } else {
                        format!(
                            "switching to turn {} {}",
                            node.turn,
                            price_sentence(node.price)
                        )
                    }
                });
            if let Some(text) = detail {
                buf.put_line(
                    0,
                    h - 1,
                    &Line::styled(&text, palette.style(Role::Dim)).truncated(w),
                    w,
                );
            }
        }
    }
}

/// `warm`, `re-read 6.2k`, `re-read 6.2k ≈ 3 s`.
fn price_words(price: Price) -> String {
    if price.reread.0 == 0 {
        return "warm".to_owned();
    }
    let secs = price.seconds.map_or(String::new(), |s| format!(" ≈ {s} s"));
    format!("re-read {}{secs}", format_tokens(price.reread))
}

fn price_sentence(price: Price) -> String {
    if price.reread.0 == 0 {
        return "re-reads nothing: the engine still holds it".to_owned();
    }
    let secs = price.seconds.map_or(String::new(), |s| format!(" ≈ {s} s"));
    format!("re-reads {} tokens{secs}", format_tokens(price.reread))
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
            price: Price {
                reread: Tokens(reread),
                seconds: None,
            },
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
            .rows()
            .iter()
            .map(|r| format!("{}{}", r.guides, model.snapshot.nodes[r.node].label))
            .collect();
        assert_eq!(
            shown,
            [
                "start",
                "├─ plan",
                "│  ├─ try a",
                "│  └─ try b",
                "└─ side idea"
            ],
            "a tree with the last child closing its branch"
        );
    }

    #[test]
    fn breadcrumb_keeps_the_active_end() {
        let model = sample();
        assert_eq!(
            model.breadcrumb(40, palette()).plain(),
            "start › plan › try b",
            "the path from the root to the active node"
        );
        assert_eq!(
            model.breadcrumb(16, palette()).plain(),
            "… › plan › try b",
            "the root goes first when room is short"
        );
        assert_eq!(
            model.breadcrumb(6, palette()).plain(),
            "try b",
            "the active node is the last to go"
        );
        assert!(
            model.breadcrumb(3, palette()).width() <= 3,
            "and it is cut rather than overflow"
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
        let mut buf = Buffer::new(50, 8);
        model.draw(&mut buf, palette());
        let text: Vec<String> = (0..8).map(|y| buf.row_text(y)).collect();
        assert!(
            text.iter()
                .any(|l| l.contains("try a") && l.contains("re-read 6.2k")),
            "the row of a cold node shows its price: {text:?}"
        );
        assert!(
            text.iter()
                .any(|l| l.contains("try b") && l.ends_with("here")),
            "the active node says it is here: {text:?}"
        );
        assert_eq!(
            text.last().map(String::as_str),
            Some("switching to turn 3 re-reads 6.2k tokens"),
            "the selected move is said in words"
        );
    }
}
