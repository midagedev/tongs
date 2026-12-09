//! Who gets a key. Four things want keys at once: the tree overlay, an open prompt (the approval asked of the
//! person), the running turn (its cancel), and the composer (the text being typed). The rule is that order:
//!
//! 0. **A second Ctrl-C while a cancel lands** quits as soon as the run has ended, whatever is open.
//! 1. **The tree overlay first.** While it is open, every key is its own: arrows move, Enter goes to the node (on a
//!    user message: edit it and send again), `r` retries the answer at the node, Esc closes it.
//! 2. **Then an open prompt.** While an approval is asked, `y` or Enter allows once, `a` allows always, `n` or Esc
//!    rejects, Ctrl-C cancels the turn; every other key waits (the UI's prompt ignores it).
//! 3. **Then the running turn's cancel.** Esc or Ctrl-C cancels it, whatever the composer holds. Enter does not send
//!    while a run is on: it queues the composer's text, which is sent when the run ends by itself (a cancel or a
//!    failure leaves it in the composer).
//! 4. **Then the composer**, which takes every other key; with no run on, Enter sends, Ctrl-C clears the text or, on
//!    an empty composer, quits, Ctrl-D on an empty composer quits, and Ctrl-T opens the tree.
//!
//! The rule is a pure function of the key and four facts, so it is tested here without a terminal. The UI keeps
//! whether its overlay is open to itself; [`overlay_after`] follows its rule.

use tongs_tui::{Key, KeyCode};

/// The keys `tongs chat --help` lists, in the order of the rule.
pub(crate) const KEYS: [(&str, &str); 10] = [
    (
        "Ctrl-T",
        "the tree: arrows move, Enter goes there (on a message: edit it and send again), Esc closes",
    ),
    ("r", "the tree: retry the answer at the node"),
    ("y, Enter", "an approval: allow this call once"),
    (
        "a",
        "an approval: allow it always (the exact command, or the tool in this folder)",
    ),
    ("n, Esc", "an approval: reject it; the model is told"),
    (
        "Esc, Ctrl-C",
        "cancel the running turn; the answer so far is kept and marked",
    ),
    ("Enter", "send; while a turn runs, send when it ends"),
    ("Alt-Enter, Ctrl-J", "a new line in the composer"),
    ("Ctrl-Y", "copy the last answer (OSC 52)"),
    (
        "Ctrl-C twice, Ctrl-D",
        "quit, after cancelling a running turn",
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
    /// The tree overlay is open.
    pub(crate) overlay: bool,
    /// An approval is asked of the person.
    pub(crate) asking: bool,
    /// Where the run is.
    pub(crate) turn: Turn,
}

/// Where a key goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// To the UI, as it is: the prompt's keys, or the composer's.
    Ui(Key),
    /// The prompt's "allow always".
    Always,
    /// The overlay's "retry the answer at the node".
    Retry,
    /// Cancel the running turn.
    Cancel,
    /// Send the composer's text when the run ends.
    Queue,
    /// Quit once the run has ended.
    Quit,
}

/// Where `key` goes, by the rule in the module's docs.
pub(crate) fn route(key: Key, facts: Facts) -> Route {
    let ctrl_c = key.mods.ctrl && key.code == KeyCode::Char('c');
    let plain = !key.mods.ctrl && !key.mods.alt;
    if ctrl_c && facts.turn == Turn::Cancelling {
        return Route::Quit;
    }
    if facts.overlay {
        let retry = plain && matches!(key.code, KeyCode::Char('r' | 'R'));
        return if retry { Route::Retry } else { Route::Ui(key) };
    }
    if facts.asking {
        let always = plain && matches!(key.code, KeyCode::Char('a' | 'A'));
        return if always {
            Route::Always
        } else {
            Route::Ui(key)
        };
    }
    if facts.turn != Turn::Idle {
        if ctrl_c || key.code == KeyCode::Esc {
            return Route::Cancel;
        }
        if key.code == KeyCode::Enter && plain {
            return Route::Queue;
        }
    }
    Route::Ui(key)
}

/// Whether the UI's tree overlay is open after it took `key`, by the UI's own rule: Ctrl-T opens it when no prompt is
/// asked and there is a tree to show; Enter, Esc, `q`, `t` or `c` closes it.
pub(crate) const fn overlay_after(key: Key, open: bool, asking: bool, tree: bool) -> bool {
    if open {
        return !matches!(
            key.code,
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q' | 't' | 'c')
        );
    }
    !asking && tree && key.mods.ctrl && matches!(key.code, KeyCode::Char('t'))
}

/// Whether `key`, taken by the composer, may leave text in it: a character, a tab or a new line. A key that removes
/// text is not counted, so the answer errs towards "there may be text".
pub(crate) const fn writes(key: Key) -> bool {
    match key.code {
        KeyCode::Char('j') if key.mods.ctrl => true,
        KeyCode::Char(_) => !key.mods.ctrl && !key.mods.alt,
        KeyCode::Enter => key.mods.alt,
        KeyCode::Tab => true,
        KeyCode::Backspace
        | KeyCode::Delete
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Up
        | KeyCode::Down
        | KeyCode::Home
        | KeyCode::End
        | KeyCode::PageUp
        | KeyCode::PageDown
        | KeyCode::Esc => false,
    }
}

#[cfg(test)]
mod tests;
