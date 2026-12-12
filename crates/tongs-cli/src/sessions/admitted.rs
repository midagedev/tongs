//! The proof that a session may be opened in the folder the chat works in. Every opening path takes an [`Admitted`]
//! and no bare [`SessionId`]: the value has private fields, and only [`Admitted::of`] (a session's own card against
//! the work folder: the check `--session`, `--continue` and the in-chat list all make), [`Admitted::of_folder`] (the
//! same check on a folder read alone) and [`Admitted::anyway`] (`--here`, the one explicit way round the check) build
//! one. A path that opens a session without the check does not compile. The admission also holds the work folder it
//! was made against, and an opening grants that folder and no other: the folder that was checked and the folder that
//! is granted cannot differ, because there is only one and an opening is given nothing but the admission.

use tongs_core::entry::{Added, Folder, FolderPath, Standing};
use tongs_core::ids::SessionId;
use tongs_core::tree::SessionCard;
use tongs_core::workfolder::{Access, WorkFolder};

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
    /// It was started in this folder with the folders it records beside it, and this start grants others, or those
    /// cannot be granted now.
    Roots(&'a [Added]),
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
                work: same_roots(folder.added(), work)?,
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

/// The folders a session opened in `work`'s folder is granted: the ones its journal records beside the start, granted
/// again when this start gives none, `work` as it is when it gives the same, and a refusal when it gives others. A
/// session keeps the folders it was started with: the header is written once, so what a saved session is granted is
/// never a matter of which flags a later start happened to carry.
fn same_roots<'a>(recorded: &'a [Added], work: &WorkFolder) -> Result<WorkFolder, Refused<'a>> {
    let given = work.added();
    if given == recorded {
        return Ok(work.clone());
    }
    if !given.is_empty() {
        return Err(Refused::Roots(recorded));
    }
    let Some(start) = work.start() else {
        return Ok(work.clone());
    };
    let granted = std::iter::once((start.as_str(), Access::ReadWrite)).chain(
        recorded
            .iter()
            .map(|added| (added.path.as_str(), added.access)),
    );
    WorkFolder::granting(granted).map_err(|_| Refused::Roots(recorded))
}
