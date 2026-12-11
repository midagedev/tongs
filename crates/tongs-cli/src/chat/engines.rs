//! The engines of the config file a chat can move onto (`/model NAME`): what connecting to each needs, settled before the
//! terminal was taken, and the one move itself.
//!
//! A move is three steps, each of which can leave the chat as it was: connect to the engine (bounded as a start's connect
//! is, and cancelled by the person's stop or a signal), let the harness hold it, and move the session onto it (an `engine`
//! side entry in its journal). Only after all three is the chat on the new engine: the harness's default follows, and the
//! host's own idea of the engine in use ([`Placed`], the name the resume line repeats) is changed by the loop when it
//! reads the [`Connected::Moved`] that says so.
//!
//! The journal says which engine a session last ran on, and one rule keeps it true: before each request the chat sends in
//! a session, [`Placed::keep`] puts the session on the engine the chat is on, which writes an `engine` entry when the
//! session's last one does not say that (the first request after a session comes to be on screen, by whatever way it
//! came; a request after that finds the entry there and writes nothing). Opening a session writes nothing.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use tokio::select;
use tongs_core::engine::openai::{OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine, EngineId};
use tongs_core::entry::{EngineEntry, EngineName};
use tongs_core::events::Refusal;
use tongs_core::facts::EngineFacts;
use tongs_core::ids::SessionId;
use tongs_core::journal::Journal;
use tongs_core::mcp::ListedText;
use tongs_core::run::{Harness, RunError, Session, Unrecorded};
use tongs_core::store::Store;
use tongs_tui::is_terminal_hazard;

use super::context::Context;
use super::served_by;
use crate::app::{Env, engine_config};
use crate::args::ChatArgs;
use crate::config::{self, Flags, Resolved};
use crate::failure::Failure;
use crate::state_dir::Os;

/// What the chat's engine is settled from: the resolved settings and what connecting to the engine they name needs.
pub(crate) struct Basis {
    /// The settings.
    pub(crate) settings: Resolved,
    /// The server's address, as the settings give it.
    pub(crate) endpoint: String,
    /// The engine's configured facts.
    pub(crate) facts: EngineFacts,
    /// Where and how to connect.
    pub(crate) config: OpenAiConfig,
}

impl Basis {
    /// What `settings` come to: the address, the facts and the connect configuration.
    ///
    /// # Errors
    ///
    /// [`Failure::NoEndpoint`] when nothing gave the address, then the refusal of the first of the reuse fact, the key and
    /// the address that cannot be used ([`engine_config`]).
    pub(crate) fn of(settings: Resolved, env: Env<'_>) -> Result<Self, Failure> {
        let endpoint = settings
            .endpoint
            .as_ref()
            .map(|setting| setting.value.clone())
            .ok_or(Failure::NoEndpoint)?;
        let (facts, config) = engine_config(&settings, env)?;
        Ok(Self {
            settings,
            endpoint,
            facts,
            config,
        })
    }

    /// The basis `flags` give against the config file `file` and the environment, or the refusal's text.
    fn resolve(
        os: Os,
        file: Option<&Path>,
        flags: &Flags<'_>,
        env: Env<'_>,
    ) -> Result<Self, String> {
        let settings = config::settings(os, file, flags, env).map_err(|error| error.to_string())?;
        Self::of(settings, env).map_err(|error| error.to_string())
    }

    /// The engine the chat's settings name, for a row: its name in the config file, or that the address was given alone.
    fn chosen_words(&self) -> String {
        self.settings.engine.as_ref().map_or_else(
            || "the address this start was given".to_owned(),
            |chosen| chosen.name.to_string(),
        )
    }

    /// A reopened session continues on the engine it last ran on, `last` (its last `engine` entry, if it holds one): the
    /// settings are resolved again on that engine, the command line's other flags kept. Nothing changes when the person
    /// named an engine or an address on the command line (they win), when the session holds no entry, or when the chat is
    /// on that engine already.
    ///
    /// An entry that names an engine of the config file the file no longer has, or whose settings cannot be used now, and
    /// an entry that names an address (the session last ran on one the command line gave, which cannot be found again),
    /// leave the chat on what this start chose, and the answer is the named row that says so (`<name>: <what> — <next
    /// step>`).
    pub(crate) fn reopened_on(
        &mut self,
        last: Option<&EngineEntry>,
        args: &ChatArgs,
        os: Os,
        env: Env<'_>,
    ) -> Option<String> {
        let last = last?;
        if args.engine.is_some() || args.endpoint.is_some() {
            return None;
        }
        let instead = self.chosen_words();
        let name = match &last.name {
            EngineName::Named(name) if self.chosen_words() == *name => return None,
            EngineName::Named(name) => name,
            EngineName::Addressed => {
                return Some(format!(
                    "engine: this session last ran on an address the command line gave, which cannot be found again — it continues on {instead}, what this start chose; --endpoint URL starts it there again"
                ));
            }
        };
        if !self.settings.engines.iter().any(|held| held == name) {
            return Some(format!(
                "engine: this session last ran on {name}, which the config file does not have — it continues on {instead}, what this start chose; /model lists the engines of the file"
            ));
        }
        let flags = Flags {
            engine: Some(name),
            ..args.flags()
        };
        match Self::resolve(os, args.config.as_deref(), &flags, env) {
            Ok(basis) => {
                *self = basis;
                None
            }
            Err(why) => Some(format!(
                "engine: this session last ran on {name}, whose settings cannot be used now ({why}) — it continues on {instead}, what this start chose"
            )),
        }
    }

    /// The engine the chat's settings name, by the name its entries use: its name in the config file, or none for an
    /// address given alone.
    fn entry_name(&self) -> EngineName {
        self.settings
            .engine
            .as_ref()
            .map_or(EngineName::Addressed, |chosen| {
                EngineName::Named(chosen.name.to_string())
            })
    }
}

/// What the chat's engines come to as it starts: the engine settled for the first session, the engines a move can go to,
/// and what a reopened session's last engine may call for.
pub(crate) struct Engaged {
    /// The first engine's settings and what connecting needs.
    pub(crate) basis: Basis,
    /// The engines of the file a move can go to, each settled now, so a file that changes later changes no engine.
    pub(crate) engines: Arc<Engines>,
    /// The named row that says why a reopened session is not on the engine it last ran on, when it is not.
    pub(crate) note: Option<String>,
    /// The last `engine` entry of the reopened session, which the row about a model that changed is read against once the
    /// engine has connected; none for a new session and for one that holds no entry.
    pub(crate) last: Option<EngineEntry>,
}

impl Engaged {
    /// The rows the chat says before the first prompt: the ones about the engine, if any (`engine` is what the connect
    /// found), then `rows`.
    pub(crate) fn notes(&self, engine: &EngineId, rows: Vec<String>) -> Vec<String> {
        self.note
            .iter()
            .cloned()
            .chain(self.model_changed(engine))
            .chain(rows)
            .collect()
    }

    /// The row that says an engine of the file serves another model than the reopened session last used on it: the engine
    /// is called by the name its last entry holds, and the model that connected is not the entry's. The entry that
    /// records the change is written before the session's first request ([`Placed::keep`]).
    fn model_changed(&self, engine: &EngineId) -> Option<String> {
        let last = self.last.as_ref()?;
        let EngineName::Named(was) = &last.name else {
            return None;
        };
        if self.basis.entry_name() != last.name || last.engine.served_model == engine.served_model {
            return None;
        }
        Some(format!(
            "engine: {} now serves {}, another model than {}, the one this session last used on it — the session goes on with {}",
            shown(was),
            shown(engine.served_model.as_str()),
            shown(last.engine.served_model.as_str()),
            shown(engine.served_model.as_str()),
        ))
    }

    /// The engines of a chat started with `basis`, for a session whose last `engine` entry is `last` (none for a new
    /// session, or one that never moved): `basis` is settled again on that engine by [`Basis::reopened_on`].
    pub(crate) fn of(
        mut basis: Basis,
        last: Option<EngineEntry>,
        args: &ChatArgs,
        os: Os,
        env: Env<'_>,
    ) -> Self {
        let note = basis.reopened_on(last.as_ref(), args, os, env);
        let engines = Arc::new(Engines::of(&basis, os, args.config.as_deref(), env));
        Self {
            basis,
            engines,
            note,
            last,
        }
    }
}

/// A name or model as a row shows it: cut to a bound, and with what a terminal must never get as itself shown as the
/// replacement character (the UI neutralises again when it draws).
fn shown(text: &str) -> String {
    ListedText::new(text)
        .as_str()
        .chars()
        .map(|c| if is_terminal_hazard(c) { '\u{fffd}' } else { c })
        .collect()
}

/// The last `engine` entry of session `session`, read from its journal without its lock before the chat opens it. A
/// journal that cannot be read gives none: the open that follows refuses it by name.
pub(crate) async fn last_entry(store: &dyn Store, session: SessionId) -> Option<EngineEntry> {
    let tree = Journal::view(store, session).await.ok()?;
    tree.engine_entry().cloned()
}

/// Where the chat stands on its engines: on the one it started on, or on one a `/model NAME` moved it to. One value, one
/// transition ([`Placed::moved_to`]), so the engine in force, its name and what the line the chat ends with repeats are
/// never three facts that could disagree.
#[derive(Clone, Debug)]
pub(crate) enum Placed {
    /// On the engine the chat started on: its name in the config file, or none for one given by its address alone.
    AsStarted {
        /// How an `engine` entry names it.
        name: EngineName,
        /// What serves.
        engine: EngineId,
    },
    /// Moved with `/model NAME` to engine `name` of the config file.
    Moved {
        /// The engine's name in the config file.
        name: String,
        /// What serves.
        engine: EngineId,
    },
}

impl Placed {
    /// The engine `basis` names, which connected as `engine`.
    pub(crate) fn started(basis: &Basis, engine: EngineId) -> Self {
        Self::AsStarted {
            name: basis.entry_name(),
            engine,
        }
    }

    /// What serves now.
    pub(crate) const fn engine(&self) -> &EngineId {
        match self {
            Self::AsStarted { engine, .. } | Self::Moved { engine, .. } => engine,
        }
    }

    /// The engine's name in the config file; none for a chat started with an address alone and not moved.
    pub(crate) fn chosen(&self) -> Option<&str> {
        match self {
            Self::AsStarted {
                name: EngineName::Named(name),
                ..
            }
            | Self::Moved { name, .. } => Some(name),
            Self::AsStarted {
                name: EngineName::Addressed,
                ..
            } => None,
        }
    }

    /// The engine the chat moved to, when it moved: what the line the chat ends with repeats as `--engine`.
    pub(crate) fn moved(&self) -> Option<&str> {
        match self {
            Self::AsStarted { .. } => None,
            Self::Moved { name, .. } => Some(name),
        }
    }

    /// The chat has moved: the one transition.
    pub(crate) fn moved_to(&mut self, moved: &Moved) {
        *self = Self::Moved {
            name: moved.name.clone(),
            engine: moved.engine.clone(),
        };
    }

    /// The `engine` entry that says the chat is here.
    fn entry(&self) -> EngineEntry {
        match self {
            Self::AsStarted { name, engine } => EngineEntry {
                name: name.clone(),
                engine: engine.clone(),
            },
            Self::Moved { name, engine } => EngineEntry {
                name: EngineName::Named(name.clone()),
                engine: engine.clone(),
            },
        }
    }

    /// What a session whose journal holds no entry says: that it runs on the engine the chat started on, which a chat
    /// that never moved leaves as it is, and which a chat that moved says it is not.
    const fn unrecorded(&self) -> Unrecorded {
        match self {
            Self::AsStarted { .. } => Unrecorded::AsStarted,
            Self::Moved { .. } => Unrecorded::Record,
        }
    }

    /// Puts `session` on the engine the chat is on, before a request is sent in it: its journal says so afterwards
    /// ([`Session::use_engine`]), written when its last `engine` entry did not, and nothing is written when it did. The
    /// one rule that keeps the journal's last entry true, for a session however it came to be on screen.
    ///
    /// # Errors
    ///
    /// [`RunError::EngineNotRecorded`] when it could not be done; nothing is sent.
    pub(crate) async fn keep(&self, session: &Session) -> Result<(), RunError> {
        session
            .use_engine(&self.entry(), self.unrecorded())
            .await
            .map(|_| ())
            .map_err(|error| RunError::EngineNotRecorded { error })
    }
}

/// What connecting to one engine of the config file needs, as the file and the environment resolved it at the start.
struct Prepared {
    /// The engine's configured facts.
    facts: EngineFacts,
    /// Where and how to connect.
    config: OpenAiConfig,
    /// The address, for the header's name of what serves (a server that declares no backend is named by its host).
    endpoint: String,
    /// What the file says of the engine's context window and when to compact: the window is the engine's own, so a move
    /// brings its own with it.
    context: Context,
}

/// The engines of the config file, each ready to connect to or the refusal that says why it is not. An engine whose
/// settings are unusable (its key variable unset, its address malformed) is no failure of the chat that started on
/// another: it is a refusal when a move to it is asked for.
pub(crate) struct Engines {
    /// By name, as the file spells it.
    by_name: BTreeMap<String, Result<Prepared, String>>,
}

impl fmt::Debug for Engines {
    /// The names only: what a prepared engine holds can be a credential.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.by_name.keys()).finish()
    }
}

impl Prepared {
    /// What `basis` holds, to connect to its engine again.
    fn of(basis: &Basis) -> Self {
        Self {
            facts: basis.facts.clone(),
            config: basis.config.clone(),
            endpoint: basis.endpoint.clone(),
            context: Context::of(basis.settings.context, basis.settings.compact_at),
        }
    }
}

impl Engines {
    /// The engines of the config file `start` was settled from, each ready to connect to. The engine the chat started on
    /// is `start`'s own, with the command line's flags (`--model`, `--reuse`, ...) that were given for it, so a move back
    /// to it restores it as it was started; every other engine is resolved on its own, from what the file gives it and
    /// the environment as it is now.
    pub(crate) fn of(start: &Basis, os: Os, file: Option<&Path>, env: Env<'_>) -> Self {
        let started = start
            .settings
            .engine
            .as_ref()
            .map(|chosen| chosen.name.to_string());
        let by_name = start
            .settings
            .engines
            .iter()
            .map(|name| {
                let prepared = if started.as_deref() == Some(name) {
                    Ok(Prepared::of(start))
                } else {
                    let flags = Flags {
                        engine: Some(name),
                        ..Flags::default()
                    };
                    Basis::resolve(os, file, &flags, env).map(|basis| Prepared::of(&basis))
                };
                (name.clone(), prepared)
            })
            .collect();
        Self { by_name }
    }
}

/// What a move to engine `name` ended with, as far as the chat is concerned.
#[derive(Debug)]
pub(crate) enum Connected {
    /// The session runs on the engine now.
    Moved(Moved),
    /// The person's stop (or a signal) ended the connection first: nothing changed.
    Stopped,
    /// The move did not happen, and why; the chat stays on the engine it was on.
    Failed(Refusal),
}

/// A move that happened: what the chat needs to know to say so and to go on.
#[derive(Debug)]
pub(crate) struct Moved {
    /// The engine's name in the config file.
    pub(crate) name: String,
    /// What serves now.
    pub(crate) engine: EngineId,
    /// What the header names as serving: the backend, or the address's host when the server declares none.
    pub(crate) served_by: String,
    /// The engine's context window and compaction share, as its entry in the config file says them (armed: a move is
    /// another engine's history of answers).
    pub(crate) context: Context,
}

/// Why a move did not happen: each is one refusal, named, with its next step and the engine the chat stays on.
#[derive(Debug)]
enum Why {
    /// The engine's settings are unusable (the text is the refusal the resolution gave).
    Unusable { name: String, text: String },
    /// No engine of the file has this name: a name the UI had listed is gone from what the host holds.
    NotHeld { name: String },
    /// The connection failed.
    Connect {
        name: String,
        error: tongs_core::engine::openai::ConnectError,
    },
    /// The engine connected, and the session could not be moved onto it.
    Session {
        name: String,
        error: tongs_core::run::SwitchError,
    },
}

impl Why {
    /// The refusal, with the engine the chat stays on named in its next step.
    fn refusal(&self, still_on: &str) -> Refusal {
        let stays = format!("the chat stays on {still_on}");
        Refusal::of(&match self {
            Why::Unusable { name, text } => {
                format!("engine_unusable: {name} cannot be used: {text} — {stays}")
            }
            Why::NotHeld { name } => {
                format!(
                    "unknown_engine: {name} is not an engine of the config this chat read — {stays}"
                )
            }
            Why::Connect { name, error } => format!(
                "connect_failed: {name}: {error} — {stays}; check the engine's address and that it is running, then run /model {name} again"
            ),
            Why::Session { name, error } => {
                format!(
                    "switch_failed: {name} connected, but the session did not move: {error} — {stays}"
                )
            }
        })
    }
}

/// Connects to engine `name`, holds it in `harness` and moves `session` onto it; `still_on` names the engine the chat is
/// on, for the refusal of a move that did not happen. The connection is cancelled by `cancel`, and nothing is changed
/// until it has been made.
///
/// # Cancel safety
///
/// Dropped before the session's entry is written, nothing changed but the harness holding one more engine; dropped while
/// it is written, the journal's next open repairs it.
pub(crate) async fn switch(
    engines: &Engines,
    harness: &Harness,
    session: &Session,
    name: &str,
    still_on: &str,
    cancel: &CancellationToken,
) -> Connected {
    let failed = |failure: Why| Connected::Failed(failure.refusal(still_on));
    let prepared = match engines.by_name.get(name) {
        Some(Ok(prepared)) => prepared,
        Some(Err(text)) => {
            return failed(Why::Unusable {
                name: name.to_owned(),
                text: text.clone(),
            });
        }
        None => {
            return failed(Why::NotHeld {
                name: name.to_owned(),
            });
        }
    };
    let connecting = OpenAi::connect(prepared.config.clone());
    let connected = select! {
        biased;
        () = cancel.cancelled() => return Connected::Stopped,
        connected = connecting => connected,
    };
    let engine = match connected {
        Ok(engine) => engine,
        Err(error) => {
            return failed(Why::Connect {
                name: name.to_owned(),
                error,
            });
        }
    };
    let id = engine.id().clone();
    let held: Arc<dyn Engine> = Arc::new(engine);
    harness.adopt(held, prepared.facts.clone());
    let on = EngineEntry {
        name: EngineName::Named(name.to_owned()),
        engine: id.clone(),
    };
    let moved = async {
        session.use_engine(&on, Unrecorded::Record).await?;
        harness.make_default(&id)
    }
    .await;
    match moved {
        Ok(()) => Connected::Moved(Moved {
            name: name.to_owned(),
            served_by: served_by(&id.backend, &prepared.endpoint),
            context: prepared.context,
            engine: id,
        }),
        Err(error) => failed(Why::Session {
            name: name.to_owned(),
            error,
        }),
    }
}

#[cfg(test)]
mod tests;
