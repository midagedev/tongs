//! The reasoning effort a session's requests ask for: the `--effort` flag, else the config file's `effort`, held to what
//! the engine is declared to take.
//!
//! How a server takes an ask to think less or more is a fact about the server that no request reveals, and a field it does
//! not know may be refused or taken and ignored. Only the person who set the engine up knows, so the engine's entry says
//! it (`effort_field`, a named choice and never a guess from the address) and tongs sends nothing else:
//!
//! | `effort_field` | takes | sent as |
//! |---|---|---|
//! | `reasoning_effort` | the levels in the entry's `effort_levels` | the request field `reasoning_effort` |
//! | `thinking` | `off` | the request field `thinking`, `{"type":"disabled"}` |
//! | `template_kwargs` | `off` | the session's render settings, `{"enable_thinking":false}`, in its first header |
//!
//! A value the entry does not declare, and any value for an entry that declares nothing, is a refusal by name before the
//! first request. Of the three only `template_kwargs` is in the header, so a session that did not start with it is not
//! given it later: a reopen or a move that asks for it says so by name.

use tongs_core::run::{Session, SessionError};
use tongs_core::wire::{Reasoning, ReasoningEffort, RenderSettings, Thinking};

use crate::args::ArgError;
use crate::config::{self, Origin, Resolved};
use crate::failure::Failure;

/// The render settings `template_kwargs` writes for `off`.
const TEMPLATE_OFF: &str = r#"{"enable_thinking":false}"#;

/// What a person asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effort {
    /// No thinking, as the engine takes the ask.
    Off,
    /// A level of effort.
    Level(ReasoningEffort),
}

impl Effort {
    /// The effort a word names: `off`, `low`, `medium`, `high`, `xhigh` or `max`.
    pub(crate) fn from_word(word: &str) -> Option<Self> {
        if word == "off" {
            return Some(Self::Off);
        }
        ReasoningEffort::from_word(word).map(Self::Level)
    }

    /// The word the effort is spelled with, in a flag and in the file.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Level(level) => level.word(),
        }
    }

    /// Whether an engine declared to take its efforts as `field`, with `levels`, takes this one.
    pub(crate) fn declared(self, field: Option<EffortField>, levels: &[ReasoningEffort]) -> bool {
        match (self, field) {
            (Self::Off, Some(EffortField::Thinking | EffortField::TemplateKwargs)) => true,
            (Self::Level(level), Some(EffortField::ReasoningEffort)) => levels.contains(&level),
            (Self::Off, Some(EffortField::ReasoningEffort))
            | (Self::Level(_), Some(EffortField::Thinking | EffortField::TemplateKwargs))
            | (_, None) => false,
        }
    }
}

/// How an engine is declared to take an effort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffortField {
    /// The request field `reasoning_effort`, for the levels the entry lists.
    ReasoningEffort,
    /// The request field `thinking`, for `off`.
    Thinking,
    /// The session's render settings, for `off`.
    TemplateKwargs,
}

impl EffortField {
    /// The field a word names.
    pub(crate) fn from_word(word: &str) -> Option<Self> {
        [Self::ReasoningEffort, Self::Thinking, Self::TemplateKwargs]
            .into_iter()
            .find(|field| field.word() == word)
    }

    /// The word the field is spelled with in the file.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::ReasoningEffort => "reasoning_effort",
            Self::Thinking => "thinking",
            Self::TemplateKwargs => "template_kwargs",
        }
    }
}

/// What an engine is declared to take, kept with the effort settled so that a session's carried ask can be held to it too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Declared {
    field: Option<EffortField>,
    /// Bit `n` is [`ReasoningEffort::ALL`]`[n]`.
    levels: u8,
}

impl Declared {
    fn of(field: Option<EffortField>, listed: &[ReasoningEffort]) -> Self {
        let levels = ReasoningEffort::ALL
            .iter()
            .enumerate()
            .filter(|(_, level)| listed.contains(level))
            .fold(0, |bits, (at, _)| bits | (1 << at));
        Self { field, levels }
    }

    /// Whether requests under `reasoning` are ones the engine is declared to take (none asked is always).
    fn takes(self, reasoning: Reasoning) -> bool {
        let level_ok = reasoning.effort.is_none_or(|level| {
            self.field == Some(EffortField::ReasoningEffort)
                && ReasoningEffort::ALL
                    .iter()
                    .position(|each| *each == level)
                    .is_some_and(|at| self.levels & (1 << at) != 0)
        });
        let thinking_ok = reasoning.thinking.is_none() || self.field == Some(EffortField::Thinking);
        level_ok && thinking_ok
    }
}

/// What a start or a move settled: the fields of every request, whether the first header carries the switch, and what the
/// engine is declared to take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settled {
    /// The reasoning fields the requests carry; none when nothing was asked or the ask is in the header.
    pub(crate) reasoning: Reasoning,
    /// Whether a session made now writes `{"enable_thinking":false}` as its render settings.
    pub(crate) template_off: bool,
    /// Whether the start or the file asked for any effort.
    pub(crate) asked: bool,
    declared: Declared,
}

impl Settled {
    /// The render settings a new session is made with, when the ask is in the header.
    ///
    /// # Errors
    ///
    /// [`Failure::SessionEffort`] when the constant settings are refused, which is a defect.
    pub(crate) fn settings(self) -> Result<Option<RenderSettings>, Failure> {
        if !self.template_off {
            return Ok(None);
        }
        RenderSettings::from_json(TEMPLATE_OFF)
            .map(Some)
            .map_err(|error| Failure::SessionEffort {
                name: "internal",
                why: format!("the render settings for effort off were refused: {error} — this is a defect in tongs; report it"),
            })
    }
}

impl Settled {
    /// A settled ask of nothing, for an engine declared as `field` with `levels`.
    pub(crate) fn declaring(field: Option<EffortField>, levels: &[ReasoningEffort]) -> Self {
        Self {
            declared: Declared::of(field, levels),
            ..Self::default()
        }
    }

    /// What the settled ask is, in words a row says.
    pub(crate) fn says(self) -> String {
        if self.template_off {
            return "off through `template_kwargs`, which a session's first header holds, so a move does not apply it".to_owned();
        }
        words(self.reasoning)
    }
}

/// Why an ask is refused: the text the file's key and the flag are refused with.
#[derive(Clone, Copy)]
enum Refusal {
    NoField,
    NoLevels,
    NotListed,
    OffOfALevelField,
    LevelOfASwitch,
}

impl Refusal {
    /// Why the file's key is refused.
    const fn why(self) -> &'static str {
        match self {
            Self::NoField => {
                "asks for an effort of an engine that declares no `effort_field`: set it in the engine's entry (reasoning_effort, thinking or template_kwargs)"
            }
            Self::NoLevels => {
                "asks for a level of an engine that lists no `effort_levels`, so the server is not known to take one"
            }
            Self::NotListed => "is not one of the engine's `effort_levels`",
            Self::OffOfALevelField => {
                "asks for off of an engine whose `effort_field` is reasoning_effort, which has no word for it: declare thinking or template_kwargs where the server takes one"
            }
            Self::LevelOfASwitch => {
                "asks for a level of an engine whose `effort_field` is a switch that takes off only"
            }
        }
    }

    /// What the flag is refused with.
    const fn expected(self) -> &'static str {
        match self {
            Self::NoField => {
                "a value the engine's entry declares it takes, and this engine declares no `effort_field`: set it (reasoning_effort, thinking or template_kwargs) in the engine's entry in the config file (a start by --endpoint alone has none: name an engine with --engine), or leave --effort out"
            }
            Self::NoLevels => {
                "a level the engine's entry in the config file lists in `effort_levels`, and this engine lists none: add `effort_levels` to its entry, or leave --effort out"
            }
            Self::NotListed => {
                "a level the engine's entry in the config file lists in `effort_levels`: add the level there if the server takes it, or ask for one it lists"
            }
            Self::OffOfALevelField => {
                "a level: this engine's `effort_field` is reasoning_effort, which has no word for off; declare thinking or template_kwargs in the entry where the server takes one"
            }
            Self::LevelOfASwitch => {
                "off: this engine's `effort_field` is a switch that takes off only"
            }
        }
    }
}

/// How `effort` is to be sent to an engine declared as `declared`, or why it is refused.
fn express(
    effort: Effort,
    declared: Declared,
    listed: &[ReasoningEffort],
) -> Result<Settled, Refusal> {
    let mut settled = Settled {
        declared,
        asked: true,
        ..Settled::default()
    };
    match (effort, declared.field) {
        (_, None) => return Err(Refusal::NoField),
        (Effort::Level(level), Some(EffortField::ReasoningEffort)) => {
            if listed.is_empty() {
                return Err(Refusal::NoLevels);
            }
            if !listed.contains(&level) {
                return Err(Refusal::NotListed);
            }
            settled.reasoning.effort = Some(level);
        }
        (Effort::Off, Some(EffortField::ReasoningEffort)) => return Err(Refusal::OffOfALevelField),
        (Effort::Level(_), Some(EffortField::Thinking | EffortField::TemplateKwargs)) => {
            return Err(Refusal::LevelOfASwitch);
        }
        (Effort::Off, Some(EffortField::Thinking)) => {
            settled.reasoning.thinking = Some(Thinking::Disabled);
        }
        (Effort::Off, Some(EffortField::TemplateKwargs)) => settled.template_off = true,
    }
    Ok(settled)
}

/// What the session's requests ask for, held to what the chosen engine is declared to take. A value the engine does not
/// declare is refused: a flag's as [`ArgError::BadValue`], the file's as the file's own bad value.
///
/// # Errors
///
/// [`Failure::Args`] for a flag's value the engine does not declare, [`Failure::ConfigFile`] for the file's.
pub(crate) fn settle(resolved: &Resolved) -> Result<Settled, Failure> {
    let declared = Declared::of(resolved.effort_field, &resolved.effort_levels);
    let Some((effort, origin)) = &resolved.effort else {
        return Ok(Settled::declaring(
            resolved.effort_field,
            &resolved.effort_levels,
        ));
    };
    express(*effort, declared, &resolved.effort_levels).map_err(|refusal| match origin {
        Origin::File(at) => Failure::ConfigFile(config::Error::BadValue {
            path: at.path.clone(),
            key: at.key.clone(),
            why: refusal.why(),
        }),
        Origin::Flag | Origin::Env(_) => Failure::Args(ArgError::BadValue {
            flag: "--effort",
            given: effort.word().to_owned(),
            expected: refusal.expected(),
        }),
    })
}

/// Puts a reopened `session`'s next requests under what `settled` says: what was asked for, else what its last request
/// carried when the engine is declared to take it.
///
/// # Errors
///
/// [`Failure::Open`] when a call of the session is running (a session just opened has none), and
/// [`Failure::SessionEffort`] when the ask is the header's and the session started without it, or when nothing was asked
/// and the session's last request carried an effort this engine is not declared to take.
pub(crate) fn apply(session: &Session, settled: Settled) -> Result<(), Failure> {
    if settled.template_off && !header_is_off(session).map_err(Failure::Open)? {
        return Err(Failure::SessionEffort {
            name: "session_effort_in_header",
            why: "`--effort off` is `effort_field` template_kwargs for this engine, which is written in a session's first header, and this session was started without it — start a new session, or leave the effort out".to_owned(),
        });
    }
    let carried = session.reasoning().map_err(Failure::Open)?;
    let reasoning = if settled.asked {
        settled.reasoning
    } else if settled.declared.takes(carried) {
        carried
    } else {
        return Err(Failure::SessionEffort {
            name: "session_effort_not_taken",
            why: format!(
                "the session's last request asked for {}, which this engine's entry does not declare it takes — pass `--effort` for one it does, or use the engine the session ran on",
                words(carried)
            ),
        });
    };
    session.set_reasoning(reasoning).map_err(Failure::Open)
}

/// Puts a session opened inside a running chat under what `settled` says, which is the chat's current engine's: what was
/// asked for, else what the session's last request carried when the engine is declared to take it. Where [`apply`] refuses
/// at the start, a chat that is already drawn says so in a row and goes on without the effort it cannot ask for: the row
/// is returned.
///
/// # Errors
///
/// [`SessionError::Busy`] when a call of the session is running, which one just opened has none.
pub(crate) fn carry(session: &Session, settled: Settled) -> Result<Option<String>, SessionError> {
    let carried = session.reasoning()?;
    let (reasoning, row) = if settled.asked {
        let lacks = settled.template_off && !header_is_off(session)?;
        let row = lacks.then(|| "session_effort_in_header: this session was started without the effort off that this engine's entry asks for in a session's first header, so its requests ask for none of it — start a new session to have it".to_owned());
        (settled.reasoning, row)
    } else if settled.declared.takes(carried) {
        (carried, None)
    } else {
        let row = format!(
            "session_effort_not_taken: this session's last request asked for {}, which this engine's entry does not declare it takes, so its requests ask for none",
            words(carried)
        );
        (Reasoning::default(), Some(row))
    };
    session.set_reasoning(reasoning)?;
    Ok(row)
}

/// Whether the session's first header carries `enable_thinking: false` among its render settings.
fn header_is_off(session: &Session) -> Result<bool, SessionError> {
    let settings = session.render_settings()?;
    Ok(settings.is_some_and(|text| {
        serde_json::from_str::<serde_json::Value>(text.as_json()).is_ok_and(|value| {
            value.get("enable_thinking") == Some(&serde_json::Value::Bool(false))
        })
    }))
}

/// `reasoning` in the words of the request fields it makes.
fn words(reasoning: Reasoning) -> String {
    let mut parts = Vec::new();
    if let Some(level) = reasoning.effort {
        parts.push(format!("`reasoning_effort` {}", level.word()));
    }
    if reasoning.thinking.is_some() {
        parts.push("`thinking` disabled".to_owned());
    }
    parts.join(" and ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(field: Option<EffortField>, levels: &[ReasoningEffort]) -> Declared {
        Declared::of(field, levels)
    }

    #[test]
    fn each_declaration_takes_the_values_its_table_row_says_and_no_others() {
        let levels = [ReasoningEffort::High];
        let table = [
            (
                Effort::Level(ReasoningEffort::High),
                Some(EffortField::ReasoningEffort),
                true,
            ),
            (
                Effort::Level(ReasoningEffort::Low),
                Some(EffortField::ReasoningEffort),
                false,
            ),
            (Effort::Off, Some(EffortField::ReasoningEffort), false),
            (Effort::Off, Some(EffortField::Thinking), true),
            (Effort::Off, Some(EffortField::TemplateKwargs), true),
            (
                Effort::Level(ReasoningEffort::High),
                Some(EffortField::Thinking),
                false,
            ),
            (
                Effort::Level(ReasoningEffort::High),
                Some(EffortField::TemplateKwargs),
                false,
            ),
            (Effort::Off, None, false),
            (Effort::Level(ReasoningEffort::High), None, false),
        ];
        for (effort, field, takes) in table {
            assert_eq!(
                effort.declared(field, &levels),
                takes,
                "{effort:?} of {field:?}"
            );
            assert_eq!(
                express(effort, declared(field, &levels), &levels).is_ok(),
                takes,
                "{effort:?} of {field:?}: the table and the settling agree"
            );
        }
    }

    #[test]
    fn a_carried_ask_is_taken_only_by_the_declaration_that_makes_it() {
        let high = Reasoning {
            effort: Some(ReasoningEffort::High),
            thinking: None,
        };
        let off = Reasoning {
            effort: None,
            thinking: Some(Thinking::Disabled),
        };
        let listing = declared(Some(EffortField::ReasoningEffort), &[ReasoningEffort::High]);
        assert!(listing.takes(high) && listing.takes(Reasoning::default()));
        assert!(
            !listing.takes(off),
            "a switch is not taken by a level field"
        );
        assert!(!declared(Some(EffortField::ReasoningEffort), &[ReasoningEffort::Low]).takes(high));
        assert!(declared(Some(EffortField::Thinking), &[]).takes(off));
        assert!(
            !declared(None, &[]).takes(high),
            "an engine that declares nothing takes no carried effort"
        );
        assert!(declared(None, &[]).takes(Reasoning::default()));
    }

    #[test]
    fn the_constant_render_settings_are_an_object() {
        assert!(RenderSettings::from_json(TEMPLATE_OFF).is_ok());
    }
}
