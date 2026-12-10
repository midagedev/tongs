//! `tongs sessions list`: one line a session of the state directory, read without its lock (design §11.2), as
//! `Harness::sessions` reads them but with no engine to connect to; the one rule that says which session
//! `tongs chat --continue` goes on from, made from the same reading; and the check that a session `--session` names
//! belongs to the folder the chat works in. A session belongs to the folder its journal records
//! ([`Folder::standing`]); one of another folder, or one whose journal records none, is never taken for this one's.

use std::cmp::Reverse;
use std::io::Write;
use std::path::Path;

use tongs_core::entry::{Folder, Standing};
use tongs_core::ids::SessionId;
use tongs_core::journal::Journal;
use tongs_core::store::{DirStore, Store};
use tongs_core::tree::{Listed, SessionCard};
use tongs_core::workfolder::WorkFolder;

use crate::app::{self, Env, Here, SESSIONS};
use crate::args::SessionsArgs;
use crate::chat;
use crate::exit::Exit;
use crate::failure::Failure;
use crate::state_dir::{self, Os};

/// The title of a session nothing was asked in yet.
pub(crate) const NOTHING_ASKED: &str = "(nothing asked yet)";

/// Where `tongs sessions` is run from: the folder each line compares its session's with, and the home folder the
/// lines write folders under.
pub(crate) struct Viewpoint<'a> {
    /// The folder the command is run in; none when it cannot be read, and then no line is marked as this folder's.
    pub(crate) work: Option<&'a WorkFolder>,
    /// The person's home folder, as the chat's header writes folders under `~`.
    pub(crate) home: Option<&'a str>,
}

/// Lists the sessions under the state directory.
///
/// # Errors
///
/// [`Failure::StateDir`] when no state directory resolves; [`Failure::Work`] when the folder it is run in is there and
/// cannot be granted (a folder that cannot be read is no failure: the list goes without its marks);
/// [`Failure::List`] when the state directory cannot be read; [`Failure::Output`] when a line cannot be written.
pub(crate) fn list(
    args: &SessionsArgs,
    env: Env<'_>,
    here: Here<'_>,
    os: Os,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let work = here().ok().map(|cwd| app::grant_here(&cwd)).transpose()?;
    let home = chat::home(env);
    let viewpoint = Viewpoint {
        work: work.as_ref(),
        home: home.as_deref(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let listed = runtime.block_on(read(&state.join(SESSIONS)))?;
    for session in listed.iter().filter(|listed| is_listed(listed)) {
        writeln!(out, "{}", line(session, &viewpoint)).map_err(Failure::Output)?;
    }
    Ok(Exit::Ok)
}

/// Whether a session has anything to go back to: it was asked something.
const fn has_turns(card: &SessionCard) -> bool {
    card.turns > 0
}

/// Whether `tongs sessions` lists `session`. One that never asked anything has nothing to go back to and is not listed;
/// one whose journal cannot be read is, by name.
fn is_listed(session: &Listed) -> bool {
    match &session.card {
        Ok(card) => has_turns(card),
        Err(_) => true,
    }
}

/// The session `tongs chat --continue` goes on from: of the sessions started in `work`'s folder, the one whose journal's
/// last whole entry is the newest, as the `LAST-ACTIVITY` column of `tongs sessions` and the chat's session list say. The
/// journal's own time, not the file's modification time: a copy, a restore or a sync moves a file's time without anyone
/// having used the session, and the time a journal records is what the list shows, so the flag and the list name the
/// same session. The choice is made on the sessions' own data and never on the order they are given in or on any clock:
/// the newest time wins, and of two sessions with the same time (a millisecond is the journal's resolution) the one with
/// the smaller session id. Ids are unique, so the rule never ties. `tongs sessions` lists in id order, which is the
/// order the sessions were made, not this one. Only a session with turns can be it: one that asked nothing has nothing
/// to go back to, and one whose journal cannot be read has no time. A session of another folder, and one whose journal
/// records no folder, are not candidates: the folder its tools are granted is the folder it was made for.
///
/// # Errors
///
/// [`Failure::NoSessionToContinue`] when none is left, with how many sessions with turns belong to other folders, how
/// many record no folder, and how many journals could not be read.
pub(crate) fn latest(listed: &[Listed], work: &WorkFolder) -> Result<SessionId, Failure> {
    let asked: Vec<(&SessionCard, Standing<'_>)> = listed
        .iter()
        .filter_map(|session| match &session.card {
            Ok(card) if has_turns(card) => Some((card, card.folder.standing(work))),
            Ok(_) | Err(_) => None,
        })
        .collect();
    let counted =
        |is: fn(&Standing<'_>) -> bool| asked.iter().filter(|(_, standing)| is(standing)).count();
    asked
        .iter()
        .filter(|(_, standing)| *standing == Standing::Here)
        .map(|(card, _)| card)
        .min_by_key(|card| (Reverse(card.last_activity), card.session))
        .map(|card| card.session)
        .ok_or_else(|| Failure::NoSessionToContinue {
            elsewhere: counted(|standing| matches!(standing, Standing::Elsewhere(_))),
            unrecorded: counted(|standing| matches!(standing, Standing::Unrecorded)),
            unreadable: listed
                .iter()
                .filter(|session| session.card.is_err())
                .count(),
        })
}

/// Whether session `id`, which `--session` names, may be opened in `work`'s folder without being asked for: its journal
/// records that folder.
///
/// # Errors
///
/// [`Failure::OtherFolder`] for a session started in another folder; [`Failure::FolderNotRecorded`] for one whose
/// journal records none. A journal that cannot be read is not refused here: it is not known to belong anywhere, and
/// the open that follows says why it cannot be read.
pub(crate) async fn belongs_here(
    journal: &Path,
    id: SessionId,
    work: &WorkFolder,
) -> Result<(), Failure> {
    let store = DirStore::new(journal);
    let Ok((tree, pending)) = Journal::peek(&store, id).await else {
        return Ok(());
    };
    let card = SessionCard::read(id, &tree, pending);
    // Every folder the chat is handed was granted a root; the words stay true for a work folder with none.
    let here = work
        .start()
        .map_or_else(|| "this folder".to_owned(), |root| root.to_string());
    match card.folder.standing(work) {
        Standing::Here => Ok(()),
        Standing::Elsewhere(recorded) => Err(Failure::OtherFolder {
            session: id,
            recorded: recorded.to_string(),
            here,
        }),
        Standing::Unrecorded => Err(Failure::FolderNotRecorded { session: id, here }),
    }
}

/// Every session of the journals under `root`, with its card or why it could not be read.
pub(crate) async fn read(root: &Path) -> Result<Vec<Listed>, Failure> {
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

/// One session's line: `ID  LAST-ACTIVITY  TURNS  HEADS (ACTIVE)  LAST-VERDICT  FOLDER  TITLE`, or its id and why its
/// journal could not be read. FOLDER is the folder the session was started in, as the chat's header writes a folder
/// (`~` for the home folder), and `(here)` after it when that is the folder `viewpoint` is; `-` when the journal records
/// none.
pub(crate) fn line(listed: &Listed, viewpoint: &Viewpoint<'_>) -> String {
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
                "{}  {}  {} {}  {} {} ({})  {verdict}  {}  {title}{left}",
                card.session,
                utc(card.last_activity.get()),
                card.turns,
                if card.turns == 1 { "turn" } else { "turns" },
                card.heads,
                if card.heads == 1 { "head" } else { "heads" },
                card.active,
                folder_cell(&card.folder, viewpoint),
            )
        }
        Err(error) => format!("{}  unreadable: {error}", listed.session),
    }
}

/// The FOLDER column of one session.
fn folder_cell(folder: &Folder, viewpoint: &Viewpoint<'_>) -> String {
    match folder {
        Folder::Unrecorded => "-".to_owned(),
        Folder::At(path) => {
            let shown = chat::under_home(path.as_str(), viewpoint.home);
            match viewpoint.work.map(|work| folder.standing(work)) {
                Some(Standing::Here) => format!("{shown} (here)"),
                Some(Standing::Elsewhere(_) | Standing::Unrecorded) | None => shown,
            }
        }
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
