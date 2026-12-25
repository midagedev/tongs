use std::sync::Arc;

use super::{IMAGES_PER_REQUEST, ImageRef, ToolImage};
use crate::entry::{Entry, EntryBody};
use crate::ids::EntryId;

// PIN(2026-12-25): 10, a design value, not measured: half of [`IMAGES_PER_REQUEST`]. Letting images go changes the request
// from the oldest of them on, which a server that caches prefixes reads again, so they go ten at a time and not one a read.
pub const IMAGES_KEPT: usize = 10;

pub(crate) const LET_GO_NOTE: &str = "This image was let go to make room for newer ones and is no longer shown. If you need to see it again, read its file again.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ImageRoom {
    named: Vec<(EntryId, ImageRef)>,
    unseen_from: usize,
    let_go: usize,
}

impl ImageRoom {
    pub(crate) fn of(window: &[Arc<Entry>]) -> Self {
        Self::with(window, 0)
    }

    pub(crate) fn with(window: &[Arc<Entry>], adding: usize) -> Self {
        let mut room = Self::default();
        for entry in window {
            if let EntryBody::Assistant(_) | EntryBody::Cut(_) = entry.body {
                room.make(0);
                room.unseen_from = room.named.len();
            } else {
                room.named
                    .extend(images_of(entry).into_iter().map(|image| (entry.id, image)));
            }
        }
        room.make(adding);
        room
    }

    fn make(&mut self, adding: usize) {
        let unseen = self.unseen().saturating_add(adding);
        let seen = self.unseen_from.saturating_sub(self.let_go);
        if seen.saturating_add(unseen) > IMAGES_PER_REQUEST {
            let kept = seen.min(IMAGES_KEPT.saturating_sub(unseen));
            self.let_go = self.unseen_from.saturating_sub(kept);
        }
    }

    pub(crate) fn answered(window: &[Arc<Entry>]) -> Self {
        let seen = window
            .iter()
            .rposition(|entry| matches!(entry.body, EntryBody::Assistant(_) | EntryBody::Cut(_)))
            .unwrap_or(0);
        Self::of(window.get(..seen).unwrap_or_default())
    }

    pub(crate) fn dropped_since(&self, before: &Self) -> usize {
        let shown = before.carried();
        self.named
            .iter()
            .take(self.let_go)
            .filter(|image| shown.contains(image))
            .count()
    }

    pub(crate) fn unseen(&self) -> usize {
        self.named.len().saturating_sub(self.unseen_from)
    }

    pub(crate) const fn let_go(&self) -> usize {
        self.let_go
    }

    pub(crate) fn carried(&self) -> &[(EntryId, ImageRef)] {
        self.named.get(self.let_go..).unwrap_or_default()
    }
}

pub(crate) fn images_of(entry: &Entry) -> Vec<ImageRef> {
    match &entry.body {
        EntryBody::User(user) => user.image.iter().copied().collect(),
        EntryBody::Tool(tool) => tool.result.images().iter().map(ToolImage::image).collect(),
        EntryBody::Header(_)
        | EntryBody::Assistant(_)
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
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_)
        | EntryBody::Policy(_) => Vec::new(),
    }
}

#[must_use]
pub fn images_carried(window: &[Arc<Entry>]) -> usize {
    ImageRoom::of(window).carried().len()
}
