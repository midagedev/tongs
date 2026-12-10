//! The proof that a session may be opened in the folder the chat works in. Every opening path takes an [`Admitted`]
//! and no bare [`SessionId`]: the value has private fields, and only [`Admitted::of`] (a session's own card against
//! the work folder: the check `--session`, `--continue` and the in-chat list all make) and [`Admitted::anyway`] (`--here`,
//! the one explicit way round the check) build one. A path that opens a session without the check does not compile.

use tongs_core::entry::{FolderPath, Standing};
use tongs_core::ids::SessionId;
use tongs_core::tree::SessionCard;
use tongs_core::workfolder::WorkFolder;

use crate::args::Placing;

/// A session that may be opened: its folder was checked against the chat's ([`Placing::OnlyHere`]), or `--here` said to
/// open it anyway ([`Placing::HereAnyway`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Admitted {
    session: SessionId,
    how: Placing,
}

/// Why a session is not admitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused<'a> {
    /// It was started in another folder, recorded as given; that folder may no longer exist.
    Elsewhere(&'a FolderPath),
    /// Its journal records no folder.
    Unrecorded,
}

impl Admitted {
    /// The session of `card`, if it was started in `work`'s folder ([`tongs_core::entry::Folder::standing`]: the one
    /// rule that says whether two folders are the same).
    ///
    /// # Errors
    ///
    /// [`Refused::Elsewhere`] for a session started in another folder; [`Refused::Unrecorded`] for one whose journal
    /// records none.
    pub(crate) fn of<'a>(card: &'a SessionCard, work: &WorkFolder) -> Result<Self, Refused<'a>> {
        match card.folder.standing(work) {
            Standing::Here => Ok(Self {
                session: card.session,
                how: Placing::OnlyHere,
            }),
            Standing::Elsewhere(recorded) => Err(Refused::Elsewhere(recorded)),
            Standing::Unrecorded => Err(Refused::Unrecorded),
        }
    }

    /// `session`, opened in this folder whatever folder it was started in: `--here`, the one way round the check.
    pub(crate) const fn anyway(session: SessionId) -> Self {
        Self {
            session,
            how: Placing::HereAnyway,
        }
    }

    /// The session.
    pub(crate) const fn session(self) -> SessionId {
        self.session
    }

    /// How it was admitted.
    pub(crate) const fn how(self) -> Placing {
        self.how
    }
}
