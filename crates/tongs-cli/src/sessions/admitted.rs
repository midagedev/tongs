//! The proof that a session may be opened in the folder the chat works in. Every opening path takes an [`Admitted`]
//! and no bare [`SessionId`]: the value has private fields, and only [`Admitted::of`] (a session's own card against
//! the work folder: the check `--session`, `--continue` and the in-chat list all make), [`Admitted::of_folder`] (the
//! same check on a folder read alone) and [`Admitted::anyway`] (`--here`, the one explicit way round the check) build
//! one. A path that opens a session without the check does not compile. The admission also holds the work folder it
//! was made against, and an opening grants that folder and no other: the folder that was checked and the folder that
//! is granted cannot differ, because there is only one and an opening is given nothing but the admission.

use tongs_core::entry::{Folder, FolderPath, Standing};
use tongs_core::ids::SessionId;
use tongs_core::tree::SessionCard;
use tongs_core::workfolder::WorkFolder;

use crate::args::Placing;

/// A session that may be opened, in the work folder it was admitted to: its folder was checked against that one
/// ([`Placing::OnlyHere`]), or `--here` said to open it there anyway ([`Placing::HereAnyway`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Admitted {
    session: SessionId,
    how: Placing,
    work: WorkFolder,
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
    /// The session of `card`, if it was started in `work`'s folder ([`Folder::standing`]: the one rule that says
    /// whether two folders are the same).
    ///
    /// # Errors
    ///
    /// [`Refused::Elsewhere`] for a session started in another folder; [`Refused::Unrecorded`] for one whose journal
    /// records none.
    pub(crate) fn of<'a>(card: &'a SessionCard, work: &WorkFolder) -> Result<Self, Refused<'a>> {
        Self::of_folder(card.session, &card.folder, work)
    }

    /// `session`, whose journal records `folder`, if that is `work`'s folder: the check of [`Admitted::of`] for a caller
    /// that read the folder alone (the first line of the journal), not the whole card.
    ///
    /// # Errors
    ///
    /// As [`Admitted::of`].
    pub(crate) fn of_folder<'a>(
        session: SessionId,
        folder: &'a Folder,
        work: &WorkFolder,
    ) -> Result<Self, Refused<'a>> {
        match folder.standing(work) {
            Standing::Here => Ok(Self {
                session,
                how: Placing::OnlyHere,
                work: work.clone(),
            }),
            Standing::Elsewhere(recorded) => Err(Refused::Elsewhere(recorded)),
            Standing::Unrecorded => Err(Refused::Unrecorded),
        }
    }

    /// `session`, opened in `work`'s folder whatever folder it was started in: `--here`, the one way round the check.
    pub(crate) fn anyway(session: SessionId, work: &WorkFolder) -> Self {
        Self {
            session,
            how: Placing::HereAnyway,
            work: work.clone(),
        }
    }

    /// The session.
    pub(crate) const fn session(&self) -> SessionId {
        self.session
    }

    /// How it was admitted.
    pub(crate) const fn how(&self) -> Placing {
        self.how
    }

    /// The work folder it was admitted to, which its opening grants.
    pub(crate) const fn work(&self) -> &WorkFolder {
        &self.work
    }
}
