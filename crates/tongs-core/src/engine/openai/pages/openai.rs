use super::fields;
use super::{Page, Unreadable};
use crate::engine::openai::status::Route;
use crate::units::Tokens;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Models {
    pub(crate) entries: Vec<Option<String>>,
}

impl Models {
    pub(crate) fn ids(&self) -> Result<Vec<String>, Unreadable> {
        self.entries
            .iter()
            .map(|id| id.clone().ok_or(Unreadable::Missing { field: "id" }))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputTokens {
    pub(crate) input_tokens: Option<Tokens>,
}

impl Page for Models {
    const ROUTE: Route = Route::Models;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let entries = fields::list(top, "data")?
            .iter()
            .map(|entry| entry.as_object().and_then(|item| fields::text(item, "id")))
            .collect();
        Ok(Self { entries })
    }
}

impl Page for InputTokens {
    const ROUTE: Route = Route::InputTokens;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        Ok(Self {
            input_tokens: fields::tokens(top, "input_tokens"),
        })
    }
}
