use tongs_core::entry::{Added, Folder, FolderPath, Standing};
use tongs_core::ids::SessionId;
use tongs_core::tree::SessionCard;
use tongs_core::workfolder::{Access, WorkFolder};

use crate::args::Placing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Admitted {
    session: SessionId,
    how: Placing,
    work: WorkFolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused<'a> {
    Elsewhere(&'a FolderPath),
    Unrecorded,
    Roots(&'a [Added]),
}

impl Admitted {
    pub(crate) fn of<'a>(card: &'a SessionCard, work: &WorkFolder) -> Result<Self, Refused<'a>> {
        Self::of_folder(card.session, &card.folder, work)
    }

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

    pub(crate) fn anyway(session: SessionId, work: &WorkFolder) -> Self {
        Self {
            session,
            how: Placing::HereAnyway,
            work: work.clone(),
        }
    }

    pub(crate) const fn session(&self) -> SessionId {
        self.session
    }

    pub(crate) const fn how(&self) -> Placing {
        self.how
    }

    pub(crate) const fn work(&self) -> &WorkFolder {
        &self.work
    }
}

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
