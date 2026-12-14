use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tongs_core::entry::InboxPath;
use tongs_core::ids::SessionId;
use tongs_core::inbox::{Fault, FileInbox, Letter, SendError, Sender, Standing, standing};
use tongs_core::journal::{Journal, JournalError};
use tongs_core::outbox::{Outbox, OutboxError};
use tongs_core::run::{Session, SessionError};
use tongs_core::store::{DirStore, StoreError};

use crate::app::input::{Input, Prompt};
use crate::app::{Env, Here, Process, SESSIONS};
use crate::args::{Destination, Said, SendArgs};
use crate::civil;
use crate::exit::Exit;
use crate::failure::{Asker, Failure};
use crate::printed::inert;
use crate::state_dir;

pub(crate) use tongs_core::inbox::Start as ReadFrom;

pub(crate) const DEFAULT_SENDER: &str = "user";

pub(crate) const TELL: &str = "tell";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flag {
    Inbox,
    Outbox,
}

impl Flag {
    const fn word(self) -> &'static str {
        match self {
            Self::Inbox => "--inbox",
            Self::Outbox => "--outbox",
        }
    }

    const fn unusable(self) -> &'static str {
        match self {
            Self::Inbox => "inbox_path_unusable",
            Self::Outbox => "outbox_path_unusable",
        }
    }
}

#[derive(Debug)]
pub(crate) enum Failed {
    Place {
        flag: Flag,
        path: String,
        what: String,
    },
    Same {
        path: String,
    },
    NoTell {
        session: SessionId,
    },
    Refused(Fault),
    Send(SendError),
    NoSuchSession {
        session: SessionId,
    },
    Unreadable {
        session: SessionId,
        detail: String,
    },
    NoInbox {
        session: SessionId,
    },
}

impl Failed {
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Place { .. }
            | Self::Same { .. }
            | Self::NoTell { .. }
            | Self::Refused(_)
            | Self::NoSuchSession { .. }
            | Self::NoInbox { .. } => Exit::Usage,
            Self::Send(_) | Self::Unreadable { .. } => Exit::CantCreate,
        }
    }
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Place { flag, path, what } => write!(
                f,
                "{}: {} {} cannot be used: {what} — name a file in a folder that exists",
                flag.unusable(),
                flag.word(),
                inert(path)
            ),
            Self::Same { path } => write!(
                f,
                "inbox_is_outbox: --inbox and --outbox both name {} — a line the model tells would come back to it as a message; give each its own file",
                inert(path)
            ),
            Self::NoTell { session } => write!(
                f,
                "outbox_not_in_session: session {session} was made without --outbox, so its model has no `tell` tool and a session keeps the tools it was made with — start a new session with --outbox, or leave --outbox out"
            ),
            Self::Refused(fault) => fault.fmt(f),
            Self::Send(error) => error.fmt(f),
            Self::NoSuchSession { session } => write!(
                f,
                "session_not_found: the state directory holds no session {session} — check the id with `tongs sessions`, or name the file with --inbox FILE"
            ),
            Self::Unreadable { session, detail } => write!(
                f,
                "session_unreadable: the journal of session {session} cannot be read: {} — name the file with --inbox FILE instead",
                inert(detail)
            ),
            Self::NoInbox { session } => write!(
                f,
                "session_has_no_inbox: session {session} was never given an inbox — start it with `tongs run --inbox FILE` (or `tongs chat --inbox FILE`), or name the file with --inbox FILE"
            ),
        }
    }
}

fn place(
    path: &Path,
    flag: Flag,
    here: Here<'_>,
    asker: Asker,
) -> Result<(PathBuf, String), Failure> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        here()
            .map_err(|error| Failure::CurrentDir { error, asker })?
            .join(path)
    };
    let shown = absolute.display().to_string();
    let unusable = |what: String| {
        Failure::Mail(Failed::Place {
            flag,
            path: shown.clone(),
            what,
        })
    };
    let (Some(name), Some(folder)) = (absolute.file_name(), absolute.parent()) else {
        return Err(unusable("it names no file".to_owned()));
    };
    let folder = std::fs::canonicalize(folder)
        .map_err(|error| unusable(format!("its folder cannot be read: {error}")))?;
    let placed = folder.join(name);
    if placed.is_dir() {
        return Err(unusable("it is a folder".to_owned()));
    }
    let Some(text) = placed.to_str().map(str::to_owned) else {
        return Err(unusable("its name is not UTF-8 text".to_owned()));
    };
    Ok((placed, text))
}

#[derive(Clone, Default)]
pub(crate) struct Mail {
    inbox: Option<Arc<FileInbox>>,
    outbox: Option<Arc<Outbox>>,
}

impl Mail {
    pub(crate) fn of(
        inbox: Option<&Path>,
        outbox: Option<&Path>,
        here: Here<'_>,
        asker: Asker,
    ) -> Result<Self, Failure> {
        let inbox = inbox
            .map(|path| place(path, Flag::Inbox, here, asker))
            .transpose()?;
        let outbox = outbox
            .map(|path| place(path, Flag::Outbox, here, asker))
            .transpose()?;
        if let (Some((_, left)), Some((_, right))) = (&inbox, &outbox)
            && left == right
        {
            return Err(Failure::Mail(Failed::Same { path: left.clone() }));
        }
        let inbox = inbox
            .map(|(_, text)| {
                InboxPath::new(text.clone())
                    .map(|path| Arc::new(FileInbox::new(path)))
                    .map_err(|error| {
                        Failure::Mail(Failed::Place {
                            flag: Flag::Inbox,
                            path: text,
                            what: error.to_string(),
                        })
                    })
            })
            .transpose()?;
        let outbox = outbox
            .map(|(path, text)| {
                Outbox::new(&path, civil::utc_stamp)
                    .map(Arc::new)
                    .map_err(|error: OutboxError| {
                        Failure::Mail(Failed::Place {
                            flag: Flag::Outbox,
                            path: text,
                            what: error.to_string(),
                        })
                    })
            })
            .transpose()?;
        Ok(Self { inbox, outbox })
    }

    pub(crate) fn outbox(&self) -> Option<Arc<Outbox>> {
        self.outbox.clone()
    }

    pub(crate) async fn attach(
        &self,
        session: &Session,
        start: ReadFrom,
    ) -> Result<(), SessionError> {
        match &self.inbox {
            Some(inbox) => session.attach_inbox(inbox.clone(), start).await,
            None => Ok(()),
        }
    }

    pub(crate) async fn begin(&self, session: &Session) -> Result<(), Failure> {
        self.require_tell(session)?;
        self.attach(session, ReadFrom::Beginning)
            .await
            .map_err(Failure::Session)
    }

    pub(crate) fn require_tell(&self, session: &Session) -> Result<(), Failure> {
        match self.lacks_tell(session).map_err(Failure::Session)? {
            Some(refusal) => Err(Failure::Mail(refusal)),
            None => Ok(()),
        }
    }

    pub(crate) fn tell_row(&self, session: &Session) -> Option<String> {
        self.lacks_tell(session)
            .ok()
            .flatten()
            .map(|refusal| refusal.to_string())
    }

    fn lacks_tell(&self, session: &Session) -> Result<Option<Failed>, SessionError> {
        if self.outbox.is_none() {
            return Ok(None);
        }
        let names = session.tool_names()?;
        Ok(
            (!names.iter().any(|name| name == TELL)).then(|| Failed::NoTell {
                session: session.id(),
            }),
        )
    }
}

async fn recorded(
    state: &Path,
    session: SessionId,
    process: &Process,
) -> Result<InboxPath, Failed> {
    let store = DirStore::new(state.join(SESSIONS), process.holder);
    let (tree, _) = Journal::peek(&store, session).await.map_err(|error| {
        if let JournalError::Store(StoreError::NotFound { .. }) = error {
            Failed::NoSuchSession { session }
        } else {
            Failed::Unreadable {
                session,
                detail: error.to_string(),
            }
        }
    })?;
    match standing(&tree) {
        Standing::Attached { path, .. } => Ok(path),
        Standing::Unattached => Err(Failed::NoInbox { session }),
    }
}

pub(crate) fn send(
    args: &SendArgs,
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    input: Input<'_>,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let text = match &args.said {
        Said::Text(text) => text.clone(),
        Said::Stdin => Prompt::compose("", input)
            .map_err(Failure::Prompt)?
            .into_text()
            .trim_end_matches(['\n', '\r'])
            .to_owned(),
    };
    let from = Sender::new(args.from.as_deref().unwrap_or(DEFAULT_SENDER))
        .map_err(|fault| Failure::Mail(Failed::Refused(fault)))?;
    let letter = Letter::new(from, text).map_err(|fault| Failure::Mail(Failed::Refused(fault)))?;
    let path = match &args.to {
        Destination::File(file) => {
            let (_, text) = place(file, Flag::Inbox, here, Asker::Chat)?;
            InboxPath::new(text.clone()).map_err(|error| {
                Failure::Mail(Failed::Place {
                    flag: Flag::Inbox,
                    path: text,
                    what: error.to_string(),
                })
            })?
        }
        Destination::Session(id) => {
            let session = id.parse::<SessionId>().map_err(Failure::SessionId)?;
            let state = state_dir::resolve(process.os, args.state_dir.as_deref(), env)
                .map_err(Failure::StateDir)?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(Failure::Runtime)?;
            runtime
                .block_on(recorded(&state, session, process))
                .map_err(Failure::Mail)?
        }
    };
    tongs_core::inbox::send(&path, &letter).map_err(|error| Failure::Mail(Failed::Send(error)))?;
    writeln!(
        out,
        "sent: {} bytes to {}",
        letter.line().len(),
        inert(path.as_str())
    )
    .map_err(Failure::Output)?;
    Ok(Exit::Ok)
}

// PIN(2026-12-12): design value [d], the width of a progress row (`headless::ROW_WIDTH`): one line in a log.
pub(crate) const ROW_WIDTH: usize = 100;

pub(crate) fn row(lead: &str, text: &str) -> String {
    let said = inert(text);
    let room = ROW_WIDTH.saturating_sub(lead.chars().count());
    if said.chars().count() <= room {
        format!("{lead}{said}")
    } else {
        let kept: String = said.chars().take(room.saturating_sub(1)).collect();
        format!("{lead}{kept}…")
    }
}

#[cfg(test)]
mod tests;
