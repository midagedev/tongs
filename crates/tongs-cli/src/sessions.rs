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

pub(crate) const NOTHING_ASKED: &str = "(nothing asked yet)";

pub(crate) struct Viewpoint<'a> {
    pub(crate) work: Option<&'a WorkFolder>,
    pub(crate) home: Option<&'a str>,
}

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

async fn document_of(store: &DirStore, args: &SessionsExportArgs) -> Result<String, Failure> {
    let (tree, _pending) = Journal::peek(store, args.id)
        .await
        .map_err(|error| Failure::Open(SessionError::from(error)))?;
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

const fn has_turns(card: &SessionCard) -> bool {
    card.turns > 0
}

fn is_listed(session: &Listed) -> bool {
    match &session.card {
        Ok(card) => has_turns(card),
        Err(_) => true,
    }
}

pub(crate) fn latest(listed: &[Listed], work: &WorkFolder) -> Result<Admitted, Failure> {
    let (mut elsewhere, mut unrecorded) = (0, 0);
    let mut here = Vec::new();
    for card in listed.iter().filter_map(|session| match &session.card {
        Ok(card) if has_turns(card) => Some(card),
        Ok(_) | Err(_) => None,
    }) {
        match Admitted::of(card, work) {
            Ok(admitted) => here.push((card, admitted)),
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

pub(crate) async fn read(root: &Path, holder: Holder) -> Result<Vec<Listed>, Failure> {
    let store = DirStore::new(root, holder);
    let ids = store.list().await.map_err(Failure::List)?;
    let mut listed = Vec::with_capacity(ids.len());
    for session in ids {
        listed.push(card_of(&store, session).await);
    }
    Ok(listed)
}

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

async fn card_of(store: &DirStore, session: SessionId) -> Listed {
    let card = Journal::peek(store, session)
        .await
        .map(|(tree, pending)| SessionCard::read(session, &tree, pending));
    Listed { session, card }
}

pub(crate) fn line(listed: &Listed, lock: Holding, viewpoint: &Viewpoint<'_>) -> String {
    match &listed.card {
        Ok(card) => {
            let verdict = card
                .last_verdict
                .as_ref()
                .map_or("-", |verdict| verdict.name());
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
