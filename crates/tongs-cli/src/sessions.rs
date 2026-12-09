//! `tongs sessions list`: one line a session of the state directory, read without its lock (design §11.2), as
//! `Harness::sessions` reads them but with no engine to connect to.

use std::io::Write;
use std::path::Path;

use tongs_core::journal::Journal;
use tongs_core::store::{DirStore, Store};
use tongs_core::tree::{Listed, SessionCard};

use crate::app::{Env, SESSIONS};
use crate::args::SessionsArgs;
use crate::exit::Exit;
use crate::failure::Failure;
use crate::state_dir::{self, Os};

/// The title of a session nothing was asked in yet.
pub(crate) const NOTHING_ASKED: &str = "(nothing asked yet)";

/// Lists the sessions under the state directory.
///
/// # Errors
///
/// [`Failure::StateDir`] when no state directory resolves; [`Failure::List`] when it cannot be read;
/// [`Failure::Output`] when a line cannot be written.
pub(crate) fn list(
    args: &SessionsArgs,
    env: Env<'_>,
    os: Os,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let listed = runtime.block_on(read(&state.join(SESSIONS)))?;
    // A session that never asked anything has nothing to go back to: it is not listed (an unreadable one is, by name).
    for session in listed
        .iter()
        .filter(|listed| !matches!(&listed.card, Ok(card) if card.turns == 0))
    {
        writeln!(out, "{}", line(session)).map_err(Failure::Output)?;
    }
    Ok(Exit::Ok)
}

/// Every session of the journals under `root`, with its card or why it could not be read.
async fn read(root: &Path) -> Result<Vec<Listed>, Failure> {
    let store = DirStore::new(root);
    let ids = store.list().await.map_err(Failure::List)?;
    let mut listed = Vec::with_capacity(ids.len());
    for session in ids {
        let card = Journal::peek(&store, session)
            .await
            .map(|(tree, pending)| SessionCard::read(session, &tree, pending));
        listed.push(Listed { session, card });
    }
    Ok(listed)
}

/// One session's line: `ID  LAST-ACTIVITY  TURNS  HEADS (ACTIVE)  LAST-VERDICT  TITLE`, or its id and why its
/// journal could not be read.
pub(crate) fn line(listed: &Listed) -> String {
    match &listed.card {
        Ok(card) => {
            let verdict = card
                .last_verdict
                .as_ref()
                .map_or("-", |verdict| verdict.name());
            let title = if card.title.is_empty() {
                NOTHING_ASKED
            } else {
                &card.title
            };
            let left = if card.left_started {
                "  (a call was running when its run ended)"
            } else {
                ""
            };
            format!(
                "{}  {}  {} {}  {} {} ({})  {verdict}  {title}{left}",
                card.session,
                utc(card.last_activity.get()),
                card.turns,
                if card.turns == 1 { "turn" } else { "turns" },
                card.heads,
                if card.heads == 1 { "head" } else { "heads" },
                card.active,
            )
        }
        Err(error) => format!("{}  unreadable: {error}", listed.session),
    }
}

/// `YYYY-MM-DD HH:MMZ` of milliseconds since the epoch (the civil date of a day count, proleptic Gregorian).
fn utc(millis: u64) -> String {
    let seconds = millis / 1000;
    let days = seconds / 86_400;
    let minute = seconds % 86_400 / 60;
    // Days since 0000-03-01, in eras of 400 years (146 097 days).
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}Z",
        minute / 60,
        minute % 60
    )
}

#[cfg(test)]
mod tests;
