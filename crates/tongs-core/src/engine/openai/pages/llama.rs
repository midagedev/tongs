use serde::Serialize;

use super::fields::{self, Object};
use super::{Page, Unreadable};
use crate::engine::openai::status::Route;
use crate::units::{Bytes, Millis, Tokens};

pub const STATUS: &str = "status";
pub const N_DECODED: &str = "n_decoded";

const SLOT_N_CTX: &str = "n_ctx";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HealthPage {
    pub(crate) status: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Health {
    pub status: String,
}

impl Health {
    pub(crate) fn of(page: HealthPage) -> Result<Self, Unreadable> {
        let status = page.status.ok_or(Unreadable::Missing { field: STATUS })?;
        Ok(Self { status })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlotPage {
    pub(crate) id: Option<u64>,
    pub(crate) is_processing: Option<bool>,
    pub(crate) n_ctx: Option<Tokens>,
    pub(crate) n_decoded: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlotsPage {
    pub(crate) slots: Vec<SlotPage>,
    pub(crate) malformed: usize,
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

impl SlotsView {
    pub(crate) fn of(page: SlotsPage) -> Self {
        let total = page.slots.len();
        let slots: Vec<SlotView> = page
            .slots
            .into_iter()
            .filter_map(|slot| {
                Some(SlotView {
                    id: slot.id?,
                    is_processing: slot.is_processing,
                    n_ctx: slot.n_ctx,
                    n_decoded: slot.n_decoded,
                })
            })
            .collect();
        let unreadable = page.malformed + (total - slots.len());
        Self { slots, unreadable }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CacheRam {
    pub limit_bytes: Bytes,
    pub used_bytes: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CacheEntryPage {
    pub(crate) id: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) tokens: Option<Tokens>,
    pub(crate) state: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) pinned: Option<bool>,
    pub(crate) age_ms: Option<Millis>,
    pub(crate) ttl_left_ms: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachePage {
    pub(crate) ram_limit: Option<Bytes>,
    pub(crate) ram_used: Option<Bytes>,
    pub(crate) ttl_ms: Option<Millis>,
    pub(crate) entries: Vec<CacheEntryPage>,
    pub(crate) malformed: usize,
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

impl CacheView {
    pub(crate) fn of(page: CachePage) -> Self {
        let ram = match (page.ram_limit, page.ram_used) {
            (Some(limit_bytes), Some(used_bytes)) => Some(CacheRam {
                limit_bytes,
                used_bytes,
            }),
            _ => None,
        };
        let total = page.entries.len();
        let entries: Vec<CacheEntry> = page
            .entries
            .into_iter()
            .filter_map(|entry| {
                Some(CacheEntry {
                    id: entry.id?,
                    kind: entry.kind,
                    tokens: entry.tokens,
                    state: entry.state,
                    name: entry.name,
                    pinned: entry.pinned,
                    age_ms: entry.age_ms,
                    ttl_left_ms: entry.ttl_left_ms,
                })
            })
            .collect();
        let unreadable = page.malformed + (total - entries.len());
        Self {
            ram,
            ttl_ms: page.ttl_ms,
            entries,
            unreadable,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CacheFilePage {
    pub(crate) file: Option<String>,
    pub(crate) loadable: Option<bool>,
    pub(crate) reason: Option<String>,
    pub(crate) entries: Option<usize>,
    pub(crate) tokens: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CacheFilesPage {
    pub(crate) files: Vec<CacheFilePage>,
    pub(crate) malformed: usize,
    pub(crate) next: Option<String>,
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

impl CacheFilesView {
    pub(crate) fn of(page: CacheFilesPage) -> Self {
        let total = page.files.len();
        let files: Vec<CacheFile> = page
            .files
            .into_iter()
            .filter_map(|file| {
                Some(CacheFile {
                    file: file.file?,
                    loadable: file.loadable,
                    reason: file.reason,
                    entries: file.entries,
                    tokens: file.tokens,
                })
            })
            .collect();
        let unreadable = page.malformed + (total - files.len());
        Self {
            files,
            unreadable,
            more: page.next.is_some(),
        }
    }
}

impl Page for HealthPage {
    const ROUTE: Route = Route::Health;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        Ok(Self {
            status: fields::text(top, STATUS),
        })
    }
}

fn slot_page(slot: &Object) -> SlotPage {
    SlotPage {
        id: fields::whole(slot, "id"),
        is_processing: fields::flag(slot, "is_processing"),
        n_ctx: fields::tokens(slot, SLOT_N_CTX),
        n_decoded: fields::within(slot, "next_token")
            .and_then(|next| fields::whole(next, N_DECODED)),
    }
}

impl Page for SlotsPage {
    const ROUTE: Route = Route::Slots;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let (slots, malformed) = fields::each(fields::array(&document)?, slot_page);
        Ok(Self { slots, malformed })
    }
}

fn cache_entry_page(entry: &Object) -> CacheEntryPage {
    CacheEntryPage {
        id: fields::text(entry, "id"),
        kind: fields::text(entry, "kind"),
        tokens: fields::tokens(entry, "tokens"),
        state: fields::text(entry, "state"),
        name: fields::text(entry, "name"),
        pinned: fields::flag(entry, "pinned"),
        age_ms: fields::seconds(entry, "age_s"),
        ttl_left_ms: fields::seconds(entry, "ttl_left_s"),
    }
}

impl Page for CachePage {
    const ROUTE: Route = Route::Cache;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let (entries, malformed) = fields::each(fields::list(top, "entries")?, cache_entry_page);
        let ram = fields::within(top, "ram");
        Ok(Self {
            ram_limit: ram.and_then(|ram| fields::bytes(ram, "limit_bytes")),
            ram_used: ram.and_then(|ram| fields::bytes(ram, "used_bytes")),
            ttl_ms: fields::seconds(top, "ttl_s"),
            entries,
            malformed,
        })
    }
}

fn cache_file_page(file: &Object) -> CacheFilePage {
    let held = fields::items(file, "entries");
    let tokens = held.and_then(|list| {
        list.iter().try_fold(Tokens::new(0), |sum, entry| {
            sum.checked_add(fields::tokens(entry.as_object()?, "tokens")?)
        })
    });
    CacheFilePage {
        file: fields::text(file, "file"),
        loadable: fields::flag(file, "loadable"),
        reason: fields::text(file, "reason"),
        entries: held.map(<[_]>::len),
        tokens,
    }
}

impl Page for CacheFilesPage {
    const ROUTE: Route = Route::CacheFiles;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::document(body)?;
        let top = fields::object(&document)?;
        let (files, malformed) = fields::each(fields::list(top, "files")?, cache_file_page);
        Ok(Self {
            files,
            malformed,
            next: fields::text(top, "next"),
        })
    }
}
