//! `tongs sessions list`: one line a session of the state directory, read without its lock (design §11.2), as
//! `Harness::sessions` reads them but with no engine to connect to; `tongs sessions export ID`: one session's path
//! written out as a document ([`fn@export`]), read the same way, so it works beside an open chat; the one rule that says
//! which session `tongs chat --continue` goes on from, made from the same reading; and the check that a session
//! `--session` names belongs to the folder the chat works in. A session belongs to the folder its journal records
//! ([`Folder::standing`]); one of another folder, or one whose journal records none, is never taken for this one's,
//! and the check's result is an [`Admitted`], the one value an opening path takes.

mod admitted;
mod export;

use std::borrow::Cow;
use std::cmp::Reverse;
use std::io::Write;
use std::path::Path;

use tongs_core::entry::{Added, EntryBody, Folder, FolderPath, HeadName, Standing};
use tongs_core::ids::SessionId;
use tongs_core::journal::{Journal, JournalError};
use tongs_core::run::SessionError;
use tongs_core::store::{DirStore, Holder, Holding, Store, StoreError};
use tongs_core::tree::{Calls, Listed, SessionCard};
use tongs_core::workfolder::{Access, WorkFolder};

pub(crate) use self::admitted::{Admitted, Refused};
use crate::app::current::Current;
use crate::app::{Env, Here, Process, SESSIONS};
use crate::args::{ArgError, ExportWords, SessionsExportArgs, SessionsListArgs};
use crate::chat;
use crate::civil::Date;
use crate::exit::Exit;
use crate::failure::Failure;
use crate::printed::inert;
use crate::state_dir;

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
/// [`Failure::StateDir`] when no state directory resolves; [`Failure::List`] when the state directory cannot be read;
/// [`Failure::Output`] when a line cannot be written. A folder it is run in that cannot be read or granted is no
/// failure: the list goes without its `(here)` marks ([`Current::work`]).
pub(crate) fn list(
    args: &SessionsListArgs,
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let Process { os, holder, .. } = *process;
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let current = Current::read(here);
    let home = chat::home_for(os, env);
    let viewpoint = Viewpoint {
        work: current.work(),
        home: home.as_deref(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let listed = runtime.block_on(read_held(&state.join(SESSIONS), holder))?;
    for (session, lock) in listed.iter().filter(|(listed, _)| is_listed(listed)) {
        writeln!(out, "{}", line(session, *lock, &viewpoint)).map_err(Failure::Output)?;
    }
    Ok(Exit::Ok)
}

/// Writes session `ID`'s path out as a document: the head `--head` names, else the session's active head. The journal
/// is read without its lock ([`Journal::peek`]), as the list reads it, so a session a chat has open is written as it
/// stands, a write in flight left out.
///
/// # Errors
///
/// [`Failure::StateDir`] when no state directory resolves; [`Failure::Runtime`] when the async runtime cannot start;
/// [`Failure::Open`] when the session's journal is not there or cannot be read; [`Failure::Args`] when `--head` names a
/// head the session does not have, which names the ones it has; [`Failure::Output`] when the document cannot be written.
pub(crate) fn export(
    args: &SessionsExportArgs,
    env: Env<'_>,
    process: &Process,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let Process { os, holder, .. } = *process;
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let store = DirStore::new(state.join(SESSIONS), holder);
    let document = runtime.block_on(document_of(&store, args))?;
    out.write_all(document.as_bytes())
        .map_err(Failure::Output)?;
    Ok(Exit::Ok)
}

/// The document of session `args.id`'s path under the head `args.head` names (its active head when none is named), in
/// the form `args.format` says.
///
/// # Errors
///
/// [`Failure::Open`] when the journal cannot be read; [`Failure::Args`] for a head the session does not have.
async fn document_of(store: &DirStore, args: &SessionsExportArgs) -> Result<String, Failure> {
    let (tree, _pending) = Journal::peek(store, args.id)
        .await
        .map_err(|error| Failure::Open(SessionError::from(error)))?;
    // A name that breaks the rule of head names names no head, and is refused as one the session does not have.
    // Pair the resolved head with its path so the two cannot drift into separate `Option`s (R40).
    let resolved = match &args.head {
        Some(name) => HeadName::new(name.clone()).ok(),
        None => Some(tree.active().clone()),
    }
    .and_then(|head| tree.head_path(&head).map(|path| (head, path)));
    let Some((head, path)) = resolved else {
        let active = tree.active();
        let heads = tree
            .heads()
            .map(|(name, _)| {
                let active = if name == active { " (active)" } else { "" };
                format!("{name}{active}")
            })
            .collect();
        return Err(Failure::Args(ArgError::Export(Box::new(
            ExportWords::UnknownHead {
                session: args.id,
                head: args.head.clone().unwrap_or_else(|| active.to_string()),
                heads,
            },
        ))));
    };
    let turns = path
        .last()
        .and_then(|last| tree.turn_of(last.id))
        .unwrap_or(0);
    let folder = path.first().and_then(|root| match &root.body {
        EntryBody::Header(header) => header.folder.recorded().map(FolderPath::as_str),
        EntryBody::User(_)
        | EntryBody::Assistant(_)
        | EntryBody::Tool(_)
        | EntryBody::Command(_)
        | EntryBody::Cut(_)
        | EntryBody::Note(_)
        | EntryBody::Hook(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Policy(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_) => None,
    });
    Ok(export::document(
        args.id,
        &head,
        folder,
        turns,
        &path,
        args.format,
    ))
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
pub(crate) fn latest(listed: &[Listed], work: &WorkFolder) -> Result<Admitted, Failure> {
    let (mut elsewhere, mut unrecorded) = (0, 0);
    let mut here = Vec::new();
    for card in listed.iter().filter_map(|session| match &session.card {
        Ok(card) if has_turns(card) => Some(card),
        Ok(_) | Err(_) => None,
    }) {
        match Admitted::of(card, work) {
            Ok(admitted) => here.push((card, admitted)),
            // A session started with folders this start does not grant is no candidate either: it is counted with the
            // sessions of other folders, and `--session` names it by its own refusal.
            Err(Refused::Elsewhere(_) | Refused::Roots(_)) => elsewhere += 1,
            Err(Refused::Unrecorded) => unrecorded += 1,
        }
    }
    here.into_iter()
        .min_by_key(|(card, _)| (Reverse(card.last_activity), card.session))
        .map(|(_, admitted)| admitted)
        .ok_or_else(|| Failure::NoSessionToContinue {
            elsewhere,
            unrecorded,
            unreadable: listed
                .iter()
                .filter(|session| session.card.is_err())
                .count(),
        })
}

/// Session `id`, which `--session` names, admitted to `work`'s folder: its journal records that folder. The folder is
/// read from the journal's first line alone ([`Journal::folder`]): the store is asked for one line, not the journal, so
/// the check costs the same for a journal of ten entries and of ten thousand, and the open that follows reads the
/// whole once. A journal whose later lines are damaged is admitted here and refused by that open with the open's words.
///
/// # Errors
///
/// [`Failure::OtherFolder`] for a session started in another folder; [`Failure::FolderNotRecorded`] for one whose
/// journal records none; [`Failure::FirstLineTooLong`] for one whose first line is over what a store reads, which
/// `--here` opens anyway (the open reads the whole journal); [`Failure::Open`] for one whose first line cannot be read
/// otherwise, which is not known to belong anywhere and so is refused with the reason the open would give.
pub(crate) async fn belongs_here(
    store: &dyn Store,
    id: SessionId,
    work: &WorkFolder,
) -> Result<Admitted, Failure> {
    let folder = match Journal::folder(store, id).await {
        Ok(folder) => folder,
        Err(JournalError::Store(StoreError::FirstLineTooLong { bound, .. })) => {
            return Err(Failure::FirstLineTooLong { session: id, bound });
        }
        Err(error) => return Err(Failure::Open(SessionError::from(error))),
    };
    Admitted::of_folder(id, &folder, work).map_err(|refused| {
        // Every folder the chat is handed was granted a root; the words stay true for a work folder with none.
        let here = work
            .start()
            .map_or_else(|| "this folder".to_owned(), ToString::to_string);
        match refused {
            Refused::Elsewhere(recorded) => Failure::OtherFolder {
                session: id,
                recorded: recorded.to_string(),
                here,
            },
            Refused::Unrecorded => Failure::FolderNotRecorded { session: id, here },
            Refused::Roots(recorded) => Failure::OtherRoots {
                session: id,
                recorded: roots_text(recorded),
                given: roots_text(&work.added()),
            },
        }
    })
}

/// The folders as the person wrote them, `PATH` or `PATH:ro`, comma-separated; `none` for no folder.
fn roots_text(added: &[Added]) -> String {
    if added.is_empty() {
        return "none".to_owned();
    }
    added
        .iter()
        .map(|each| match each.access {
            Access::ReadWrite => each.path.to_string(),
            Access::ReadOnly => format!("{}:ro", each.path),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every session of the journals under `root`, with its card or why it could not be read.
pub(crate) async fn read(root: &Path, holder: Holder) -> Result<Vec<Listed>, Failure> {
    let store = DirStore::new(root, holder);
    let ids = store.list().await.map_err(Failure::List)?;
    let mut listed = Vec::with_capacity(ids.len());
    for session in ids {
        listed.push(card_of(&store, session).await);
    }
    Ok(listed)
}

/// [`read`], each session with whether a client held its lock when asked: the one fact the list's words for a call with
/// no result need ([`Calls::of`]). The lock is asked before the journal is read, so a run that ends in between is read as
/// running, never as over before it was.
pub(crate) async fn read_held(
    root: &Path,
    holder: Holder,
) -> Result<Vec<(Listed, Holding)>, Failure> {
    let store = DirStore::new(root, holder);
    let ids = store.list().await.map_err(Failure::List)?;
    let mut listed = Vec::with_capacity(ids.len());
    for session in ids {
        let lock = store.holding(&session).await.map_err(Failure::List)?;
        listed.push((card_of(&store, session).await, lock));
    }
    Ok(listed)
}

/// Session `session`'s card, read without its lock, or why its journal could not be.
async fn card_of(store: &DirStore, session: SessionId) -> Listed {
    let card = Journal::peek(store, session)
        .await
        .map(|(tree, pending)| SessionCard::read(session, &tree, pending));
    Listed { session, card }
}

/// One session's line: `ID  LAST-ACTIVITY  TURNS  HEADS (ACTIVE)  LAST-VERDICT  FOLDER  TITLE`, or its id and why its
/// journal could not be read. A call with no result yet is worded by `lock`, whether a client held the session's lock
/// when it was asked ([`Calls::of`]): left by a run that is over, or running now. FOLDER is the folder the session was started in, as the chat's header writes a folder
/// (`~` for the home folder), and `(here)` after it when that is the folder `viewpoint` is; `-` when the journal records
/// none.
pub(crate) fn line(listed: &Listed, lock: Holding, viewpoint: &Viewpoint<'_>) -> String {
    match &listed.card {
        Ok(card) => {
            let verdict = card
                .last_verdict
                .as_ref()
                .map_or("-", |verdict| verdict.name());
            // A title is the first line of what was typed: one line, but any text, so it is written inert.
            let title = if card.title.is_empty() {
                Cow::Borrowed(NOTHING_ASKED)
            } else {
                inert(&card.title)
            };
            let left = match Calls::of(card, lock) {
                Calls::Settled => "",
                Calls::Left => "  (a call was running when its run ended)",
                Calls::InFlight => "  (a call is running)",
                Calls::Unknown => "  (a call has no result yet)",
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
    match folder.recorded() {
        None => "-".to_owned(),
        Some(path) => {
            let shown = inert(&chat::under_home(path.as_str(), viewpoint.home)).into_owned();
            match viewpoint.work.map(|work| folder.standing(work)) {
                Some(Standing::Here) => format!("{shown} (here)"),
                Some(Standing::Elsewhere(_) | Standing::Unrecorded) | None => shown,
            }
        }
    }
}

/// `YYYY-MM-DD HH:MMZ` of milliseconds since the epoch ([`Date`]: the civil date in UTC).
fn utc(millis: u64) -> String {
    let minute = millis / 1000 % 86_400 / 60;
    format!(
        "{} {:02}:{:02}Z",
        Date::of_unix_millis(millis),
        minute / 60,
        minute % 60
    )
}

#[cfg(test)]
mod tests;
