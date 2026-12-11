//! Which engine a server is (design §4.2): the served model, the serving software and a fingerprint of the model and
//! its template, from the model list and, where the server has one, `/props`. A fact keyed by this `EngineId` follows
//! the model across launches, ports and URLs, so nothing here reads the URL, and nothing that changes on each launch.

use std::fmt;

use super::props::Props;
use crate::engine::{EngineId, ModelName};

/// What an `EngineId` field is when the server declares nothing for it.
const UNKNOWN: &str = "unknown";

/// How many served models an error names before it says how many more there are.
// PIN(2026-12-09): design value; a line a person reads in one glance.
const NAMED: usize = 6;

/// Why the served model could not be settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityError {
    /// The server lists no model and none was named.
    NoModels,
    /// A model was named that the server does not list.
    NotServed {
        /// The name given.
        asked: String,
        /// The ids the server lists.
        served: Vec<String>,
    },
    /// The server lists several models, none was named, and the server does not say which it serves.
    Ambiguous {
        /// The ids the server lists.
        served: Vec<String>,
    },
}

/// `a, b, c and 4 more`: at most [`NAMED`] names.
fn names(served: &[String]) -> String {
    let shown = served.iter().take(NAMED).cloned().collect::<Vec<_>>();
    let rest = served.len().saturating_sub(NAMED);
    if rest == 0 {
        shown.join(", ")
    } else {
        format!("{} and {rest} more", shown.join(", "))
    }
}

/// `<name>: <what> — <next step>` (R3, design §12).
impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoModels => f.write_str(
                "no_model: the server lists no model — name the model to ask for (tongs run --model NAME)",
            ),
            Self::NotServed { asked, served } => write!(
                f,
                "model_not_served: the server serves {}, not {asked} — pick one of them (tongs run --model NAME)",
                names(served)
            ),
            Self::Ambiguous { served } => write!(
                f,
                "model_ambiguous: the server serves {} and does not say which to use — pick one (tongs run --model NAME)",
                names(served)
            ),
        }
    }
}

impl std::error::Error for IdentityError {}

/// The engine a server is: the model `configured`, else the one the server declares or lists; the software it declares
/// and the fingerprint of what it declares, `unknown` where it declares nothing.
///
/// # Errors
///
/// [`IdentityError::NotServed`] when a model is named and the list does not hold it; [`IdentityError::NoModels`] and
/// [`IdentityError::Ambiguous`] when none is named and the list does not settle one.
pub(crate) fn identify(
    configured: Option<&ModelName>,
    listed: &[String],
    props: Option<&Props>,
) -> Result<EngineId, IdentityError> {
    let served = match configured {
        Some(asked) => {
            // An empty list is a server that does not say what it serves: the name given is then all there is.
            if !listed.is_empty() && !listed.iter().any(|id| id == asked.as_str()) {
                return Err(IdentityError::NotServed {
                    asked: asked.as_str().to_owned(),
                    served: listed.to_vec(),
                });
            }
            asked.clone()
        }
        None => settled(listed, props)?,
    };
    Ok(engine(served, props))
}

/// The engine of a server whose model list could not be read, for the model the person named: the name given is all
/// there is of the model, and the software and the fingerprint are what `/props` declares or `unknown`, exactly as for a
/// server that lists its models and declares nothing. Nothing here reads the URL, so the facts a session keeps under
/// this id follow the model across launches and addresses as they do for a server with a list.
pub(crate) fn identify_unlisted(model: &ModelName, props: Option<&Props>) -> EngineId {
    engine(model.clone(), props)
}

/// The engine serving `served`, as `props` declares its software and fingerprint.
fn engine(served: ModelName, props: Option<&Props>) -> EngineId {
    EngineId {
        backend: props
            .and_then(Props::software)
            .unwrap_or(UNKNOWN)
            .to_owned(),
        served_model: served,
        fingerprint: props
            .and_then(Props::fingerprint)
            .unwrap_or_else(|| UNKNOWN.to_owned()),
    }
}

/// The model nothing named: the one a server that declares its software says it serves, else the only one listed.
fn settled(listed: &[String], props: Option<&Props>) -> Result<ModelName, IdentityError> {
    if let Some(props) = props
        && props.software().is_some()
        && let Some(alias) = props.model_alias()
    {
        return Ok(ModelName::new(alias));
    }
    match listed {
        [] => Err(IdentityError::NoModels),
        [only] => Ok(ModelName::new(only.as_str())),
        several => Err(IdentityError::Ambiguous {
            served: several.to_vec(),
        }),
    }
}

#[cfg(test)]
mod tests;
