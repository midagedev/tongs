use serde::Serialize;

use super::fields::{self, Object};
use super::{Page, Unreadable};
use crate::engine::openai::status::Route;
use crate::units::{Bytes, Tokens};

pub const VERSION: &str = "version";
pub const MODEL: &str = "model";
pub const SIZE: &str = "size";
pub const SIZE_VRAM: &str = "size_vram";
pub const EXPIRES_AT: &str = "expires_at";
pub const CONTEXT_LENGTH: &str = "context_length";

const LMSTUDIO_CONTEXT_LENGTH: &str = "context_length";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OllamaVersion {
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OllamaModel {
    pub name: String,
    #[serde(skip)]
    pub(crate) model: Option<String>,
    pub size: Option<Bytes>,
    pub size_vram: Option<Bytes>,
    pub expires_at: Option<String>,
    pub context_length: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OllamaModels {
    pub models: Vec<OllamaModel>,
    pub unreadable: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Show {
    pub(crate) serving_context_length: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LmInstance {
    pub(crate) id: Option<String>,
    pub(crate) context_length: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LmModel {
    pub(crate) key: Option<String>,
    pub(crate) loaded_instances: Option<Vec<LmInstance>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LmStudio {
    pub(crate) models: Vec<LmModel>,
}

impl Page for OllamaVersion {
    const ROUTE: Route = Route::OllamaVersion;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let version = fields::text(top, VERSION).ok_or(Unreadable::Missing { field: VERSION })?;
        Ok(Self { version })
    }
}

fn ollama_model(entry: &Object) -> Option<OllamaModel> {
    Some(OllamaModel {
        name: fields::text(entry, "name")?,
        model: fields::text(entry, MODEL),
        size: fields::bytes(entry, SIZE),
        size_vram: fields::bytes(entry, SIZE_VRAM),
        expires_at: fields::text(entry, EXPIRES_AT),
        context_length: fields::tokens(entry, CONTEXT_LENGTH),
    })
}

impl Page for OllamaModels {
    const ROUTE: Route = Route::OllamaPs;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let (models, unreadable) = fields::each(fields::list(top, "models")?, ollama_model);
        Ok(Self { models, unreadable })
    }
}

impl Page for Show {
    const ROUTE: Route = Route::OllamaShow;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        Ok(Self {
            serving_context_length: fields::tokens(top, "serving_context_length"),
        })
    }
}

fn lm_instance(instance: &Object) -> LmInstance {
    LmInstance {
        id: fields::text(instance, "id"),
        context_length: fields::within(instance, "config")
            .and_then(|config| fields::tokens(config, LMSTUDIO_CONTEXT_LENGTH)),
    }
}

fn lm_model(model: &Object) -> LmModel {
    LmModel {
        key: fields::text(model, "key"),
        loaded_instances: fields::items(model, "loaded_instances")
            .map(|list| fields::each(list, |item| Some(lm_instance(item))).0),
    }
}

impl Page for LmStudio {
    const ROUTE: Route = Route::LmStudioModels;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let (models, _) = fields::each(fields::list(top, "models")?, |item| Some(lm_model(item)));
        Ok(Self { models })
    }
}
