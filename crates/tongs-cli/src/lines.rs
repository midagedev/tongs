//! The outcome line of `tongs run` (design §11.2): one line a model turn, space-separated,
//!
//! ```text
//! turn prompt cached reread floor verdict end
//! ```
//!
//! - `turn`: the line's ordinal in the session, from 1. The run's own turn number restarts at 1 in every run, so a
//!   script of five runs would print five 1s; a person reading the lines needs the order the session sent them in.
//! - `prompt`, `cached`: the counts the server reported for this request, `-` when it reported none (a cancelled or cut
//!   turn, or a server that says nothing).
//! - `reread`: `prompt - cached`, `-` when there are no counts.
//! - `floor`: the tokens a fact says the server must have reused, `-` when no fact backs one.
//! - `verdict`: `met`, `missed`, `displaced`, `unknown`, `no_floor` or `not_reported`.
//! - `end`: the finish reason as the server sent it, or `cancelled`, `cut`, `error:<type>` for a turn that ended
//!   short. A malformed stream is `error:malformed`, a first token that did not come `error:first_token_timeout`, an
//!   error event with no `type` `error:unknown`. A turn whose tool call the engine could not read is
//!   `refused:<type>` (`refused:unknown` with no `type`): the run sends the request once more, so the next line is
//!   that retry's. A turn the model ended by itself (`stop`) with no text and no call is `empty:asked` (the run asks
//!   once more, so the next line is that re-ask's), `empty:twice` (the re-ask's answer was empty too: the run ends) or
//!   `empty:barred` (the run ends without asking: the turn's one extra request was spent, or none was left).

use tongs_core::entry::Ended;
use tongs_core::events::TurnEnd;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::units::Tokens;

/// What a count is when it is not reported.
const NONE: &str = "-";

/// A count, or `-`.
fn count(tokens: Option<Tokens>) -> String {
    tokens.map_or_else(|| NONE.to_owned(), |tokens| tokens.get().to_string())
}

/// The `end` field of a turn.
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
        TurnEnd::Empty { reask } => format!("empty:{}", reask.as_str()),
    }
}

/// The line of turn number `ordinal`, without its line end.
pub(crate) fn outcome(
    ordinal: u32,
    usage: &Usage,
    reread: Option<Tokens>,
    verdict: &Verdict,
    ended: &TurnEnd,
) -> String {
    let (prompt, cached) = match usage.reused {
        Reused::Reported { prompt, cached } => (Some(prompt), Some(cached)),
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
