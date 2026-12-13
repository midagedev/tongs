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
use tongs_core::run::{Harness, RunError, Session, SessionError, SwitchError, Unrecorded};
use tongs_core::sight::Sight;
use tongs_core::store::Store;
use tongs_core::wire::ReasoningRule;
use tongs_tui::is_terminal_hazard;

use super::context::{Context, Window, info_rows};
use super::served_by;
use crate::app::{Env, engine_config};
use crate::args::ChatArgs;
use crate::config::{self, CompactAt, Flags, Resolved};
use crate::effort::{self, Ask, Learned, Settled};
use crate::failure::Failure;
use crate::reach;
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
    /// The refusal of the effort asked, by this engine's entry alone ([`effort::settle`]), owed until the start has placed
    /// the session's engine ([`Basis::of_owing`], [`Basis::pay`]): a saved session goes on where it last ran, whose entry
    /// may take what the start's own refuses. An ask of an entry that declares no `effort_field` is not owed: the facts kept
    /// for the connected engine may take it ([`Basis::effort_with`]).
    owed: Option<Failure>,
    /// Whether the command line named what serves, by the engine, an address or the model ([`names_server`]): the sessions
    /// the start sends requests in are then recorded as on it ([`Placed::started`]), whatever they held before. Settled
    /// once, from the command line the host was started with, and kept when a reopened session's own engine takes the
    /// start's place ([`Basis::continue_on_last`]).
    asked: bool,
}

impl Basis {
    /// What `settings` come to, resolved from `flags`: the address, the facts and the connect configuration.
    ///
    /// # Errors
    ///
    /// [`Failure::NoEndpoint`] when nothing gave the address, then the refusal of the first of the reuse fact, the key and
    /// the address that cannot be used ([`engine_config`]).
    pub(crate) fn of(settings: Resolved, flags: &Flags<'_>, env: Env<'_>) -> Result<Self, Failure> {
        let mut basis = Self::of_owing(settings, flags, env)?;
        basis.pay()?;
        Ok(basis)
    }

    /// [`Basis::of`] for a start: an effort the engine's entry refuses is owed, not raised, because a saved session goes on
    /// on the engine it last ran on (`Basis::continue_on_last`), and the effort is asked of that engine's entry. The start
    /// pays it ([`Basis::pay`]) once the session's engine is placed.
    ///
    /// # Errors
    ///
    /// As [`Basis::of`], except for the effort.
    pub(crate) fn of_owing(
        settings: Resolved,
        flags: &Flags<'_>,
        env: Env<'_>,
    ) -> Result<Self, Failure> {
        let endpoint = settings
            .endpoint
            .as_ref()
            .map(|setting| setting.value.clone())
            .ok_or(Failure::NoEndpoint)?;
        let (facts, config) = engine_config(&settings, env)?;
        let owed = match effort::settle(&settings) {
            Ok(_) => None,
            Err(_) if Ask::of(&settings).waits_for_facts() => None,
            Err(refusal) => Some(refusal),
        };
        Ok(Self {
            settings,
            endpoint,
            facts,
            config,
            owed,
            asked: names_server(flags),
        })
    }

    /// The effort's refusal this basis owes, once the start has placed the engine the session runs on.
    ///
    /// # Errors
    ///
    /// [`Failure::Args`] for a flag's effort the engine does not declare, [`Failure::ConfigFile`] for the file's.
    pub(crate) fn pay(&mut self) -> Result<(), Failure> {
        self.owed.take().map_or(Ok(()), Err)
    }

    /// The effort the engine's requests ask for, settled once it is connected, with what a start `learned` of how the engine
    /// takes a thinking budget: the entry's declaration, else a kept fact, the server's own declaration, or what one request
    /// to it showed. An ask no entry field and nothing learned takes is refused here, before the first request, as
    /// [`Basis::pay`] refuses one the entry alone refuses.
    ///
    /// # Errors
    ///
    /// [`Failure::Args`] for a flag's effort the engine does not declare, [`Failure::ConfigFile`] for the file's.
    pub(crate) fn effort_with(&self, learned: Learned) -> Result<Settled, Failure> {
        Ask::of(&self.settings).settle(learned)
    }

    /// What a start learns of the connected engine `asker` (a handle made before the engine was handed to `harness`) and the
    /// effort that comes of it ([`effort::learn`], [`Basis::effort_with`]), with the row of what could not be kept.
    ///
    /// # Errors
    ///
    /// [`Failure::Open`] when the engine's fact file does not read; what [`Basis::effort_with`] refuses.
    pub(crate) async fn effort_learned(
        &self,
        asker: &OpenAi,
        harness: &Harness,
        id: &EngineId,
    ) -> Result<(Settled, Option<String>), Failure> {
        let learning = effort::learn(
            asker,
            harness,
            id,
            &Ask::of(&self.settings),
            self.settings.ask_budget.may_ask(),
        )
        .await
        .map_err(Failure::Open)?;
        Ok((self.effort_with(learning.learned)?, learning.not_kept))
    }

    /// The basis `flags` give against the config file `file` and the environment, or the refusal's text.
    fn resolve(
        os: Os,
        file: Option<&Path>,
        flags: &Flags<'_>,
        env: Env<'_>,
    ) -> Result<Self, String> {
        let settings = config::settings(os, file, flags, env).map_err(|error| error.to_string())?;
        Self::of(settings, flags, env).map_err(|error| error.to_string())
    }

    /// The engine the chat's settings name, for a row: its name in the config file, or that the address was given alone.
    fn chosen_words(&self) -> String {
        self.settings.engine.as_ref().map_or_else(
            || "the address this start was given".to_owned(),
            |chosen| chosen.name.to_string(),
        )
    }

    /// A reopened session continues on the engine it last ran on, `last` (its last `engine` entry, if it holds one): the
    /// settings are resolved again on that engine, the command line's other flags (`flags`) kept. Nothing changes when
    /// the person named an engine or an address on the command line (they win), when the session holds no entry, or when
    /// the start is on that engine already. The one rule of which engine a reopened session uses, for `tongs chat` and
    /// for `tongs run PROMPT` alike; each says what it means in its own words ([`Basis::reopened_on`], and the refusal
    /// of [`Failure::SessionEngine`]).
    ///
    /// An entry that names an engine of the config file the file no longer has, or whose settings cannot be used now, and
    /// an entry that names an address where the start is on an engine of the file (the session last ran on an address the
    /// command line gave, which cannot be found again), leave the start on what it chose, and the answer says why
    /// ([`Unplaced`]). A start that gives an address alone cannot tell yet whether it is on the engine the session left:
    /// that is asked of the engine once it has connected ([`Basis::engine_left_for_another`]).
    pub(crate) fn continue_on_last(
        &mut self,
        last: Option<&EngineEntry>,
        config: Option<&Path>,
        flags: &Flags<'_>,
        os: Os,
        env: Env<'_>,
    ) -> Option<Unplaced> {
        let last = last?;
        if names_engine(flags) {
            return None;
        }
        let instead = self.chosen_words();
        let unplaced = |because| Some(Unplaced { instead, because });
        let name = match &last.name {
            EngineName::Named(name) if self.chosen_words() == *name => return None,
            EngineName::Named(name) => name,
            // A start on an address alone, which only `$TONGS_ENDPOINT` gives (a file's `endpoint` is an engine's, and
            // comes with the engine chosen), may be on the very engine the session left: only the engine that answers
            // there says so, once it has connected ([`Basis::engine_left_for_another`]).
            EngineName::Addressed if self.settings.engine.is_none() => return None,
            EngineName::Addressed => return unplaced(Because::Addressed),
        };
        if !self.settings.engines.iter().any(|held| held == name) {
            return unplaced(Because::NotInFile { name: name.clone() });
        }
        let flags = Flags {
            engine: Some(name),
            ..*flags
        };
        match Self::resolve(os, config, &flags, env) {
            Ok(basis) => {
                // The session's own engine takes the start's place; what the command line named stays what it named.
                *self = Self {
                    asked: self.asked,
                    ..basis
                };
                None
            }
            Err(why) => unplaced(Because::Unusable {
                name: name.clone(),
                why,
            }),
        }
    }

    /// Whether the engine that answered at an address-only start is another engine than the one the reopened session last
    /// ran on, when that was an address too: `served` is what connected. The `engine` entry of an address holds the engine
    /// that served (backend, model, fingerprint) and never the URL, so the session continues when the same model answers
    /// at the address this start was given by `$TONGS_ENDPOINT` (a file's endpoint is an engine's, so a start on one is a
    /// start on an engine of the file), and writes nothing; another model answering there is the answer returned, for
    /// the chat to say and for `tongs run` to refuse.
    ///
    /// Nothing is asked of a start on a named engine (that is [`Basis::continue_on_last`]'s), of one the command line
    /// named (`asked`: the person's word moves the session), or of a session whose last entry is not an address.
    pub(crate) fn engine_left_for_another(
        &self,
        last: Option<&EngineEntry>,
        served: &EngineId,
    ) -> Option<Unplaced> {
        let last = last?;
        let left = &last.engine.served_model;
        if self.asked
            || self.settings.engine.is_some()
            || last.name != EngineName::Addressed
            || *left == served.served_model
        {
            return None;
        }
        Some(Unplaced {
            instead: self.chosen_words(),
            because: Because::OtherEngine {
                at: self.endpoint.clone(),
                was: left.to_string(),
                now: served.served_model.to_string(),
            },
        })
    }

    /// [`Basis::continue_on_last`] for the chat's command line, with the named row the chat draws when the session cannot
    /// continue where it last ran: `engine: <what> — it continues on <START>, what this start chose; <next step>`, the
    /// engine of the start in its place.
    pub(crate) fn reopened_on(
        &mut self,
        last: Option<&EngineEntry>,
        args: &ChatArgs,
        os: Os,
        env: Env<'_>,
    ) -> Option<String> {
        self.continue_on_last(last, args.config.as_deref(), &args.flags(), os, env)
            .map(|unplaced| unplaced.row())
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

/// Whether the command line names the engine the start runs on, by `--engine` or by an address: what it says then wins
/// over the engine a reopened session last ran on.
fn names_engine(flags: &Flags<'_>) -> bool {
    flags.engine.is_some() || flags.endpoint.is_some()
}

/// Whether the command line names what serves, by the engine, the address or the model: the sessions the host sends
/// requests in are then on it by the person's word, and their journals are made to say so as a `/model` move does
/// ([`Placed::started`]).
fn names_server(flags: &Flags<'_>) -> bool {
    names_engine(flags) || flags.model.is_some()
}

/// Why a reopened session does not continue on the engine it last ran on, and the engine this start chose in its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unplaced {
    /// What this start chose: the engine in the config file, or the address it was given alone.
    instead: String,
    because: Because,
}

/// The ways a reopened session's last engine cannot be found again.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Because {
    /// The last entry names an address the command line gave: nothing says where that was.
    Addressed,
    /// The last entry names an address, and the address this start resolved (`at`) serves model `now`, not `was`, the
    /// one the session last ran on.
    OtherEngine {
        at: String,
        was: String,
        now: String,
    },
    /// The last entry names engine `name`, which the config file does not have.
    NotInFile { name: String },
    /// The file has engine `name`, and its settings cannot be used now: `why` is the refusal's text.
    Unusable { name: String, why: String },
}

impl Unplaced {
    /// What is wrong, as a sentence that stands in a row and in a refusal alike: where the session last ran, and why it
    /// cannot run there now.
    pub(crate) fn what(&self) -> String {
        match &self.because {
            Because::Addressed => "this session last ran on an address the command line gave, which cannot be found again".to_owned(),
            Because::OtherEngine { at, was, now } => format!(
                "this session last ran on an address the command line gave, where {} served; the address this start was given, {}, serves {}",
                shown(was),
                shown(at),
                shown(now)
            ),
            Because::NotInFile { name } => format!("this session last ran on {name}, which the config file does not have"),
            Because::Unusable { name, why } => format!("this session last ran on {name}, whose settings cannot be used now ({why})"),
        }
    }

    /// The row the chat draws before its first prompt: it goes on with what the start chose.
    fn row(&self) -> String {
        let hint = match &self.because {
            Because::Addressed | Because::OtherEngine { .. } => {
                "; --endpoint URL starts it there again"
            }
            Because::NotInFile { .. } => "; /model lists the engines of the file",
            Because::Unusable { .. } => "",
        };
        format!(
            "engine: {} — it continues on {}, what this start chose{hint}",
            self.what(),
            self.instead
        )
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
            .chain(
                self.basis
                    .engine_left_for_another(self.last.as_ref(), engine)
                    .map(|why| why.row()),
            )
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
    /// On the engine the command line named ([`Basis::asked`]) or the model it named: every session the host sends a
    /// request in is made to say so, as a move's is, so the next start of the session, which names nothing, continues
    /// there. Chat and `tongs run PROMPT` start here when their command line says what serves, and as
    /// [`Placed::AsStarted`] when it does not.
    Asked {
        /// How an `engine` entry names it.
        name: EngineName,
        /// What serves.
        engine: EngineId,
    },
}

impl Placed {
    /// The engine `basis` names, which connected as `engine`: as the command line asked for it when it named the engine,
    /// an address or the model, else as the start chose it. The one constructor, for the chat and for a run alike.
    pub(crate) fn started(basis: &Basis, engine: EngineId) -> Self {
        let name = basis.entry_name();
        if basis.asked {
            Self::Asked { name, engine }
        } else {
            Self::AsStarted { name, engine }
        }
    }

    /// What serves now.
    pub(crate) const fn engine(&self) -> &EngineId {
        match self {
            Self::AsStarted { engine, .. }
            | Self::Moved { engine, .. }
            | Self::Asked { engine, .. } => engine,
        }
    }

    /// The engine's name in the config file; none for a chat started with an address alone and not moved.
    pub(crate) fn chosen(&self) -> Option<&str> {
        match self {
            Self::AsStarted {
                name: EngineName::Named(name),
                ..
            }
            | Self::Asked {
                name: EngineName::Named(name),
                ..
            }
            | Self::Moved { name, .. } => Some(name),
            Self::AsStarted {
                name: EngineName::Addressed,
                ..
            }
            | Self::Asked {
                name: EngineName::Addressed,
                ..
            } => None,
        }
    }

    /// The engine the chat moved to, when it moved: what the line the chat ends with repeats as `--engine`.
    pub(crate) fn moved(&self) -> Option<&str> {
        match self {
            Self::AsStarted { .. } | Self::Asked { .. } => None,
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
            Self::AsStarted { name, engine } | Self::Asked { name, engine } => EngineEntry {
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
    /// that never moved leaves as it is, and which a chat that moved, or a session the command line put on an engine,
    /// says it is not.
    const fn unrecorded(&self) -> Unrecorded {
        match self {
            Self::AsStarted { .. } => Unrecorded::AsStarted,
            Self::Moved { .. } | Self::Asked { .. } => Unrecorded::Record,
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
    /// Whether a move onto it may ask it whether it takes a thinking budget (the settings' `ask_budget`).
    may_ask: bool,
    /// Where and how to connect.
    config: OpenAiConfig,
    /// The address, for the header's name of what serves (a server that declares no backend is named by its host).
    endpoint: String,
    /// What the file says of the engine's context window: the window is the engine's own, so a move brings its own with
    /// it, settled with what the server declares when the move connects.
    window: Option<u64>,
    /// When to compact, as the engine's entry says.
    compact_at: CompactAt,
    /// Whether a new session on the engine sends reasoning back.
    reasoning: ReasoningRule,
    /// What the engine's requests ask for of the reasoning effort: its own entry's, else the file's, never the start's flag
    /// when it is another engine; settled when the move connects, with the facts kept for the engine.
    ask: Ask,
    /// What the file says of the engine's taking images: the session that moves onto it takes its sight from this and
    /// from what the server declares, as a session that started on it does.
    vision: Option<bool>,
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
            may_ask: basis.settings.ask_budget.may_ask(),
            config: basis.config.clone(),
            endpoint: basis.endpoint.clone(),
            window: basis.settings.context,
            compact_at: basis.settings.compact_at,
            reasoning: basis.settings.reasoning,
            ask: Ask::of(&basis.settings),
            vision: basis.settings.vision,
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
    Moved(Box<Moved>),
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
    /// The engine's context window (its entry's, or the server's) and compaction share (armed: a move is another
    /// engine's history of answers).
    pub(crate) context: Context,
    /// What the person is told of the engine the chat moved to, as sentences drawn as information: where the window came
    /// from when it is the server's or differs from the file's, and what a server without a readable model list left
    /// unknown.
    pub(crate) info: Vec<String>,
    /// The line that says the engine moved to is not on this machine ([`crate::reach::text`]), whatever the chat shows now:
    /// the controller draws it when the chat's `show.endpoint` says to, which `/set` may have changed since the start.
    pub(crate) reach: Option<String>,
    /// Whether a new session on it sends reasoning back, as its entry in the config file says.
    pub(crate) reasoning: ReasoningRule,
    /// The reasoning effort its requests ask for, as its entry in the config file says: a move leaves the old engine's
    /// level behind, since the levels are each engine's own.
    pub(crate) effort: Settled,
}

/// Why a move did not happen: each is one refusal, named, with its next step and the engine the chat stays on.
#[derive(Debug)]
enum Why {
    /// The engine's settings are unusable (the text is the refusal the resolution gave).
    Unusable { name: String, text: String },
    /// No engine of the file has this name: a name the UI had listed is gone from what the host holds.
    NotHeld { name: String },
    /// The facts kept for the engine could not be read.
    Facts { name: String, error: SessionError },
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
            Why::Facts { name, error } => format!(
                "switch_failed: {name} connected, but the facts kept for it were not read: {error} — {stays}"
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
    // What the engine's requests ask of the effort is settled with the facts kept for it, which are read by the engine's id,
    // known now, what its server declared at the connect, and, when neither says, one request to it; an ask no entry field and
    // nothing learned takes is a refusal of the move, as it is of a start. The move is the person's to cancel while it asks.
    let asker = effort::handle(&engine);
    let learning = select! {
        biased;
        () = cancel.cancelled() => return Connected::Stopped,
        learned = effort::learn(&asker, harness, &id, &prepared.ask, prepared.may_ask) => match learned {
            Ok(learning) => learning,
            Err(error) => {
                return failed(Why::Facts {
                    name: name.to_owned(),
                    error,
                });
            }
        },
    };
    let effort = match prepared.ask.settle(learning.learned) {
        Ok(effort) => effort,
        Err(refusal) => {
            return failed(Why::Unusable {
                name: name.to_owned(),
                text: refusal.to_string(),
            });
        }
    };
    // The default of an engine is not asked of a session that started with thinking off, as at a reopen.
    let effort = match crate::effort::for_move(session, effort) {
        Ok(effort) => effort,
        Err(_busy) => {
            return failed(Why::Session {
                name: name.to_owned(),
                error: SwitchError::Busy {
                    session: session.id(),
                },
            });
        }
    };
    let window = Window::settle(prepared.window, engine.context_window());
    let mut info = info_rows(
        window,
        prepared.compact_at,
        engine.unlisted().map(|why| (&id.served_model, why)),
        Sight::decide(prepared.vision, engine.declared_vision()),
    );
    info.extend(effort.asked.then(|| {
        format!(
            "the requests to {name} ask for {}, as its entry in the config file says; the effort the chat started with is left behind",
            effort.says()
        )
    }));
    // What the move could not keep of what its request settled, then an engine's own default, which is what the move asks for
    // when nothing was set, or why none is sent: said as the start says it.
    info.extend(learning.not_kept.map(|row| format!("{name}: {row}")));
    info.extend(effort.budget_row().map(|line| format!("{name}: {line}")));
    let held: Arc<dyn Engine> = Arc::new(engine);
    harness.adopt(held, prepared.facts.clone(), prepared.vision);
    let on = EngineEntry {
        name: EngineName::Named(name.to_owned()),
        engine: id.clone(),
    };
    let moved = async {
        session.use_engine(&on, Unrecorded::Record).await?;
        harness.make_default(&id)?;
        // The levels are each engine's own: the new engine's entry says what it is asked for, or nothing. Busy is the
        // setter's only refusal, and the move just held the session.
        session
            .set_reasoning(effort.reasoning.clone())
            .map_err(|_busy| SwitchError::Busy {
                session: session.id(),
            })
    }
    .await;
    match moved {
        Ok(()) => Connected::Moved(Box::new(Moved {
            name: name.to_owned(),
            served_by: served_by(&id.backend, &prepared.endpoint),
            context: Context::of(window.tokens(), prepared.compact_at),
            info,
            reach: reach::text(prepared.config.endpoint()),
            reasoning: prepared.reasoning,
            effort,
            engine: id,
        })),
        Err(error) => failed(Why::Session {
            name: name.to_owned(),
            error,
        }),
    }
}

#[cfg(test)]
mod tests;
