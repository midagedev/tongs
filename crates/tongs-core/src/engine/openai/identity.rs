use std::fmt;

use super::pages::Props;
use crate::engine::{EngineId, ModelName};

const UNKNOWN: &str = "unknown";

// PIN(2026-12-09): design value; a line a person reads in one glance.
const NAMED: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityError {
    NoModels,
    NotServed { asked: String, served: Vec<String> },
    Ambiguous { served: Vec<String> },
}

fn names(served: &[String]) -> String {
    let shown = served.iter().take(NAMED).cloned().collect::<Vec<_>>();
    let rest = served.len().saturating_sub(NAMED);
    if rest == 0 {
        shown.join(", ")
    } else {
        format!("{} and {rest} more", shown.join(", "))
    }
}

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

pub(crate) fn identify(
    configured: Option<&ModelName>,
    listed: &[String],
    props: Option<&Props>,
) -> Result<EngineId, IdentityError> {
    let served = match configured {
        Some(asked) => {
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

pub(crate) fn identify_unlisted(model: &ModelName, props: Option<&Props>) -> EngineId {
    engine(model.clone(), props)
}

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
