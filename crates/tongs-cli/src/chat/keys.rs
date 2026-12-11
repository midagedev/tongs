//! Who gets a key. The UI owns nearly all of them: the composer, the tree overlay, the prompt's answers, the queue and
//! the stop. The chat keeps two of its own, taken before the UI sees the key:
//!
//! 1. **A second Ctrl-C while a cancel lands** quits as soon as the run has ended, whatever is open.
//! 2. **`r` in the tree** retries the answer at the selected node. The route reads the selection from the UI
//!    ([`tongs_tui::Ui::tree_selection`]), which names a node only while the tree itself is open, so `r` never reaches
//!    an approval card, and the UI is never fed a key it would read as a decision. The UI also says whether the person
//!    moved the selection ([`tongs_tui::State::tree_chosen`]): a selection left where it opened means the answer where
//!    the conversation is, whatever node that is once the retry starts.
//!
//! 3. **Ctrl-T with no tree to show**: when no tree was read in this session and its last read failed (none is out),
//!    the chat shows why again instead of an empty overlay over that row.
//!
//! Every other key goes to the UI, whose rule is: an open overlay first (the tree: arrows move, Enter goes to the
//! node, `e` edits its turn's message; the session list: arrows move, Enter resumes the session; Esc closes), then an
//! open prompt (`y` allows once, `a` always, `n` rejects and Enter takes the selection, each after a short arming; Esc
//! rejects at once), then the running turn (Esc or Ctrl-C stops it, Enter queues the composer's text, which is sent
//! when the turn ends), then the composer.
//!
//! The rule is a pure function of the key and two facts, so it is tested here without a terminal.

use tongs_tui::{Key, KeyCode, Keys, NodeId};

/// The keys `tongs chat --help` lists.
pub(crate) const KEYS: [(&str, &str); 18] = [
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
    (
        "Shift-Tab",
        "the next mode: ask, edits, plan, ask (never all); the status line says which",
    ),
    ("y", "an approval: allow this call once"),
    (
        "a",
        "an approval: allow it always, on this branch: the exact command, that tool writing in the work folder, or that MCP tool (not offered for a protected path)",
    ),
    (
        "n",
        "an approval: reject it; the model is told (Esc does the same, at once)",
    ),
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
    (
        "@",
        "a file of the work folder: type @ and a few letters of its path; Tab writes the path in the text (Enter still sends what you typed), Ctrl-N and Ctrl-P pick another match, Esc closes the row",
    ),
    (
        "Ctrl-R",
        "search the prompts you sent before in this project: type to narrow, Ctrl-R for the next older one, Enter takes it, Esc puts back what you had typed",
    ),
    // The help is read where no terminal is asked: it names the keys that work in every terminal, and Shift-Enter as a
    // condition.
    (
        Keys::Legacy.newline().help,
        "a new line in the composer (Shift-Enter too, in a terminal that speaks the kitty keyboard protocol)",
    ),
    (
        "Tab",
        "after `/` and a few letters: write out the command that matches (`/help` lists them)",
    ),
    (
        "Ctrl-G",
        "write the message in your editor ($VISUAL, else $EDITOR), as /edit does; nothing is sent",
    ),
    (
        "Ctrl-Y",
        "copy the running turn's answer so far, or the last turn's, as an OSC 52 sequence; the bell when there is none",
    ),
    (
        "Ctrl-D, Ctrl-C",
        "quit from an empty composer, stopping a running turn first; Ctrl-C quits only when no turn runs, and clears text; a second Ctrl-C while a stop lands quits",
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

/// The open tree's selection, as the person left it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picked {
    /// Where the tree opened, on the node where the conversation is: it follows that node as the tree is read again.
    Here(NodeId),
    /// On a node the person moved it to.
    Chosen(NodeId),
}

/// What Ctrl-T does while the composer has the keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TreeKey {
    /// The UI opens the tree: the tree read, or an overlay that says it is being read while the first read is out.
    #[default]
    Opens,
    /// No tree was read in this session, the last read failed, and none is out: the chat shows why.
    Unread,
}

/// What the router knows when a key comes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    /// The open tree's selection; `None` when the tree is not open (or shows no node).
    pub(crate) tree: Option<Picked>,
    /// Where the run is.
    pub(crate) turn: Turn,
    /// What Ctrl-T does.
    pub(crate) tree_key: TreeKey,
}

/// Where a key goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// To the UI, as it is.
    Ui,
    /// Retry the answer the selection names.
    Retry(Picked),
    /// Quit once the run has ended.
    Quit,
    /// Show why there is no tree to open.
    Unread,
}

/// Where `key` goes, by the rule in the module's docs.
pub(crate) fn route(key: Key, facts: Facts) -> Route {
    if key == Key::ctrl('c') && facts.turn == Turn::Cancelling {
        return Route::Quit;
    }
    if key == Key::ctrl('t') && facts.tree_key == TreeKey::Unread {
        return Route::Unread;
    }
    let plain = !key.mods.ctrl && !key.mods.alt;
    match facts.tree {
        Some(picked) if plain && matches!(key.code, KeyCode::Char('r' | 'R')) => {
            Route::Retry(picked)
        }
        Some(_) | None => Route::Ui,
    }
}

#[cfg(test)]
mod tests;
