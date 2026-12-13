//! Switch prices (design §4.3, §11.4): what a request on another place of the tree would read again.
//!
//! A host showing the tree prices each place a person could move to: a head, or an entry to branch from. The price of
//! target T is that of the request a run on T sends before any new input, N = T's projection, set against what the
//! engine holds, as the journal knows it ([`Cached`]: the requests the session sent that engine, the last, L, being
//! what its slot holds). It is the floor of design §4.3 computed for N by the same function a verdict uses
//! ([`crate::outcome::floor`]), so a price and the verdict of the turn that pays it never disagree about a fact:
//!
//! - P, N's prompt tokens, comes only from counts an engine reported: the prompt of an earlier request whose list is
//!   N's whole list (a retry sends that list again), or, for a T that is an answer, its request's prompt plus its
//!   completion — the sequence the engine counted once it had answered (derived from two reported counts). The answer
//!   as sent back may render a few tokens more (its end-of-turn markup); a price leaves them out.
//! - The floor is a lower bound on what the engine reuses, so `P − floor` is an upper bound on what it reads again:
//!   **at most**, and only while the engine still holds L. Even the head the engine holds does not price at 0: its
//!   last answer is above the floor, which backs only prompts (design §4.3 step 2).
//! - Nothing is made up: without the reuse fact the price is [`Price::Unknown`], without a count
//!   [`Price::NotReported`], without a qualifying request [`Price::NoFloor`] (the verdict's words, design §4.3). A path
//!   that holds an image whose bytes are not at hand (the blobs of the other branches are not all read, and a blob
//!   may be missing) has no request to compare, since the image's base64 is part of the message every digest covers:
//!   its price is [`Price::ImageUnavailable`], which names the first such entry, never a figure and never a gap.
//!
//! A price projects T's path: O(path) for one target. [`prices`] prices every branch point in one walk down the tree.

use std::collections::HashMap;
use std::sync::Arc;

use super::requests::{Held, Requests, Served, Tally, ThisRequest};
use crate::engine::EngineId;
use crate::entry::{Capability, Class, Entry, EntryBody};
use crate::facts::EngineFacts;
use crate::ids::EntryId;
use crate::image::Unavailability;
use crate::outcome::{self, Prior, Reused, Series};
use crate::projection::{Projection, ProjectionError};
use crate::tree::{ActiveWindow, Tree};
use crate::units::{Millis, Tokens};

/// What an engine holds, as a session's journal knows it (design §4.3 step 1): the requests the session sent it,
/// oldest first. The last, L, is what its slot holds: L's list, and L's answer when that is on a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cached {
    /// The engine.
    engine: EngineId,
    /// Its requests and L; `None` when the session sent it none.
    served: Option<Served>,
}

impl Cached {
    /// From the requests a session read.
    pub(crate) const fn new(engine: EngineId, served: Option<Served>) -> Self {
        Self { engine, served }
    }

    /// What `engine` holds by `tree`'s requests: the last request it answered and every earlier one. An engine the
    /// session never sent a request holds nothing this journal knows of, and every price on it is
    /// [`Price::NoFloor`] or less.
    #[must_use]
    pub fn last_sent(tree: &Tree, engine: &EngineId) -> Self {
        Requests::from_tree(tree).cached(engine)
    }

    /// The engine.
    #[must_use]
    pub fn engine(&self) -> &EngineId {
        &self.engine
    }

    /// How many requests the session sent it.
    #[must_use]
    pub fn requests(&self) -> usize {
        self.sent().len()
    }

    /// Its requests, oldest first.
    fn sent(&self) -> &[Prior] {
        self.served.as_ref().map_or(&[], Served::sent)
    }
}

/// What a request on a place of the tree would read again (design §4.3), in the verdict's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Price {
    /// The reuse fact backs `floor` of the `prompt` tokens the request sends before any new input: at most `reread`
    /// (`prompt − floor`) are read again, while the engine holds what the journal says it last held.
    Floor {
        /// N's prompt tokens, from reported counts.
        prompt: Tokens,
        /// The tokens the reuse fact says the engine keeps.
        floor: Tokens,
        /// At most this many are read again.
        reread: Tokens,
        /// `reread` at the engine's slowest prefill rate, when that rate is a fact.
        time: Option<Millis>,
    },
    /// The reuse fact backs no floor: no request the session sent the engine is a prefix both of N and of what the
    /// engine holds, so all `prompt` tokens may be read again.
    NoFloor {
        /// N's prompt tokens, from reported counts.
        prompt: Tokens,
        /// `prompt` at the engine's slowest prefill rate, when that rate is a fact.
        time: Option<Millis>,
    },
    /// No reported count covers N's list (no request was answered from it, and it is not an answer with both counts):
    /// its size is not known, so neither is its price.
    NotReported,
    /// A fact the price needs is missing: the engine's `reuse` model. tongs predicts nothing it cannot back.
    Unknown {
        /// The missing fact.
        missing: Capability,
    },
    /// The path holds an image whose bytes are not at hand, so the request it sends cannot be rendered and no list of it
    /// can be compared with what the engine holds: its price is not known until the blob is read (a move onto the path
    /// reads it) or restored.
    ImageUnavailable {
        /// The first entry that names an image whose bytes are not at hand.
        entry: EntryId,
        /// Whether no bytes were found, or the bytes found are not the hash's.
        why: Unavailability,
    },
}

impl Price {
    /// The price's name, as a verdict's: `floor`, `no_floor`, `not_reported`, `unknown` or `image_unavailable`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Floor { .. } => "floor",
            Self::NoFloor { .. } => "no_floor",
            Self::NotReported => "not_reported",
            Self::Unknown { .. } => "unknown",
            Self::ImageUnavailable { .. } => "image_unavailable",
        }
    }

    /// At most how many tokens are read again, when that is known: `reread` under a floor, the whole prompt without
    /// one. `None` is unknown, never zero.
    #[must_use]
    pub const fn reread(&self) -> Option<Tokens> {
        match self {
            Self::Floor { reread, .. } => Some(*reread),
            Self::NoFloor { prompt, .. } => Some(*prompt),
            Self::NotReported | Self::Unknown { .. } | Self::ImageUnavailable { .. } => None,
        }
    }

    /// [`Price::reread`] at the engine's slowest prefill rate, when both are known.
    #[must_use]
    pub const fn time(&self) -> Option<Millis> {
        match self {
            Self::Floor { time, .. } | Self::NoFloor { time, .. } => *time,
            Self::NotReported | Self::Unknown { .. } | Self::ImageUnavailable { .. } => None,
        }
    }
}

/// The price of a request on `target` (a head's entry, or an entry to branch from) against what `cached`'s engine
/// holds, under that engine's `facts`; `None` when `target` is not a branch point of `tree` (an unknown id, a side or
/// off-path entry, an answer whose calls wait), where no request can be sent from.
#[must_use]
pub fn price(tree: &Tree, target: EntryId, cached: &Cached, facts: &EngineFacts) -> Option<Price> {
    let path = tree.path_to(target)?;
    let tally = path
        .iter()
        .fold(Tally::default(), |tally, entry| tally.after(entry));
    let projection = Projection::open(path, tree.images()).ok()?;
    if projection.waiting().is_some() {
        return None;
    }
    Some(projected(
        tree,
        &projection,
        tally,
        cached,
        facts,
        LastPath::Project,
    ))
}

/// The price of a target whose live projection window has already been materialized (reloaded on demand without
/// hydrating the whole tree).
pub(crate) fn price_window(
    tree: &Tree,
    window: ActiveWindow,
    tally: Tally,
    cached: &Cached,
    facts: &EngineFacts,
) -> Option<Price> {
    let projection = Projection::open_window(window, tree.images()).ok()?;
    if projection.waiting().is_some() {
        return None;
    }
    Some(projected(
        tree,
        &projection,
        tally,
        cached,
        facts,
        LastPath::Project,
    ))
}

/// The price of every branch point of `tree`, in journal order: each as [`price`] gives it, so a target that has a price
/// there has the same one here, and one that has none (a path that cannot be projected, which [`price`] answers `None`)
/// has none here. One walk down the tree pushes each path entry into a projection once and copies the projection only
/// where the tree forks: O(path bytes) for a tree without forks, plus one copy of the path so far at each fork, plus
/// O(requests) a branch point. An entry is pushed as [`Projection::open`] projects it
/// ([`Projection::push_open`], the images the tree holds): the images of the other branches are not all held, and a
/// path that names one is priced [`Price::ImageUnavailable`], not dropped along with everything below it.
#[must_use]
pub fn prices(tree: &Tree, cached: &Cached, facts: &EngineFacts) -> Vec<(EntryId, Price)> {
    let entries: Vec<&Arc<Entry>> = tree.resident_entries().collect();
    let mut children: HashMap<EntryId, Vec<&Arc<Entry>>> = HashMap::new();
    let mut order: HashMap<EntryId, usize> = HashMap::with_capacity(entries.len());
    for (at, &entry) in entries.iter().enumerate() {
        order.insert(entry.id, at);
        if let (Class::Path, Some(parent)) = (entry.kind().class(), entry.parent) {
            children.entry(parent).or_default().push(entry);
        }
    }
    // L's path, projected once for every branch point whose own list does not hold L's (skipped when L's prefix chain
    // was already captured in `cached`).
    let held = cached
        .served
        .as_ref()
        .filter(|served| served.last().chain().is_empty())
        .and_then(|served| tree.path_to(served.last().parent()))
        .and_then(|path| Projection::open(path, tree.images()).ok());
    let mut priced: Vec<Option<Price>> = vec![None; entries.len()];
    let mut walk: Vec<(EntryId, Projection, Tally)> = Vec::new();
    if let Some(&root) = entries.first()
        && let Ok(projection) = Projection::open(vec![Arc::clone(root)], tree.images())
    {
        walk.push((root.id, projection, Tally::default().after(root)));
    }
    while let Some((id, projection, tally)) = walk.pop() {
        if projection.waiting().is_none()
            && let Some(slot) = order.get(&id).and_then(|&at| priced.get_mut(at))
        {
            *slot = Some(projected(
                tree,
                &projection,
                tally,
                cached,
                facts,
                LastPath::Given(held.as_ref()),
            ));
        }
        let next = children.get(&id).map(Vec::as_slice).unwrap_or_default();
        // The first child takes the projection, and is walked first (it is pushed last); the others take a copy.
        let Some((first, others)) = next.split_first() else {
            continue;
        };
        for child in others.iter().rev() {
            let mut own = projection.clone();
            if own.push_open(Arc::clone(child), tree.images()).is_ok() {
                walk.push((child.id, own, tally.after(child)));
            }
        }
        let mut own = projection;
        if own.push_open(Arc::clone(first), tree.images()).is_ok() {
            walk.push((first.id, own, tally.after(first)));
        }
    }
    entries
        .iter()
        .zip(priced)
        .filter_map(|(entry, price)| Some((entry.id, price?)))
        .collect()
}

/// Where a price reads L's list from when the request's own list does not hold it.
#[derive(Clone, Copy)]
pub(crate) enum LastPath<'a> {
    /// L's path is projected again for this one price.
    Project,
    /// L's path as the caller projected it once, for many prices; `None` when it could not be.
    Given(Option<&'a Projection>),
}

/// The price of the request `projection` sends now, the path's tally being `tally`.
pub(crate) fn projected(
    tree: &Tree,
    projection: &Projection,
    tally: Tally,
    cached: &Cached,
    facts: &EngineFacts,
    last_path: LastPath<'_>,
) -> Price {
    let Some(reuse) = &facts.reuse else {
        return Price::Unknown {
            missing: Capability::Reuse,
        };
    };
    if let Err(ProjectionError::ImageUnavailable { entry, why, .. }) = projection.sendable() {
        return Price::ImageUnavailable { entry, why };
    }
    let messages = u32::try_from(projection.len()).unwrap_or(u32::MAX);
    let Some(prompt) = prompt_of(projection, messages, cached) else {
        return Price::NotReported;
    };
    let n = ThisRequest {
        projection,
        messages,
        tree,
    };
    let held = match (&cached.served, last_path) {
        (None, LastPath::Project | LastPath::Given(_)) => Held::NoLast,
        (Some(served), LastPath::Project) => Held::of(&n, served.last()),
        (Some(served), LastPath::Given(Some(path))) => Held::given(&n, served.last(), path),
        (Some(served), LastPath::Given(None)) => {
            if served.last().chain().is_empty() {
                Held::Unreadable
            } else {
                Held::of(&n, served.last())
            }
        }
    };
    let series = Series {
        request: projection,
        messages,
        users: tally.users,
        sent: cached.sent(),
        held: &held,
    };
    let time = |tokens: Tokens| facts.prefill.as_ref().map(|rate| rate.value.time(tokens));
    match outcome::floor(&series, prompt, reuse.value, facts.echo.value) {
        None => Price::NoFloor {
            prompt,
            time: time(prompt),
        },
        Some(floor) => {
            let reread = prompt.checked_sub(floor).unwrap_or_default();
            Price::Floor {
                prompt,
                floor,
                reread,
                time: time(reread),
            }
        }
    }
}

/// N's prompt tokens from reported counts: an earlier request to the engine whose list is N's whole list, else the
/// path's last entry when it is an answer the engine gave with both counts.
fn prompt_of(projection: &Projection, messages: u32, cached: &Cached) -> Option<Tokens> {
    let whole = projection.digest_at(usize::try_from(messages).ok()?);
    let repeat = cached.sent().iter().rev().find_map(|prior| {
        let same = prior.messages == messages && Some(prior.digest) == whole;
        if same { prior.prompt } else { None }
    });
    if repeat.is_some() {
        return repeat;
    }
    let tip = projection.path().last()?;
    let EntryBody::Assistant(answer) = &tip.body else {
        return None;
    };
    match (answer.usage.reused, answer.usage.completion) {
        (Reused::Reported { prompt, .. }, Some(completion))
            if answer.request.engine == cached.engine =>
        {
            prompt.checked_add(completion)
        }
        _ => None,
    }
}
