#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Lent {
    #[default]
    Held,
    Out {
        given: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Put {
    Stray,
    Replace(String),
    After(String),
    Keep,
}

impl Lent {
    pub(crate) fn lend(text: &str) -> Lent {
        Lent::Out {
            given: text.to_owned(),
        }
    }

    pub(crate) const fn is_out(&self) -> bool {
        match self {
            Lent::Held => false,
            Lent::Out { .. } => true,
        }
    }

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
