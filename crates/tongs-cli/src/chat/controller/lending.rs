//! Whom the terminal belongs to, and the one way bytes for it are made.
//!
//! While the person's editor has the terminal the chat writes nothing to it: a frame, a bell, a clipboard copy would
//! land on the editor's screen, and a write the terminal refuses ends the chat and kills the editor. That is held here by
//! a type and not by each place that wants to write: [`Written`], the bytes the controller asks the runtime to write
//! outside a frame, can be made only by [`Lending::write`], which makes none while the terminal is lent. A bell or a copy
//! asked for meanwhile is dropped. The person's keys are dropped meanwhile too (the editor has them), so a copy no more
//! outlives the editor than the key that asked for it, and a bell is a reply to a key that was the chat's.

/// Whom the terminal belongs to: the chat, or the person's editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lending {
    /// The chat draws on it and reads its keys.
    Ours,
    /// The editor has it: no frame is drawn, no tick is asked for, no byte is written, no key or paste is taken, an
    /// interrupt signal is the editor's (the terminal sent it to the editor too), and the chat does not end until the
    /// editor has.
    Lent(Told),
}

/// What the chat has said to the editor that has the terminal about a signal that ends the chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Told {
    /// Nothing: no such signal has come.
    Nothing,
    /// The first such signal was passed on, and the editor has not ended: the next kills it.
    Passed,
}

/// Bytes for the terminal outside a frame (the bell, a clipboard copy), made only by [`Lending::write`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Written(Vec<u8>);

impl Written {
    /// The bytes.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Lending {
    /// `bytes` for the terminal, or `None` while the editor has it: nothing is written to a lent terminal.
    pub(super) fn write(self, bytes: Vec<u8>) -> Option<Written> {
        match self {
            Lending::Ours => Some(Written(bytes)),
            Lending::Lent(_) => None,
        }
    }

    /// Whether the editor has the terminal.
    pub(super) const fn is_lent(self) -> bool {
        match self {
            Lending::Ours => false,
            Lending::Lent(_) => true,
        }
    }
}
