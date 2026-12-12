//! The model a server says answered, against the one the request asked for.
//!
//! A response names its model on every chunk. Most of the time it is the name that was sent; a router, a hosted API that
//! adds a version to the name, or a silent swap names another. Each answer's name is in the journal and in the
//! `turn_ended` event; what a person at a terminal or a program reading `--json` is also owed is one named line, so a
//! difference is seen without reading every event. It is a notice, never an error: the session goes on.

use tongs_core::engine::ModelName;

/// Whether this session has already said that the server answers with another model than the one asked for.
#[derive(Debug, Default)]
pub(crate) struct ServedAs {
    told: bool,
}

impl ServedAs {
    /// The line to say now, when `said` (the model an answer named) is not `asked` (the model the request named) and
    /// the session has not said so yet; `None` for an answer that matches, for one that names none, and for every
    /// answer after the first that differed.
    pub(crate) fn note(&mut self, asked: &str, said: Option<&ModelName>) -> Option<String> {
        let said = said?.as_str();
        if self.told || said == asked {
            return None;
        }
        self.told = true;
        Some(format!(
            "model_served_differs: the server answered as {said}, not the {asked} that was asked for — it may route requests or have swapped the model; every answer's model is in the journal and in the turn_ended event, and this line is said once a session"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::ServedAs;
    use tongs_core::engine::ModelName;

    #[test]
    fn the_first_answer_of_another_model_is_said_once_and_a_matching_or_nameless_one_never() {
        let (same, other) = (ModelName::new("glm-5.4"), ModelName::new("glm-5.3"));
        let mut served = ServedAs::default();
        assert_eq!(
            served.note("glm-5.4", None),
            None,
            "a server that names none says nothing"
        );
        assert_eq!(
            served.note("glm-5.4", Some(&same)),
            None,
            "the same name says nothing"
        );
        let line = served
            .note("glm-5.4", Some(&other))
            .expect("another name is said");
        assert!(
            line.starts_with("model_served_differs: the server answered as glm-5.3, not the glm-5.4 that was asked for"),
            "{line}"
        );
        assert_eq!(served.note("glm-5.4", Some(&other)), None, "once a session");
        assert_eq!(
            served.note("glm-5.4", Some(&ModelName::new("third"))),
            None,
            "even for a third name"
        );
    }
}
