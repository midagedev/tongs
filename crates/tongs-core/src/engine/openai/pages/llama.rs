use serde::Serialize;

use super::fields::{self, Object};
use super::{Page, Unreadable};
use crate::engine::openai::status::Route;
use crate::units::{Bytes, Millis, Tokens};

pub const STATUS: &str = "status";
pub const N_DECODED: &str = "n_decoded";

const SLOT_N_CTX: &str = "n_ctx";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Health {
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SlotView {
    pub id: u64,
    pub is_processing: Option<bool>,
    pub n_ctx: Option<Tokens>,
    pub n_decoded: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SlotsView {
    pub slots: Vec<SlotView>,
    pub unreadable: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CacheRam {
    pub limit_bytes: Bytes,
    pub used_bytes: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheEntry {
    pub id: String,
    pub kind: Option<String>,
    pub tokens: Option<Tokens>,
    pub state: Option<String>,
    pub name: Option<String>,
    pub pinned: Option<bool>,
    pub age_ms: Option<Millis>,
    pub ttl_left_ms: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheView {
    pub ram: Option<CacheRam>,
    pub ttl_ms: Option<Millis>,
    pub entries: Vec<CacheEntry>,
    pub unreadable: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheFile {
    pub file: String,
    pub loadable: Option<bool>,
    pub reason: Option<String>,
    pub entries: Option<usize>,
    pub tokens: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheFilesView {
    pub files: Vec<CacheFile>,
    pub unreadable: usize,
    pub more: bool,
}

impl Page for Health {
    const ROUTE: Route = Route::Health;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let status = fields::text(top, STATUS).ok_or(Unreadable::Missing { field: STATUS })?;
        Ok(Self { status })
    }
}

fn slot_view(slot: &Object) -> Option<SlotView> {
    Some(SlotView {
        id: fields::whole(slot, "id")?,
        is_processing: fields::flag(slot, "is_processing"),
        n_ctx: fields::tokens(slot, SLOT_N_CTX),
        n_decoded: fields::within(slot, "next_token")
            .and_then(|next| fields::whole(next, N_DECODED)),
    })
}

impl Page for SlotsView {
    const ROUTE: Route = Route::Slots;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let (slots, unreadable) = fields::each(fields::array(&document)?, slot_view);
        Ok(Self { slots, unreadable })
    }
}

fn cache_entry(entry: &Object) -> Option<CacheEntry> {
    Some(CacheEntry {
        id: fields::text(entry, "id")?,
        kind: fields::text(entry, "kind"),
        tokens: fields::tokens(entry, "tokens"),
        state: fields::text(entry, "state"),
        name: fields::text(entry, "name"),
        pinned: fields::flag(entry, "pinned"),
        age_ms: fields::seconds(entry, "age_s"),
        ttl_left_ms: fields::seconds(entry, "ttl_left_s"),
    })
}

impl Page for CacheView {
    const ROUTE: Route = Route::Cache;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let (entries, unreadable) = fields::each(fields::list(top, "entries")?, cache_entry);
        let ram = fields::within(top, "ram").and_then(|ram| {
            Some(CacheRam {
                limit_bytes: fields::bytes(ram, "limit_bytes")?,
                used_bytes: fields::bytes(ram, "used_bytes")?,
            })
        });
        Ok(Self {
            ram,
            ttl_ms: fields::seconds(top, "ttl_s"),
            entries,
            unreadable,
        })
    }
}

fn cache_file(file: &Object) -> Option<CacheFile> {
    let held = fields::items(file, "entries");
    let tokens = held.and_then(|list| {
        list.iter().try_fold(Tokens::new(0), |sum, entry| {
            sum.checked_add(fields::tokens(entry.as_object()?, "tokens")?)
        })
    });
    Some(CacheFile {
        file: fields::text(file, "file")?,
        loadable: fields::flag(file, "loadable"),
        reason: fields::text(file, "reason"),
        entries: held.map(<[_]>::len),
        tokens,
    })
}

impl Page for CacheFilesView {
    const ROUTE: Route = Route::CacheFiles;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let (files, unreadable) = fields::each(fields::list(top, "files")?, cache_file);
        Ok(Self {
            files,
            unreadable,
            more: fields::text(top, "next").is_some(),
        })
    }
}
