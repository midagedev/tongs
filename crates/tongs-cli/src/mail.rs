//! The inbox and the outbox in the binary (design §7.8, §7.9): where the files of `--inbox` and `--outbox` are, the one
//! attachment every command and the chat make of them, `tongs send`, and the words of their refusals.
//!
//! A flag's file is placed once, before the runtime starts: an absolute path whose folder is resolved the way the system
//! resolves it (a symlinked folder, `/var` behind `/private/var`), so two spellings of one file are one name in the journal
//! and a later `tongs send --to ID` finds the file the session reads. The file itself need not be there yet.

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

/// The sender a message has when `tongs send` is given no `--from`.
pub(crate) const DEFAULT_SENDER: &str = "user";

/// The name of the tool the outbox adds to a session's tools.
pub(crate) const TELL: &str = "tell";

/// The flag a file was named by, for the words of a refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flag {
    /// `--inbox`.
    Inbox,
    /// `--outbox`.
    Outbox,
}

impl Flag {
    /// The flag as typed.
    const fn word(self) -> &'static str {
        match self {
            Self::Inbox => "--inbox",
            Self::Outbox => "--outbox",
        }
    }

    /// The name of the refusal of a file that cannot be used.
    const fn unusable(self) -> &'static str {
        match self {
            Self::Inbox => "inbox_path_unusable",
            Self::Outbox => "outbox_path_unusable",
        }
    }
}

/// Why a file of the mail commands cannot be used, or a message cannot be sent.
#[derive(Debug)]
pub(crate) enum Failed {
    /// A flag's file cannot be placed: it names no file, its folder is not there, or it is a folder.
    Place {
        flag: Flag,
        path: String,
        what: String,
    },
    /// `--inbox` and `--outbox` name one file, so a line the model tells would come back to it as a message.
    Same { path: String },
    /// `--outbox` for a session that was made without it: its header lists no `tell`, so its model has none.
    NoTell { session: SessionId },
    /// The message or the sender is refused by the inbox's own rule.
    Refused(Fault),
    /// The line could not be written.
    Send(SendError),
    /// `--to` names a session the state directory has no journal for.
    NoSuchSession { session: SessionId },
    /// `--to` names a session whose journal cannot be read.
    Unreadable { session: SessionId, detail: String },
    /// `--to` names a session that was never given an inbox.
    NoInbox { session: SessionId },
}

impl Failed {
    /// The exit code: a command line that does not fit what is there is a usage error, a file that cannot be written is the
    /// output's.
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
    /// `<name>: <what> — <next step>`.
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

/// The folder-resolved absolute form of a flag's file, and its text.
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

/// The inbox and the outbox of one command, placed and made, before anything is sent.
#[derive(Clone, Default)]
pub(crate) struct Mail {
    inbox: Option<Arc<FileInbox>>,
    outbox: Option<Arc<Outbox>>,
}

impl Mail {
    /// The mail `--inbox` and `--outbox` name; none for a flag not given.
    ///
    /// # Errors
    ///
    /// [`Failure::Mail`] for a file that cannot be placed, or when both flags name one file; [`Failure::CurrentDir`] when a
    /// relative path needs the current directory and it cannot be read.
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

    /// The outbox, when `--outbox` was given: what the `tell` tool appends to.
    pub(crate) fn outbox(&self) -> Option<Arc<Outbox>> {
        self.outbox.clone()
    }

    /// Attaches the inbox to `session`, as [`Session::attach_inbox`] does, when there is one: a session reopened with the
    /// inbox it had goes on where its journal left it, and any other starts at `start`.
    ///
    /// # Errors
    ///
    /// What [`Session::attach_inbox`] refuses.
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

    /// The first session of a command: refused when it was made without `tell` and the command has an outbox, else
    /// attached to the inbox from where its journal left off, or from the start of the file for a session that never read
    /// it (whoever started the command wrote the file for this session).
    ///
    /// # Errors
    ///
    /// What [`Mail::require_tell`] and [`Mail::attach`] refuse.
    pub(crate) async fn begin(&self, session: &Session) -> Result<(), Failure> {
        self.require_tell(session)?;
        self.attach(session, ReadFrom::Beginning)
            .await
            .map_err(Failure::Session)
    }

    /// Refuses a reopened `session` whose header lists no `tell` when the command has an outbox: the model of such a
    /// session has no way to use it, and a flag that does nothing is refused, not ignored.
    ///
    /// # Errors
    ///
    /// [`Failed::NoTell`], or the session's own refusal when its tool list cannot be read.
    pub(crate) fn require_tell(&self, session: &Session) -> Result<(), Failure> {
        match self.lacks_tell(session).map_err(Failure::Session)? {
            Some(refusal) => Err(Failure::Mail(refusal)),
            None => Ok(()),
        }
    }

    /// The refusal [`Mail::require_tell`] raises, as a row for a session the chat opens later: the chat goes on, and says
    /// it.
    pub(crate) fn tell_row(&self, session: &Session) -> Option<String> {
        self.lacks_tell(session)
            .ok()
            .flatten()
            .map(|refusal| refusal.to_string())
    }

    /// [`Failed::NoTell`] when the command has an outbox and the session's header lists no `tell`.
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

/// The inbox file the journal of `session` records, read without its lock and with no write.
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

/// `tongs send`: appends one message to an inbox, as one line written with one call, and says where.
///
/// # Errors
///
/// A [`Failure`] naming what was refused: the id, the state directory, the message, the file; nothing is written unless the
/// line is whole.
pub(crate) fn send(
    args: &SendArgs,
    env: Env<'_>,
    here: Here<'_>,
    process: Process,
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
                .block_on(recorded(&state, session, &process))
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

/// The widest the text of a row is drawn, in cells, before it is cut with an ellipsis.
// PIN(2026-12-12): design value [d], the width of a progress row (`headless::ROW_WIDTH`): one line in a log.
pub(crate) const ROW_WIDTH: usize = 100;

/// `lead` and `text` as one row: the text made one line and inert ([`inert`]), cut to [`ROW_WIDTH`] cells with an ellipsis
/// when longer.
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
