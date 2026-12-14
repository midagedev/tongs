use std::fmt::Display;

use tongs_core::engine::openai::{
    CacheEntry, CacheFile, CacheFilesView, CacheView, Health, MetricsView, OllamaModel,
    OllamaModels, OllamaVersion, PropsView, Sample, Section as StatusSection, ServerStatus,
    SlotView, SlotsView, Unit, key,
};
use tongs_core::image::SizeText;
use tongs_core::units::{Millis, Tokens};
use tongs_tui::{rate_words, wait_words};

use crate::rows::{Layout, Row, Section, Sheet, Table};

const ABSENT: &str = "—";

const SERVER_LAYOUT: Layout = Layout::Cut { indent: 2, gap: 2 };

fn tabled<T>(section: &StatusSection<T>, table: impl FnOnce(&T) -> Table) -> Result<Table, String> {
    section
        .answered()
        .map(table)
        .ok_or_else(|| section.trouble().unwrap_or_default())
}

pub(super) fn report(endpoint: &str, status: &ServerStatus, missed: bool) -> String {
    let sections = [
        Section::tabled("health", tabled(&status.health, health)),
        Section::tabled("props", tabled(&status.props, props)),
        Section::tabled("slots", tabled(&status.slots, slots)),
        Section::tabled("metrics", tabled(&status.metrics, metrics)),
        Section::tabled("cache", tabled(&status.cache, cache)),
        Section::tabled("cache_files", tabled(&status.cache_files, cache_files)),
        ollama(status),
    ];
    let mut sheet = Sheet::default();
    sheet.cut_line(&format!("endpoint  {endpoint}"));
    for section in &sections {
        sheet.section(section, SERVER_LAYOUT);
    }
    if missed && let Some(line) = after_miss(status) {
        sheet.cut_line(&line);
    }
    sheet.finish()
}

fn shown<T: Display>(value: Option<T>) -> String {
    value.map_or_else(|| ABSENT.to_owned(), |value| value.to_string())
}

fn text_of(value: Option<&String>) -> String {
    value.map_or_else(|| ABSENT.to_owned(), Clone::clone)
}

const fn yes_no(flag: Option<bool>) -> &'static str {
    match flag {
        Some(true) => "yes",
        Some(false) => "no",
        None => ABSENT,
    }
}

fn entries_words(count: usize) -> String {
    if count == 1 {
        "1 entry".to_owned()
    } else {
        format!("{count} entries")
    }
}

fn health(view: &Health) -> Table {
    let mut table = Table::default();
    table.row(key::STATUS, view.status.clone());
    table
}

fn props(view: &PropsView) -> Table {
    let mut table = Table::default();
    table.row(key::MODEL_ALIAS, text_of(view.model_alias.as_ref()));
    table.row(key::MODEL_PATH, text_of(view.model_path.as_ref()));
    table.row(key::BUILD_INFO, text_of(view.build_info.as_ref()));
    table.row(key::N_CTX, shown(view.n_ctx));
    table.row(key::TOTAL_SLOTS, shown(view.total_slots));
    table.row(key::SUPPORTS_TOOLS, yes_no(view.supports_tools));
    table.row(
        key::SUPPORTS_PARALLEL_TOOL_CALLS,
        yes_no(view.supports_parallel_tool_calls),
    );
    table.row(key::VISION, yes_no(view.vision));
    table.row(key::IS_SLEEPING, yes_no(view.is_sleeping));
    table
}

fn slot_words(slot: &SlotView) -> &'static str {
    match slot.is_processing {
        Some(true) => "processing",
        Some(false) => "idle",
        None => ABSENT,
    }
}

fn slots(view: &SlotsView) -> Table {
    let mut table = Table::default();
    for slot in &view.slots {
        table.row(
            format!("slot {}", slot.id),
            format!(
                "{} · {} {} · {} {}",
                slot_words(slot),
                key::N_CTX,
                shown(slot.n_ctx),
                key::N_DECODED,
                shown(slot.n_decoded)
            ),
        );
    }
    if view.slots.is_empty() && view.unreadable == 0 {
        table.row("slots", "none listed");
    }
    table.note(view.unreadable, "entries unreadable");
    table
}

fn amount(sample: &Sample, unit: Unit) -> String {
    match unit {
        Unit::TokensPerSecond => sample.thousandths().map_or_else(
            || sample.to_string(),
            |milli| format!("{} tokens/s", rate_words(milli)),
        ),
        Unit::Tokens => sample.whole().map_or_else(
            || sample.to_string(),
            |count| Tokens::new(count).to_string(),
        ),
        Unit::Requests => sample
            .whole()
            .map_or_else(|| sample.to_string(), |count| count.to_string()),
    }
}

fn metrics(view: &MetricsView) -> Table {
    let mut table = Table::default();
    for (known, sample) in view.known() {
        table.row(known.label(), amount(sample, known.unit()));
    }
    let other = view.other();
    if other > 0 {
        table.row("other metrics", format!("{other} series not shown"));
    }
    table.note(view.unreadable_lines, "lines unreadable");
    if let Some(lines) = view.cut_at_lines {
        table
            .notes
            .push(format!("read the first {lines} lines only"));
    }
    table
}

fn age_words(ms: Option<Millis>) -> Option<String> {
    ms.map(|ms| wait_words(ms.get()))
}

fn cache_entry(entry: &CacheEntry) -> String {
    let mut parts = vec![
        text_of(entry.kind.as_ref()),
        shown(entry.tokens),
        text_of(entry.state.as_ref()),
    ];
    if let Some(name) = &entry.name {
        parts.insert(1, name.clone());
    }
    if entry.pinned == Some(true) {
        parts.push("pinned".to_owned());
    }
    if let Some(age) = age_words(entry.age_ms) {
        parts.push(format!("{age} old"));
    }
    if let Some(left) = age_words(entry.ttl_left_ms) {
        parts.push(format!("{left} left"));
    }
    parts.join(" · ")
}

fn cache(view: &CacheView) -> Table {
    let mut table = Table::default();
    if let Some(ram) = &view.ram {
        table.row(
            "ram",
            format!(
                "{} of {}",
                SizeText(ram.used_bytes),
                SizeText(ram.limit_bytes)
            ),
        );
    }
    if let Some(ttl) = age_words(view.ttl_ms) {
        table.row("ttl", ttl);
    }
    for entry in &view.entries {
        table.row(entry.id.as_str(), cache_entry(entry));
    }
    if view.entries.is_empty() && view.unreadable == 0 {
        table.row("entries", "none held");
    }
    table.note(view.unreadable, "entries unreadable");
    table
}

fn cache_file(file: &CacheFile) -> String {
    let loadable = match (file.loadable, &file.reason) {
        (Some(true), _) => "loadable".to_owned(),
        (Some(false), Some(reason)) => format!("not loadable: {reason}"),
        (Some(false), None) => "not loadable".to_owned(),
        (None, _) => ABSENT.to_owned(),
    };
    let entries = file
        .entries
        .map_or_else(|| ABSENT.to_owned(), entries_words);
    format!("{loadable} · {entries} · {}", shown(file.tokens))
}

fn cache_files(view: &CacheFilesView) -> Table {
    let mut table = Table::default();
    for file in &view.files {
        table.row(file.file.as_str(), cache_file(file));
    }
    if view.files.is_empty() && view.unreadable == 0 {
        table.row("files", "none listed");
    }
    if view.more {
        table
            .notes
            .push("more files than this page lists".to_owned());
    }
    table.note(view.unreadable, "entries unreadable");
    table
}

fn moment(text: &str) -> String {
    let shaped = || -> Option<String> {
        let (date, rest) = text.split_once('T')?;
        let clock = rest.get(..8)?;
        let tail = rest.get(8..)?;
        let tail = tail.strip_prefix('.').map_or(tail, |fraction| {
            fraction.trim_start_matches(|c: char| c.is_ascii_digit())
        });
        let zone = if tail == "Z" { "UTC" } else { tail };
        (date.len() == 10 && !zone.is_empty()).then(|| format!("{date} {clock} {zone}"))
    };
    shaped().unwrap_or_else(|| text.to_owned())
}

fn ollama_model(model: &OllamaModel) -> Vec<Row> {
    let mut rows = vec![
        Row::new(key::MODEL, model.name.clone()),
        Row::new(key::SIZE, shown(model.size.map(SizeText))),
        Row::new(key::SIZE_VRAM, shown(model.size_vram.map(SizeText))),
        Row::new(key::CONTEXT_LENGTH, shown(model.context_length)),
    ];
    if let Some(expires) = &model.expires_at {
        rows.push(Row::new(key::EXPIRES_AT, moment(expires)));
    }
    rows
}

fn ollama_models(view: &OllamaModels) -> Vec<Row> {
    let mut rows: Vec<Row> = view.models.iter().flat_map(ollama_model).collect();
    if view.models.is_empty() && view.unreadable == 0 {
        rows.push(Row::new("models", "none loaded"));
    }
    rows
}

fn ollama(status: &ServerStatus) -> Section {
    match (&status.ollama_version, &status.ollama_ps) {
        (StatusSection::Answered(OllamaVersion { version }), models) => Section::tabled(
            "ollama",
            tabled(models, |view| {
                let mut table = Table::default();
                table.row(key::VERSION, version.clone());
                table.rows.extend(ollama_models(view));
                table.note(view.unreadable, "entries unreadable");
                table
            }),
        ),
        (version, _) => Section::tabled("ollama", tabled(version, |_| Table::default())),
    }
}

pub(super) fn after_miss(status: &ServerStatus) -> Option<String> {
    if let Some(view) = status.cache.answered() {
        let held: Vec<String> = view
            .entries
            .iter()
            .filter(|entry| entry.kind.as_deref() == Some("slot"))
            .map(|entry| {
                let mut said = vec![
                    format!("{} {}", entry.id, text_of(entry.state.as_ref())),
                    format!("{} held", shown(entry.tokens)),
                ];
                said.extend(age_words(entry.ttl_left_ms).map(|left| format!("{left} left")));
                said.join(", ")
            })
            .collect();
        return Some(if held.is_empty() {
            "the last turn missed the cache; /cache lists no slot entry".to_owned()
        } else {
            format!(
                "the last turn missed the cache; /cache: {}",
                held.join("; ")
            )
        });
    }
    let view = status.slots.answered()?;
    let said: Vec<String> = view
        .slots
        .iter()
        .map(|slot| format!("slot {} {}", slot.id, slot_words(slot)))
        .collect();
    Some(format!(
        "the last turn missed the cache; /slots: {}",
        said.join("; ")
    ))
}
