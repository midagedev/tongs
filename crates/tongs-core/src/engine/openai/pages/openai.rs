use super::fields;
use super::{Page, Unreadable};
use crate::engine::openai::status::Route;
use crate::units::Tokens;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Models(pub(crate) Vec<String>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputTokens(pub(crate) Option<Tokens>);

impl Page for Models {
    const ROUTE: Route = Route::Models;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        fields::list(top, "data")?
            .iter()
            .map(|entry| {
                entry
                    .as_object()
                    .and_then(|item| fields::text(item, "id"))
                    .ok_or(Unreadable::Missing { field: "id" })
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl Page for InputTokens {
    const ROUTE: Route = Route::InputTokens;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        Ok(Self(fields::tokens(top, "input_tokens")))
    }
}
