//! Whether the composer is lent to the person's editor, and what it was lent with.
//!
//! While the editor has the text the composer is not the person's to type in: it takes no key and no paste, and when
//! the editor is done the text it brings back is put where the composer's text was. What the composer held when it
//! was lent is what lets that be done without losing anything: if the composer changed meanwhile (a stopped turn gave
//! its queued messages back to it) the edited text goes after what it holds now.

/// The composer, lent or not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Lent {
    /// The composer is the person's.
    #[default]
    Held,
    /// The editor has the text the composer held, which is this.
    Out {
        /// What the composer held when it was lent.
        given: String,
    },
}

/// What putting the editor's text back asks of the composer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Put {
    /// Nothing is lent: the event that asked is stray, and does nothing.
    Stray,
    /// The composer holds what it was lent with, or nothing came back to put: it holds the text, replacing its own.
    Replace(String),
    /// The composer changed while it was lent: the text goes after what it holds, on a line of its own.
    After(String),
    /// What came back is what was lent: the composer keeps what it holds now.
    Keep,
}

impl Lent {
    /// The state after the composer was lent with `text`, which is what it held.
    pub(crate) fn lend(text: &str) -> Lent {
        Lent::Out {
            given: text.to_owned(),
        }
    }

    /// Whether the editor has the composer.
    pub(crate) const fn is_out(&self) -> bool {
        match self {
            Lent::Held => false,
            Lent::Out { .. } => true,
        }
    }

    /// The composer is taken back, holding `now`: what to do with the `text` that came back, or with nothing
    /// (`None`: it came back unchanged).
    pub(crate) fn take_back(self, now: &str, text: Option<String>) -> Put {
        match (self, text) {
            (Lent::Held, _) => Put::Stray,
            (Lent::Out { .. }, None) => Put::Keep,
            (Lent::Out { given }, Some(text)) if text == given => Put::Keep,
            (Lent::Out { given }, Some(text)) if given == now => Put::Replace(text),
            (Lent::Out { .. }, Some(text)) => Put::After(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_composer_takes_back_what_the_editor_brought_by_what_it_held_when_it_was_lent() {
        let out = || Lent::lend("draft");
        assert_eq!(
            out().take_back("draft", Some("edited".into())),
            Put::Replace("edited".into())
        );
        assert_eq!(out().take_back("draft", None), Put::Keep);
        assert_eq!(
            out().take_back("queued\ndraft", None),
            Put::Keep,
            "unchanged: the composer's own text stays"
        );
        assert_eq!(
            out().take_back("draft", Some("draft".into())),
            Put::Keep,
            "what came back is what was lent"
        );
        assert_eq!(
            out().take_back("queued", Some("edited".into())),
            Put::After("edited".into()),
            "the composer changed meanwhile: both are kept"
        );
        assert_eq!(Lent::Held.take_back("x", Some("y".into())), Put::Stray);
    }

    #[test]
    fn only_a_lent_composer_is_out() {
        assert!(!Lent::Held.is_out());
        assert!(Lent::lend("").is_out());
    }
}
