use tongs_tui::{Key, KeyCode, Keys, NodeId};

pub(crate) const KEYS: [(&str, &str); 20] = [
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
        "?",
        "on an empty composer: the keys, as a short card; `help`, `exit`, `quit` and `:q` typed alone are `/help` and `/quit`",
    ),
    (
        "Ctrl-D",
        "quit from an empty composer, stopping a running turn first",
    ),
    (
        "Ctrl-C",
        "stop a running turn; clear the text in the composer; close an open menu or view; on an idle chat with an empty composer the first press asks `Ctrl-C again to quit` and a second within a second quits (any other key takes the question back); a second Ctrl-C while a stop lands quits",
    ),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Turn {
    #[default]
    Idle,
    Running,
    Cancelling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picked {
    Here(NodeId),
    Chosen(NodeId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TreeKey {
    #[default]
    Opens,
    Unread,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) tree: Option<Picked>,
    pub(crate) turn: Turn,
    pub(crate) tree_key: TreeKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Ui,
    Retry(Picked),
    Quit,
    Unread,
}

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
