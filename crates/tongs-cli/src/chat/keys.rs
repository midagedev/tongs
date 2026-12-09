//! Who gets a key. The UI owns nearly all of them: the composer, the tree overlay, the prompt's answers, the queue and
//! the stop. The chat keeps two of its own, taken before the UI sees the key:
//!
//! 1. **A second Ctrl-C while a cancel lands** quits as soon as the run has ended, whatever is open.
//! 2. **`r` in the tree** retries the answer at the selected node. The route reads the selection from the UI
//!    ([`tongs_tui::Ui::tree_selection`]), which names a node only while the tree itself is open, so `r` never reaches
//!    an approval card, and the UI is never fed a key it would read as a decision.
//!
//! Every other key goes to the UI, whose rule is: an open overlay first (the tree: arrows move, Enter goes to the
//! node, `e` edits its turn's message; the session list: arrows move, Enter resumes the session; Esc closes), then an open prompt (`y` allows once, `a` always, `n` or Esc
//! rejects, after a short arming), then the running turn (Esc or Ctrl-C stops it, Enter queues the composer's text,
//! which is sent when the turn ends), then the composer.
//!
//! The rule is a pure function of the key and two facts, so it is tested here without a terminal.

use tongs_tui::{Key, KeyCode, NodeId};

/// The keys `tongs chat --help` lists.
pub(crate) const KEYS: [(&str, &str); 13] = [
    (
        "Ctrl-T",
        "the tree: arrows move, Enter goes there, Esc closes",
    ),
    (
        "e",
        "the tree: edit the turn's message and send it as a branch",
    ),
    ("r", "the tree: retry the answer at the node"),
    (
        "Ctrl-O",
        "the saved sessions: arrows move, Enter resumes one in this chat's place, Esc closes",
    ),
    ("y", "an approval: allow this call once"),
    (
        "a",
        "an approval: allow it always (the exact command, or the tool in this folder)",
    ),
    ("n, Esc", "an approval: reject it; the model is told"),
    (
        "Esc, Ctrl-C",
        "stop the running turn; the answer so far is kept and marked",
    ),
    (
        "Enter",
        "send; while a turn runs, queue it to send when the turn ends (Esc gives it back)",
    ),
    (
        "Up",
        "on an empty composer: take the last queued message back",
    ),
    ("Alt-Enter, Ctrl-J", "a new line in the composer"),
    ("Ctrl-Y", "copy the last answer (OSC 52)"),
    (
        "Ctrl-C twice, Ctrl-D",
        "quit, after stopping a running turn",
    ),
];

/// Where the run is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Turn {
    /// No run is on.
    #[default]
    Idle,
    /// A run is on.
    Running,
    /// A run is on and its cancel has been asked for.
    Cancelling,
}

/// What the router knows when a key comes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    /// The node the open tree has selected; `None` when the tree is not open.
    pub(crate) tree: Option<NodeId>,
    /// Where the run is.
    pub(crate) turn: Turn,
}

/// Where a key goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// To the UI, as it is.
    Ui,
    /// Retry the answer at this node.
    Retry(NodeId),
    /// Quit once the run has ended.
    Quit,
}

/// Where `key` goes, by the rule in the module's docs.
pub(crate) fn route(key: Key, facts: Facts) -> Route {
    if key == Key::ctrl('c') && facts.turn == Turn::Cancelling {
        return Route::Quit;
    }
    let plain = !key.mods.ctrl && !key.mods.alt;
    match facts.tree {
        Some(node) if plain && matches!(key.code, KeyCode::Char('r' | 'R')) => Route::Retry(node),
        Some(_) | None => Route::Ui,
    }
}

#[cfg(test)]
mod tests;
