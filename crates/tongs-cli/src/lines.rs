use tongs_core::entry::Ended;
use tongs_core::events::TurnEnd;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::units::Tokens;

const NONE: &str = "-";

fn count(tokens: Option<Tokens>) -> String {
    tokens.map_or_else(|| NONE.to_owned(), |tokens| tokens.get().to_string())
}

pub(crate) fn end(end: &TurnEnd) -> String {
    match end {
        TurnEnd::Answered { finish } => finish.clone().unwrap_or_else(|| NONE.to_owned()),
        TurnEnd::Partial { ended } => match ended {
            Ended::Cancelled => "cancelled".to_owned(),
            Ended::Cut => "cut".to_owned(),
            Ended::StreamError { error } => {
                format!("error:{}", error.kind.as_deref().unwrap_or("unknown"))
            }
            Ended::Malformed { .. } => "error:malformed".to_owned(),
            Ended::FirstTokenTimeout { .. } => "error:first_token_timeout".to_owned(),
            Ended::Stalled { .. } => "error:stalled".to_owned(),
        },
        TurnEnd::Refused { error } => {
            format!("refused:{}", error.kind.as_deref().unwrap_or("unknown"))
        }
        TurnEnd::Empty { reask, .. } => format!("empty:{}", reask.as_str()),
    }
}

pub(crate) fn outcome(
    ordinal: u32,
    usage: &Usage,
    reread: Option<Tokens>,
    verdict: &Verdict,
    ended: &TurnEnd,
) -> String {
    let (prompt, cached) = match usage.reused {
        Reused::Reported { prompt, cached } => (Some(prompt), Some(cached)),
        Reused::PromptOnly { prompt } => (Some(prompt), None),
        Reused::NotReported => (None, None),
    };
    format!(
        "{ordinal} {} {} {} {} {} {}",
        count(prompt),
        count(cached),
        count(reread),
        count(verdict.floor()),
        verdict.name(),
        end(ended)
    )
}

#[cfg(test)]
mod tests;
