use super::fields;
use super::{Page, Unreadable};
use crate::engine::Released;
use crate::engine::openai::status::Route;
use crate::units::Tokens;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Models(pub(crate) Vec<String>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputTokens(pub(crate) Option<Tokens>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReleaseAnswer(pub(crate) Released);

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

impl Page for ReleaseAnswer {
    const ROUTE: Route = Route::CacheRelease;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let released = fields::within(top, "released");
        let freed = fields::within(top, "freed");
        let count = |object: Option<&fields::Object>, field: &str| {
            object
                .and_then(|object| fields::whole(object, field))
                .unwrap_or(0)
        };
        Ok(Self(Released {
            states: count(released, "states"),
            slots: count(released, "slots"),
            host_bytes: count(freed, "host_bytes"),
            slot_positions: count(freed, "slot_positions"),
            gave_back: fields::whole(top, "gave_back"),
            pending: fields::whole(top, "pending").unwrap_or(0),
        }))
    }
}
