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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VersionPage {
    pub(crate) version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OllamaVersion {
    pub version: String,
}

impl OllamaVersion {
    pub(crate) fn of(page: VersionPage) -> Result<Self, Unreadable> {
        let version = page.version.ok_or(Unreadable::Missing { field: VERSION })?;
        Ok(Self { version })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OllamaModel {
    pub name: String,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PsEntry {
    pub(crate) name: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) size: Option<Bytes>,
    pub(crate) size_vram: Option<Bytes>,
    pub(crate) expires_at: Option<String>,
    pub(crate) context_length: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ps {
    pub(crate) entries: Vec<PsEntry>,
    malformed: usize,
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

impl OllamaModels {
    pub(crate) fn of(ps: &Ps) -> Self {
        let models: Vec<OllamaModel> = ps
            .entries
            .iter()
            .filter_map(|entry| {
                Some(OllamaModel {
                    name: entry.name.clone()?,
                    size: entry.size,
                    size_vram: entry.size_vram,
                    expires_at: entry.expires_at.clone(),
                    context_length: entry.context_length,
                })
            })
            .collect();
        Self {
            unreadable: ps.malformed + (ps.entries.len() - models.len()),
            models,
        }
    }
}

impl Page for VersionPage {
    const ROUTE: Route = Route::OllamaVersion;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        Ok(Self {
            version: fields::text(top, VERSION),
        })
    }
}

fn ps_entry(entry: &Object) -> PsEntry {
    PsEntry {
        name: fields::text(entry, "name"),
        model: fields::text(entry, MODEL),
        size: fields::bytes(entry, SIZE),
        size_vram: fields::bytes(entry, SIZE_VRAM),
        expires_at: fields::text(entry, EXPIRES_AT),
        context_length: fields::tokens(entry, CONTEXT_LENGTH),
    }
}

impl Page for Ps {
    const ROUTE: Route = Route::OllamaPs;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let (entries, malformed) = fields::each(fields::list(top, "models")?, ps_entry);
        Ok(Self { entries, malformed })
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
            .map(|list| fields::each(list, lm_instance).0),
    }
}

impl Page for LmStudio {
    const ROUTE: Route = Route::LmStudioModels;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let (models, _) = fields::each(fields::list(top, "models")?, lm_model);
        Ok(Self { models })
    }
}
