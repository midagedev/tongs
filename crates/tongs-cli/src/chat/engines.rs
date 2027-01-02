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
use tongs_core::probe::AskAgain;
use tongs_core::run::{Harness, RunError, Session, SessionError, SwitchError, Unrecorded};
use tongs_core::sight::Sight;
use tongs_core::store::Store;
use tongs_core::units::Millis;
use tongs_core::wire::ReasoningRule;
use tongs_tui::{Engine as EngineRow, Tokens, is_terminal_hazard};

use super::context::{Context, Window, info_rows};
use super::served_by;
use crate::app::{Env, engine_config};
use crate::args::ChatArgs;
use crate::config::{self, CacheRelease, CompactAt, Flags, Resolved};
use crate::effort::{self, Ask, Learned, Settled};
use crate::failure::Failure;
use crate::reach;
use crate::server::Aim;
use crate::state_dir::Os;

pub(crate) struct Basis {
    pub(crate) settings: Resolved,
    pub(crate) endpoint: String,
    pub(crate) facts: EngineFacts,
    pub(crate) config: OpenAiConfig,
    owed: Option<Failure>,
    asked: bool,
    goes_on_with_a_budget: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LastRun {
    pub(crate) engine: Option<EngineEntry>,
    pub(crate) had_a_budget: bool,
}

impl Basis {
    pub(crate) fn aim(&self) -> Aim {
        Aim::new(self.endpoint.clone(), self.config.clone())
    }

    pub(crate) fn of(settings: Resolved, flags: &Flags<'_>, env: Env<'_>) -> Result<Self, Failure> {
        let mut basis = Self::of_owing(settings, flags, env)?;
        basis.pay()?;
        Ok(basis)
    }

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
            goes_on_with_a_budget: false,
        })
    }

    pub(crate) fn pay(&mut self) -> Result<(), Failure> {
        self.owed.take().map_or(Ok(()), Err)
    }

    pub(crate) fn effort_with(&self, learned: Learned) -> Result<Settled, Failure> {
        Ask::of(&self.settings).settle(learned)
    }

    pub(crate) async fn effort_learned(
        &self,
        asker: &OpenAi,
        harness: &Harness,
        id: &EngineId,
        may_probe: bool,
        limit: Millis,
        told: &mut impl FnMut(AskAgain),
    ) -> Result<(Settled, Option<String>), Failure> {
        let ask = Ask::of(&self.settings);
        // WHY: a session that had a budget where no fact is kept lost the fact (a full disk, a removed file): it is asked for again.
        let may_ask =
            (may_probe || self.goes_on_with_a_budget) && self.settings.ask_budget.may_ask();
        let learning = if ask.ends_if_unsettled() {
            effort::learn_while_busy(asker, harness, id, &ask, may_ask, limit, told).await
        } else {
            effort::learn(asker, harness, id, &ask, may_ask).await
        }
        .map_err(Failure::Open)?;
        Ok((self.effort_with(learning.learned)?, learning.not_kept))
    }

    pub(crate) const fn goes_on_from(&mut self, last: &LastRun) {
        self.goes_on_with_a_budget = last.had_a_budget;
    }

    fn resolve(
        os: Os,
        file: Option<&Path>,
        flags: &Flags<'_>,
        env: Env<'_>,
    ) -> Result<Self, String> {
        let settings = config::settings(os, file, flags, env).map_err(|error| error.to_string())?;
        Self::of(settings, flags, env).map_err(|error| error.to_string())
    }

    fn chosen_words(&self) -> String {
        self.settings.engine.as_ref().map_or_else(
            || "the address this start was given".to_owned(),
            |chosen| chosen.name.to_string(),
        )
    }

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
                *self = Self {
                    asked: self.asked,
                    goes_on_with_a_budget: self.goes_on_with_a_budget,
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

    pub(crate) fn reopened_on(
        &mut self,
        last: Option<&EngineEntry>,
        args: &ChatArgs,
        os: Os,
        env: Env<'_>,
    ) -> Option<String> {
        let folder = self.settings.folder.clone();
        let flags = Flags {
            folder: folder.as_deref(),
            ..args.flags()
        };
        self.continue_on_last(last, args.config.as_deref(), &flags, os, env)
            .map(|unplaced| unplaced.row())
    }

    fn entry_name(&self) -> EngineName {
        self.settings
            .engine
            .as_ref()
            .map_or(EngineName::Addressed, |chosen| {
                EngineName::Named(chosen.name.to_string())
            })
    }
}

fn names_engine(flags: &Flags<'_>) -> bool {
    flags.engine.is_some() || flags.endpoint.is_some()
}

fn names_server(flags: &Flags<'_>) -> bool {
    names_engine(flags) || flags.model.is_some()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unplaced {
    instead: String,
    because: Because,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Because {
    Addressed,
    OtherEngine {
        at: String,
        was: String,
        now: String,
    },
    NotInFile {
        name: String,
    },
    Unusable {
        name: String,
        why: String,
    },
}

impl Unplaced {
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

pub(crate) struct Engaged {
    pub(crate) basis: Basis,
    pub(crate) engines: Arc<Engines>,
    pub(crate) note: Option<String>,
    pub(crate) last: Option<EngineEntry>,
}

impl Engaged {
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

fn shown(text: &str) -> String {
    ListedText::new(text)
        .as_str()
        .chars()
        .map(|c| if is_terminal_hazard(c) { '\u{fffd}' } else { c })
        .collect()
}

pub(crate) async fn last_run(store: &dyn Store, session: SessionId) -> LastRun {
    Journal::view(store, session).await.map_or_else(
        |_unread| LastRun::default(),
        |tree| LastRun {
            engine: tree.engine_entry().cloned(),
            had_a_budget: tree.last_request_had_a_budget(),
        },
    )
}

#[derive(Clone, Debug)]
pub(crate) enum Placed {
    AsStarted { name: EngineName, engine: EngineId },
    Moved { name: String, engine: EngineId },
    Asked { name: EngineName, engine: EngineId },
}

impl Placed {
    pub(crate) fn started(basis: &Basis, engine: EngineId) -> Self {
        let name = basis.entry_name();
        if basis.asked {
            Self::Asked { name, engine }
        } else {
            Self::AsStarted { name, engine }
        }
    }

    pub(crate) const fn engine(&self) -> &EngineId {
        match self {
            Self::AsStarted { engine, .. }
            | Self::Moved { engine, .. }
            | Self::Asked { engine, .. } => engine,
        }
    }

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

    pub(crate) fn moved(&self) -> Option<&str> {
        match self {
            Self::AsStarted { .. } | Self::Asked { .. } => None,
            Self::Moved { name, .. } => Some(name),
        }
    }

    pub(crate) fn moved_to(&mut self, moved: &Moved) {
        *self = Self::Moved {
            name: moved.name.clone(),
            engine: moved.engine.clone(),
        };
    }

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

    const fn unrecorded(&self) -> Unrecorded {
        match self {
            Self::AsStarted { .. } => Unrecorded::AsStarted,
            Self::Moved { .. } | Self::Asked { .. } => Unrecorded::Record,
        }
    }

    pub(crate) async fn keep(&self, session: &Session) -> Result<(), RunError> {
        session
            .use_engine(&self.entry(), self.unrecorded())
            .await
            .map(|_| ())
            .map_err(|error| RunError::EngineNotRecorded { error })
    }
}

struct Prepared {
    facts: EngineFacts,
    may_ask: bool,
    config: OpenAiConfig,
    endpoint: String,
    window: Option<u64>,
    compact_at: CompactAt,
    reasoning: ReasoningRule,
    ask: Ask,
    vision: Option<bool>,
    cache_release: CacheRelease,
}

pub(crate) struct Engines {
    by_name: BTreeMap<String, Result<Prepared, String>>,
}

impl fmt::Debug for Engines {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.by_name.keys()).finish()
    }
}

impl Prepared {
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
            cache_release: basis.settings.cache_release,
        }
    }
}

impl Engines {
    pub(crate) fn aim(&self, name: &str) -> Option<Aim> {
        match self.by_name.get(name) {
            Some(Ok(prepared)) => {
                Some(Aim::new(prepared.endpoint.clone(), prepared.config.clone()))
            }
            Some(Err(_)) | None => None,
        }
    }

    // WHY: an entry that cannot be used is listed by its name alone; choosing it says why.
    pub(crate) fn listed(&self, names: &[String]) -> Vec<EngineRow> {
        names
            .iter()
            .map(|name| match self.by_name.get(name) {
                Some(Ok(prepared)) => EngineRow {
                    model: prepared.config.named_model().map(ToString::to_string),
                    host: Some(prepared.config.endpoint().authority().to_owned()),
                    ..EngineRow::named(name)
                },
                Some(Err(_)) | None => EngineRow::named(name),
            })
            .collect()
    }

    pub(crate) fn of(start: &Basis, os: Os, file: Option<&Path>, env: Env<'_>) -> Self {
        let started = start
            .settings
            .engine
            .as_ref()
            .map(|chosen| chosen.name.to_string());
        let by_name = tongs_core::sort::sorted_map(start.settings.engines.iter().map(|name| {
            let prepared = if started.as_deref() == Some(name) {
                Ok(Prepared::of(start))
            } else {
                let flags = Flags {
                    engine: Some(name),
                    folder: start.settings.folder.as_deref(),
                    ..Flags::default()
                };
                Basis::resolve(os, file, &flags, env).map(|basis| Prepared::of(&basis))
            };
            (name.clone(), prepared)
        }));
        Self { by_name }
    }
}

#[derive(Debug)]
pub(crate) enum Connected {
    Moved(Box<Moved>),
    Stopped,
    Failed(Refusal),
}

#[derive(Debug)]
pub(crate) struct Moved {
    pub(crate) name: String,
    pub(crate) engine: EngineId,
    pub(crate) served_by: String,
    pub(crate) address: String,
    pub(crate) window: Option<Tokens>,
    pub(crate) context: Context,
    pub(crate) info: Vec<String>,
    pub(crate) reach: Option<String>,
    pub(crate) reasoning: ReasoningRule,
    pub(crate) effort: Settled,
    pub(crate) cache_release: CacheRelease,
}

#[derive(Debug)]
enum Why {
    Unusable {
        name: String,
        text: String,
    },
    NotHeld {
        name: String,
    },
    Facts {
        name: String,
        error: SessionError,
    },
    Connect {
        name: String,
        error: tongs_core::engine::openai::ConnectError,
    },
    Session {
        name: String,
        error: tongs_core::run::SwitchError,
    },
}

impl Why {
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
    let window = Window::settle(prepared.window, engine.loaded_window());
    let mut info = info_rows(
        window,
        engine.unlisted().map(|why| (&id.served_model, why)),
        Sight::decide(prepared.vision, engine.declared_vision()),
    );
    info.extend(effort.asked.then(|| {
        format!(
            "the requests to {name} ask for {}, as its entry in the config file says; the effort the chat started with is left behind",
            effort.says()
        )
    }));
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
        crate::effort::shape(session, effort.reasoning.clone(), &effort.extra_body).map_err(
            |_refused| SwitchError::Busy {
                session: session.id(),
            },
        )
    }
    .await;
    match moved {
        Ok(()) => Connected::Moved(Box::new(Moved {
            name: name.to_owned(),
            served_by: served_by(&id.backend, &prepared.endpoint),
            address: prepared.config.endpoint().authority().to_owned(),
            window: window.tokens().map(Tokens),
            context: Context::of(window.tokens(), prepared.compact_at),
            info,
            reach: reach::text(prepared.config.endpoint()),
            reasoning: prepared.reasoning,
            effort,
            engine: id,
            cache_release: prepared.cache_release,
        })),
        Err(error) => failed(Why::Session {
            name: name.to_owned(),
            error,
        }),
    }
}

#[cfg(test)]
mod tests;
