//! Who gets a key. Three things want keys at once: an open prompt (the approval asked of the person), the running
//! turn (its cancel), and the composer (the text being typed). The rule is that order:
//!
//! 0. **A second Ctrl-C while a cancel lands** quits as soon as the run has ended, whatever is open.
//! 1. **An open prompt first.** While an approval is asked, `y` or Enter allows once, `a` allows always, `n` or Esc
//!    rejects, Ctrl-C cancels the turn; every other key waits (the UI's prompt ignores it).
//! 2. **Then the running turn's cancel.** Esc or Ctrl-C cancels it, whatever the composer holds. Enter does not send while a run is on: it queues the
//!    composer's text, which is sent when the run ends by itself (a cancel or a failure leaves it in the composer).
//! 3. **Then the composer**, which takes every other key; with no run on, Enter sends, Ctrl-C clears the text or, on
//!    an empty composer, quits, and Ctrl-D on an empty composer quits.
//!
//! The rule is a pure function of the key and three facts, so it is tested here without a terminal.

use tongs_tui::{Key, KeyCode};

/// The keys `tongs chat --help` lists, in the order of the rule.
pub(crate) const KEYS: [(&str, &str); 8] = [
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

/// What the router knows when a key comes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    /// An approval is asked of the person.
    pub(crate) asking: bool,
    /// A run is on.
    pub(crate) running: bool,
    /// The running turn's cancel has been asked for, and the run has not ended yet.
    pub(crate) cancelling: bool,
}

/// Where a key goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// To the UI, as it is: the prompt's keys, or the composer's.
    Ui(Key),
    /// The prompt's "allow always".
    Always,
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
    if ctrl_c && facts.running && facts.cancelling {
        return Route::Quit;
    }
    if facts.asking {
        let always = plain && matches!(key.code, KeyCode::Char('a' | 'A'));
        return if always {
            Route::Always
        } else {
            Route::Ui(key)
        };
    }
    if facts.running {
        if ctrl_c || key.code == KeyCode::Esc {
            return Route::Cancel;
        }
        if key.code == KeyCode::Enter && plain {
            return Route::Queue;
        }
    }
    Route::Ui(key)
}

#[cfg(test)]
mod tests;
