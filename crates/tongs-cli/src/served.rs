use tongs_core::engine::ModelName;

#[derive(Debug, Default)]
pub(crate) struct ServedAs {
    told: bool,
}

impl ServedAs {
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
