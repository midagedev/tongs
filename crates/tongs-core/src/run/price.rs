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

use super::requests::{Held, Last, Requests, Served, Tally, ThisRequest};
use crate::digest::PrefixDigest;
use crate::engine::EngineId;
use crate::entry::{Capability, Class, Entry, EntryBody, Kind};
use crate::facts::{Echo, EngineFacts, PastReasoning, ReuseModel};
use crate::ids::EntryId;
use crate::image::Unavailability;
use crate::outcome::{self, Chain, Prior, Reused, Series};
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
    Some(projected(tree, &projection, tally, cached, facts))
}

/// Non-expiring priors at one message length `k`: encodes presence and best estimate in one type (R40).
#[derive(Clone, Copy, Default)]
enum AlwaysPrior {
    /// No non-expiring prior matched at length `k`.
    #[default]
    None,
    /// At least one non-expiring prior matched, none reported prompt tokens.
    Unknown,
    /// Largest `prompt - short_by` among non-expiring priors that reported prompt tokens.
    Known(Tokens),
}

impl AlwaysPrior {
    fn record(&mut self, estimate: Option<Tokens>) {
        *self = match (*self, estimate) {
            (Self::Known(cur), Some(next)) => Self::Known(cur.max(next)),
            (Self::Known(cur), None) => Self::Known(cur),
            (Self::None | Self::Unknown, Some(next)) => Self::Known(next),
            (Self::None | Self::Unknown, None) => Self::Unknown,
        };
    }

    const fn is_present(self) -> bool {
        !matches!(self, Self::None)
    }

    const fn estimate(self) -> Option<Tokens> {
        match self {
            Self::Known(tokens) => Some(tokens),
            Self::None | Self::Unknown => None,
        }
    }
}

/// Priors matching L's held digest at one message length `k`.
struct HeldBucket {
    /// L's digest at length `k`.
    digest: PrefixDigest,
    /// Priors at length `k` that do not expire when `users` grows.
    always: AlwaysPrior,
    /// Priors at length `k` that expire when `tally.users > prior.users` (only populated under `PastReasoning::Dropped`).
    /// Each entry is `(prior.users, max_estimate)` where `max_estimate` is `None` if no prior at that `users` reported a prompt.
    by_users: Vec<(u32, Option<Tokens>)>,
}

impl HeldBucket {
    fn new(digest: PrefixDigest) -> Self {
        Self {
            digest,
            always: AlwaysPrior::None,
            by_users: Vec::new(),
        }
    }

    fn record(&mut self, prior: &Prior, echo: Echo) {
        let estimate = prior
            .prompt
            .map(|reported| reported.checked_sub(echo.short_by).unwrap_or_default());
        let expires = echo.past_reasoning == PastReasoning::Dropped && prior.reasoning_after_user;
        if expires {
            if let Some(entry) = self.by_users.iter_mut().find(|(u, _)| *u == prior.users) {
                entry.1 = entry.1.max(estimate);
            } else {
                self.by_users.push((prior.users, estimate));
            }
        } else {
            self.always.record(estimate);
        }
    }

    fn has_repeat_for(&self, users: u32) -> bool {
        self.always.is_present() || self.by_users.iter().any(|&(u, _)| u >= users)
    }
}

/// Precomputed `O(1)` lookup tables over L's held prefix chain for pricing all branch points in one tree walk.
struct HeldIndex {
    buckets: Vec<HeldBucket>,
    last: Prior,
    last_answer: Option<PrefixDigest>,
}

impl HeldIndex {
    /// Builds an index over `served` from a digest lookup covering `0..=last.messages`; `None` falls back to
    /// [`projected`] (for an unreadable or damaged L).
    fn build(
        served: &Served,
        digest_at: impl Fn(usize) -> Option<PrefixDigest>,
        echo: Echo,
    ) -> Option<Self> {
        let last: &Last = served.last();
        let last_prior = last.prior();
        let last_len = usize::try_from(last_prior.messages).ok()?;
        if digest_at(last_len) != Some(last_prior.digest) {
            return None;
        }
        let total = last_len
            .checked_add(1)?
            .checked_add(usize::from(last.answer().is_some()))?;
        let mut buckets = Vec::with_capacity(total);
        for k in 0..=last_len {
            let digest = digest_at(k)?;
            buckets.push(HeldBucket::new(digest));
        }
        if let Some(answer_digest) = last.answer() {
            buckets.push(HeldBucket::new(answer_digest));
        }
        for prior in served.sent() {
            if let Ok(k) = usize::try_from(prior.messages)
                && let Some(bucket) = buckets.get_mut(k)
                && bucket.digest == prior.digest
            {
                bucket.record(prior, echo);
            }
        }
        Some(Self {
            buckets,
            last: last_prior,
            last_answer: last.answer(),
        })
    }

    /// Whether `ReuseModel::Whole`'s extra requirement holds for `projection` at `tally.users`.
    fn whole_ok(&self, projection: &Projection, users: u32, echo: Echo) -> bool {
        if echo.short_by != Tokens::new(0) {
            return false;
        }
        if echo.past_reasoning == PastReasoning::Dropped
            && self.last.reasoning_after_user
            && users > self.last.users
        {
            return false;
        }
        let Ok(last_len) = usize::try_from(self.last.messages) else {
            return false;
        };
        let Some(answered_len) = last_len.checked_add(1) else {
            return false;
        };
        let Some(answer_digest) = self.last_answer else {
            return false;
        };
        projection.digest_at(last_len) == Some(self.last.digest)
            && projection.digest_at(answered_len) == Some(answer_digest)
    }
}

/// Incremental prefix-match state carried down one branch of the tree walk.
#[derive(Clone, Default)]
struct Track {
    /// Closed message indices `0..checked_closed` have already been matched against `HeldIndex::buckets`.
    checked_closed: usize,
    /// Largest non-expiring qualifying estimate among matched closed indices.
    best_always: Option<Tokens>,
    /// Qualifying estimates among matched closed indices that expire once `tally.users > prior.users`.
    expiring: Vec<(u32, Tokens)>,
}

impl Track {
    /// Advances matching across strictly-shorter closed messages (`k < projection.len()`) and drops entries that can
    /// no longer qualify as `users` rises. Exact-length matches (`k == projection.len()`) are handled in [`Self::shared`]
    /// using `prompt` directly, matching [`outcome::floor`].
    fn advance(&mut self, projection: &Projection, users: u32, index: &HeldIndex) {
        let strict_cap = projection
            .closed_len()
            .min(index.buckets.len().saturating_sub(1));
        let strict_limit = projection.len().min(strict_cap.saturating_add(1));
        while self.checked_closed < strict_limit {
            if let Some(bucket) = index.buckets.get(self.checked_closed)
                && projection.digest_at(self.checked_closed) == Some(bucket.digest)
            {
                self.best_always = self.best_always.max(bucket.always.estimate());
                for &(prior_users, est) in &bucket.by_users {
                    if let Some(est) = est
                        && prior_users >= users
                    {
                        self.expiring.push((prior_users, est));
                    }
                }
            }
            self.checked_closed += 1;
        }
        if !self.expiring.is_empty() {
            self.expiring
                .retain(|&(prior_users, _)| prior_users >= users);
        }
    }

    /// Best qualifying shared estimate for `projection` at `messages`/`whole`/`users`.
    fn shared(
        &self,
        messages: usize,
        whole: Option<PrefixDigest>,
        users: u32,
        prompt: Tokens,
        index: &HeldIndex,
    ) -> Option<Tokens> {
        let mut shared = self.best_always;
        for &(_, est) in &self.expiring {
            shared = shared.max(Some(est));
        }
        if let Some(bucket) = index.buckets.get(messages)
            && whole == Some(bucket.digest)
            && bucket.has_repeat_for(users)
        {
            shared = shared.max(Some(prompt));
        }
        shared
    }
}

/// What [`IndexedPricing`] knows about L's held chain.
enum HeldState {
    /// The engine answered no request of this session (`Held::NoLast`).
    NoLast,
    /// L's parent path could not be projected or did not match L's digest: `Held::Unreadable` for every node whose
    /// own chain does not match `last`, falling back to [`projected`] only if one does.
    Unreadable { last: Prior },
    /// L's held chain was indexed once (`O(1)` amortized per branch point).
    Indexed(HeldIndex),
}

/// Precomputed `O(1)` lookup data for [`PricingMode::Indexed`].
struct IndexedPricing {
    reuse: ReuseModel,
    echo: Echo,
    prompts: HashMap<(u32, PrefixDigest), Tokens>,
    held: HeldState,
}

/// How [`prices`] prices each branch point during the single tree walk.
enum PricingMode {
    /// No `reuse` fact: every branch point is [`Price::Unknown`].
    NoReuse,
    /// `reuse` is known: prompt counts and L's held state were precomputed once (`O(1)` amortized per branch point).
    Indexed(Box<IndexedPricing>),
}

/// Precomputes [`PricingMode`] once for a whole-tree [`prices`] walk.
fn build_mode(tree: &Tree, cached: &Cached, facts: &EngineFacts) -> PricingMode {
    let Some(reuse) = &facts.reuse else {
        return PricingMode::NoReuse;
    };
    let echo = facts.echo.value;
    let Some(served) = &cached.served else {
        return PricingMode::Indexed(Box::new(IndexedPricing {
            reuse: reuse.value,
            echo,
            prompts: HashMap::new(),
            held: HeldState::NoLast,
        }));
    };
    let mut prompts = HashMap::with_capacity(served.sent().len());
    for prior in served.sent() {
        if let Some(prompt) = prior.prompt {
            prompts.insert((prior.messages, prior.digest), prompt);
        }
    }
    let chain = served.last().chain();
    let held_index = if chain.is_empty() {
        tree.path_to(served.last().parent())
            .and_then(|path| Projection::open(path, tree.images()).ok())
            .and_then(|proj| HeldIndex::build(served, |k| proj.digest_at(k), echo))
    } else {
        HeldIndex::build(served, |k| chain.get(k).copied(), echo)
    };
    let held = match held_index {
        Some(index) => HeldState::Indexed(index),
        None => HeldState::Unreadable {
            last: served.last().prior(),
        },
    };
    PricingMode::Indexed(Box::new(IndexedPricing {
        reuse: reuse.value,
        echo,
        prompts,
        held,
    }))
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
    Some(projected(tree, &projection, tally, cached, facts))
}

/// The price of every branch point of `tree`, in journal order: each as [`price`] gives it, so a target that has a price
/// there has the same one here, and one that has none (a path that cannot be projected, which [`price`] answers `None`)
/// has none here. One walk down the tree pushes each path entry into a projection once and copies the projection only
/// where the tree forks: O(path bytes) for a tree without forks, plus one copy of the path so far at each fork, plus
/// O(1) amortized per branch point once L's held chain is indexed. An entry is pushed as [`Projection::open`] projects it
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
    let mode = build_mode(tree, cached, facts);
    let mut priced: Vec<Option<Price>> = vec![None; entries.len()];
    let mut walk: Vec<(EntryId, Projection, Tally, Track)> = Vec::new();
    if let Some(&root) = entries.first()
        && let Ok(projection) = Projection::open(vec![Arc::clone(root)], tree.images())
    {
        walk.push((
            root.id,
            projection,
            Tally::default().after(root),
            Track::default(),
        ));
    }
    while let Some((id, projection, tally, mut track)) = walk.pop() {
        if let PricingMode::Indexed(indexed) = &mode
            && let HeldState::Indexed(index) = &indexed.held
        {
            track.advance(&projection, tally.users, index);
        }
        if projection.waiting().is_none()
            && let Some(slot) = order.get(&id).and_then(|&at| priced.get_mut(at))
        {
            *slot = Some(price_in_walk(
                tree,
                &projection,
                tally,
                &track,
                cached,
                facts,
                &mode,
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
                let child_track = if child.kind() == Kind::Header {
                    Track::default()
                } else {
                    track.clone()
                };
                walk.push((child.id, own, tally.after(child), child_track));
            }
        }
        let mut own = projection;
        if own.push_open(Arc::clone(first), tree.images()).is_ok() {
            let child_track = if first.kind() == Kind::Header {
                Track::default()
            } else {
                track
            };
            walk.push((first.id, own, tally.after(first), child_track));
        }
    }
    entries
        .iter()
        .zip(priced)
        .filter_map(|(entry, price)| Some((entry.id, price?)))
        .collect()
}

/// Prices one node during [`prices`]'s tree walk using the precomputed [`PricingMode`].
fn price_in_walk(
    tree: &Tree,
    projection: &Projection,
    tally: Tally,
    track: &Track,
    cached: &Cached,
    facts: &EngineFacts,
    mode: &PricingMode,
) -> Price {
    let PricingMode::Indexed(indexed) = mode else {
        return Price::Unknown {
            missing: Capability::Reuse,
        };
    };
    let IndexedPricing {
        reuse,
        echo,
        prompts,
        held,
    } = indexed.as_ref();
    if let Err(ProjectionError::ImageUnavailable { entry, why, .. }) = projection.sendable() {
        return Price::ImageUnavailable { entry, why };
    }
    let len = projection.len();
    let messages = u32::try_from(len).unwrap_or(u32::MAX);
    let whole = projection.digest_at(len);
    let Some(prompt) = prompt_from_index(projection, messages, whole, cached, prompts) else {
        return Price::NotReported;
    };
    let time = |tokens: Tokens| facts.prefill.as_ref().map(|rate| rate.value.time(tokens));
    let index = match held {
        HeldState::NoLast => {
            return Price::NoFloor {
                prompt,
                time: time(prompt),
            };
        }
        HeldState::Unreadable { last } => {
            if Chain::digest_at(projection, last.messages) == Some(last.digest) {
                return projected(tree, projection, tally, cached, facts);
            }
            return Price::NoFloor {
                prompt,
                time: time(prompt),
            };
        }
        HeldState::Indexed(index) => index,
    };
    let Some(c) = track.shared(len, whole, tally.users, prompt, index) else {
        return Price::NoFloor {
            prompt,
            time: time(prompt),
        };
    };
    let whole_ok = *reuse == ReuseModel::Whole && index.whole_ok(projection, tally.users, *echo);
    let floor = outcome::apply_model(c, prompt, *reuse, whole_ok);
    let reread = prompt.checked_sub(floor).unwrap_or_default();
    Price::Floor {
        prompt,
        floor,
        reread,
        time: time(reread),
    }
}

/// `O(1)` lookup version of [`prompt_of`] backed by `prompts`.
fn prompt_from_index(
    projection: &Projection,
    messages: u32,
    whole: Option<PrefixDigest>,
    cached: &Cached,
    prompts: &HashMap<(u32, PrefixDigest), Tokens>,
) -> Option<Tokens> {
    if let Some(prompt) = whole.and_then(|digest| prompts.get(&(messages, digest)).copied()) {
        return Some(prompt);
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

/// The price of the request `projection` sends now, the path's tally being `tally`.
pub(crate) fn projected(
    tree: &Tree,
    projection: &Projection,
    tally: Tally,
    cached: &Cached,
    facts: &EngineFacts,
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
    let held = match &cached.served {
        None => Held::NoLast,
        Some(served) => Held::of(&n, served.last()),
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
