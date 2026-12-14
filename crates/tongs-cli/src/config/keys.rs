//! The keys of the config file by what a change of each does: the one table `tongs config get|set|unset`, `/set`, the
//! parity tests and the docs read.
//!
//! A key is shown (a running chat draws it differently from the next frame on), read when the chat starts, read once
//! before the session's first request, or it holds several values and is edited in the file.

use std::fmt::Write as _;
use std::num::NonZeroU64;

use tongs_core::wire::ReasoningEffort;
use tongs_tui::{Show, ShowKey};

use super::file::{EngineKey, Name};
use super::resolve::{Given, Origin, Pick, Resolved, show_key};

/// What a change of a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A choice of what the chat draws: a running chat takes it from the next frame on (`/set`).
    Shown(ShowKey),
    /// Read when the chat starts: a running chat keeps the value it started with.
    Start,
    /// Changes what a session sends or does: read once, before the first request, and journaled with the session where it
    /// changes what is sent.
    Session,
    /// Holds several values: it is edited in the file, not set by one word.
    Structured,
}

/// Every key of the file that a person sets by one word, and the structured ones, each with what a change of it does. The
/// choices of `show` are not rows here: [`ShowKey::ALL`] is their table, and [`kind_of`] reads it.
pub(crate) const KEYS: &[(&str, Kind)] = &[
    ("default", Kind::Session),
    ("system", Kind::Session),
    ("language", Kind::Session),
    ("theme", Kind::Start),
    ("reduced_motion", Kind::Start),
    ("notify", Kind::Start),
    ("keyboard_probe", Kind::Start),
    ("history", Kind::Start),
    ("memory", Kind::Session),
    ("skills", Kind::Session),
    ("overview", Kind::Session),
    ("todo", Kind::Session),
    ("todo_nudge", Kind::Session),
    ("page_check", Kind::Session),
    ("browser", Kind::Start),
    ("browser_gpu", Kind::Start),
    ("sandbox", Kind::Session),
    ("max_turns", Kind::Session),
    ("timeout", Kind::Session),
    ("idle_timeout", Kind::Session),
    ("effort", Kind::Session),
    ("ask_budget", Kind::Session),
    ("shell_env", Kind::Structured),
    ("add_dirs", Kind::Structured),
    ("checks", Kind::Structured),
    ("stop_checks", Kind::Structured),
    ("hooks", Kind::Structured),
    ("trusted_project_hooks", Kind::Structured),
    ("engines", Kind::Structured),
    ("mcpServers", Kind::Structured),
    ("permissions", Kind::Structured),
    ("show", Kind::Structured),
];

/// Every key of the file that has a kind, with it: the rows of [`KEYS`] and one row for each choice of [`ShowKey::ALL`].
pub(crate) fn every_key() -> Vec<(&'static str, Kind)> {
    let shown = ShowKey::ALL
        .into_iter()
        .map(|choice| (choice.path(), Kind::Shown(choice)));
    KEYS.iter().copied().chain(shown).collect()
}

/// What a change of `key` does, or `None` for a name that is not a key. A choice of `show` is also known by its bare name
/// (`speed` for `show.speed`), as `/set` takes it; an engine's key (`engines.NAME.KEY` or
/// `engines.NAME.effort_budgets.LEVEL`) is a session key, and an engine entry as a whole (`engines.NAME`) is structured.
pub(crate) fn kind_of(key: &str) -> Option<Kind> {
    if let Some(rest) = key.strip_prefix("engines.") {
        return engine_kind(rest);
    }
    let bare = key.strip_prefix("show.").unwrap_or(key);
    match ShowKey::parse(bare) {
        Some(choice) => Some(Kind::Shown(choice)),
        None => KEYS
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, kind)| *kind),
    }
}

/// The kind of a key under `engines.` (`rest` after the prefix), read from [`EngineKey`] and [`ReasoningEffort`].
fn engine_kind(rest: &str) -> Option<Kind> {
    let parts: Vec<&str> = rest.split('.').collect();
    let name = parts.first().copied()?;
    Name::new(name).ok()?;
    match parts.as_slice() {
        [_] => Some(Kind::Structured),
        [_, field] if EngineKey::parse(field).is_some() => Some(Kind::Session),
        [_, "effort_budgets", level] if ReasoningEffort::from_word(level).is_some() => {
            Some(Kind::Session)
        }
        _ => None,
    }
}

/// The file key of `key` as written for the file: the bare name of a `show` choice gets its table.
pub(crate) fn path_of(key: &str) -> String {
    ShowKey::parse(key).map_or_else(|| key.to_owned(), |choice| show_key(choice).to_owned())
}

/// The choice of `show` that `/set` changes when it is typed `key`, or why it leaves `key` alone, by name, with the next
/// step.
pub(crate) fn settable(key: &str) -> Result<ShowKey, (String, String)> {
    let Some(kind) = kind_of(key) else {
        let shown: Vec<&str> = ShowKey::ALL.into_iter().map(ShowKey::word).collect();
        return Err((
            format!("`{key}` is not a setting /set takes"),
            format!(
                "/set takes {}; /config lists every setting, and `tongs config set` writes the file",
                shown.join(", ")
            ),
        ));
    };
    let path = path_of(key);
    let path = path.as_str();
    match kind {
        Kind::Shown(choice) => Ok(choice),
        Kind::Start => Err((
            format!("`{path}` is read when the chat starts"),
            format!("`tongs config set {path} VALUE` writes the file, and the next chat takes it"),
        )),
        Kind::Session => Err((
            format!(
                "`{path}` changes what the session sends or does, and is read once before its first request"
            ),
            format!(
                "start a chat with its flag, or `tongs config set {path} VALUE` for the next one; this one keeps what it began with"
            ),
        )),
        Kind::Structured => Err((
            format!("`{path}` holds several values"),
            "edit the config file (`tongs config` says where it is)".to_owned(),
        )),
    }
}

/// One setting as `tongs config` and `/config` list it: its key, its value, and where the value came from (`None` when
/// nothing set it and the built-in default holds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) key: &'static str,
    pub(crate) value: String,
    pub(crate) source: Option<String>,
}

/// Where a value came from, as the lines say it: `flag`, `$NAME`, or the key of the file.
pub(crate) fn source_of(origin: &Origin) -> String {
    match origin {
        Origin::Flag => "flag".to_owned(),
        Origin::Env(var) => format!("${}", var.name()),
        Origin::File(at) => at.key.clone(),
    }
}

/// The `page_check`, `browser` and `browser_gpu` rows: whether the stop check is on, the browser named for pages, and
/// whether it is asked for the graphics card, with sources.
fn page_rows(resolved: &Resolved) -> [(&'static str, String, Option<String>); 3] {
    let browser = resolved.browser.as_ref();
    [
        (
            "page_check",
            resolved.page_check.name().to_owned(),
            resolved.origins.of("page_check").map(source_of),
        ),
        (
            "browser",
            browser.map_or_else(|| "-".to_owned(), |given| given.value.display().to_string()),
            browser.map(|given| source_of(&given.origin)),
        ),
        (
            "browser_gpu",
            resolved.browser_gpu.name().to_owned(),
            resolved.origins.of("browser_gpu").map(source_of),
        ),
    ]
}

/// The `system` and `language` rows: the system text's choice and the reply language, each with where it came from.
fn system_rows(resolved: &Resolved) -> [(&'static str, String, Option<String>); 2] {
    let system = resolved.system.as_ref();
    let language = resolved.language.as_ref();
    [
        (
            "system",
            system.map_or_else(
                || crate::system::Source::Default.to_string(),
                |setting| setting.value.to_string(),
            ),
            system.map(|setting| source_of(&setting.origin)),
        ),
        (
            "language",
            resolved
                .language()
                .map_or_else(|| "-".to_owned(), ToString::to_string),
            language.map(|setting| source_of(&setting.origin)),
        ),
    ]
}

/// The rows of the bounds of `tongs run PROMPT`: the turn bound, the time bound and the idle limit of a stream, each with the
/// value that is in force and where it came from.
fn bound_rows(resolved: &Resolved) -> [(&'static str, String, Option<String>); 3] {
    let seconds = |given: &Option<Given<NonZeroU64>>| {
        given
            .as_ref()
            .map_or_else(|| "-".to_owned(), |given| given.value.to_string())
    };
    let origin = |given: Option<&Origin>| given.map(source_of);
    [
        (
            "max_turns",
            max_turns_word(resolved),
            origin(resolved.max_turns.as_ref().map(|given| &given.origin)),
        ),
        (
            "timeout",
            seconds(&resolved.timeout),
            origin(resolved.timeout.as_ref().map(|given| &given.origin)),
        ),
        (
            "idle_timeout",
            idle_timeout_word(resolved),
            origin(resolved.idle_timeout.as_ref().map(|given| &given.origin)),
        ),
    ]
}

/// The settings a person changes, in the order `/config` lists them, as `resolved` holds them.
pub(crate) fn listed(resolved: &Resolved) -> Vec<Listed> {
    let mut rows = Vec::new();
    let mut add = |key: &'static str, value: String, source: Option<String>| {
        rows.push(Listed { key, value, source });
    };
    let from = |origin: Option<&Origin>| origin.map(source_of);
    let set = |key: &str| from(resolved.origins.of(key));
    add(
        "engine",
        resolved
            .engine
            .as_ref()
            .map_or_else(|| "-".to_owned(), |chosen| chosen.name.to_string()),
        resolved.engine.as_ref().map(|chosen| match chosen.pick {
            Pick::Flag => "flag".to_owned(),
            Pick::Default => "default".to_owned(),
        }),
    );
    add(
        "endpoint",
        resolved
            .endpoint
            .as_ref()
            .map_or_else(|| "-".to_owned(), |setting| setting.value.clone()),
        from(resolved.endpoint.as_ref().map(|setting| &setting.origin)),
    );
    add(
        "model",
        resolved.model.clone().unwrap_or_else(|| "-".to_owned()),
        set("model"),
    );
    add(
        "context",
        resolved
            .context
            .map_or_else(|| "-".to_owned(), |tokens| tokens.to_string()),
        set("context"),
    );
    add("compact_at", resolved.compact_at.words(), set("compact_at"));
    add(
        "reasoning",
        resolved.reasoning.word().to_owned(),
        set("reasoning"),
    );
    add(
        "vision",
        resolved
            .vision
            .map_or_else(|| "-".to_owned(), |vision| vision.to_string()),
        set("vision"),
    );
    for (key, value, source) in system_rows(resolved) {
        add(key, value, source);
    }
    add(
        "theme",
        resolved
            .theme
            .as_ref()
            .map_or_else(|| "-".to_owned(), |setting| setting.value.clone()),
        from(resolved.theme.as_ref().map(|setting| &setting.origin)),
    );
    add(
        "reduced_motion",
        resolved.reduced_motion.to_string(),
        from(resolved.reduced_motion_origin.as_ref()),
    );
    add("notify", resolved.notify.name().to_owned(), set("notify"));
    add(
        "keyboard_probe",
        resolved.keyboard_probe.words(),
        set("keyboard_probe"),
    );
    add(
        "history",
        resolved.history.name().to_owned(),
        set("history"),
    );
    add("memory", resolved.memory.name().to_owned(), set("memory"));
    add("skills", resolved.skills.name().to_owned(), set("skills"));
    let overview = resolved.overview.name().to_owned();
    add("overview", overview, set("overview"));
    add("todo", resolved.todo.name().to_owned(), set("todo"));
    let nudge = resolved.todo_nudge.name().to_owned();
    add("todo_nudge", nudge, set("todo_nudge"));
    for (key, value, source) in page_rows(resolved) {
        add(key, value, source);
    }
    add(
        "sandbox",
        resolved
            .sandbox
            .as_ref()
            .map_or_else(|| "-".to_owned(), |setting| setting.value.clone()),
        from(resolved.sandbox.as_ref().map(|setting| &setting.origin)),
    );
    for (key, value, source) in bound_rows(resolved) {
        add(key, value, source);
    }
    add(
        "effort",
        resolved
            .effort
            .as_ref()
            .map_or_else(|| "-".to_owned(), |(level, _)| level.word().to_owned()),
        from(resolved.effort.as_ref().map(|(_, origin)| origin)),
    );
    add(
        "ask_budget",
        resolved.ask_budget.name().to_owned(),
        set("ask_budget"),
    );
    for choice in ShowKey::ALL {
        add(
            show_key(choice),
            resolved.show.value(choice),
            set(show_key(choice)),
        );
    }
    rows
}

/// The idle limit of a stream in seconds: the number the flag or the file gave, else the harness's default.
fn idle_timeout_word(resolved: &Resolved) -> String {
    resolved.idle_timeout.as_ref().map_or_else(
        || (tongs_core::run::STREAM_IDLE.get() / 1_000).to_string(),
        |given| given.value.to_string(),
    )
}

/// The turn bound `tongs run PROMPT` goes under: the number the flag or the file gave, else the harness's own.
fn max_turns_word(resolved: &Resolved) -> String {
    resolved.max_turns.as_ref().map_or_else(
        || tongs_core::run::Limits::default().turns.to_string(),
        |given| given.value.to_string(),
    )
}

/// The rows of `/config`: each setting's key, value and source, a line each. `show` is what this chat draws now, and `here`
/// the choices `/set` changed in this chat, whose source is this chat.
pub(crate) fn chat_text(entries: &[Listed], show: Show, here: &[ShowKey]) -> String {
    let mut out = String::new();
    for entry in entries {
        let shown = ShowKey::ALL
            .into_iter()
            .find(|choice| show_key(*choice) == entry.key);
        let (value, source) = match shown {
            Some(choice) if here.contains(&choice) => (show.value(choice), "this chat".to_owned()),
            Some(choice) => (
                show.value(choice),
                entry.source.clone().unwrap_or_else(|| "default".to_owned()),
            ),
            None => (
                entry.value.clone(),
                entry.source.clone().unwrap_or_else(|| "default".to_owned()),
            ),
        };
        // Writing to a `String` cannot fail.
        writeln!(out, "{} {value}  ({source})", entry.key).ok();
    }
    out
}

#[cfg(test)]
mod tests;
