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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cached {
    engine: EngineId,
    served: Option<Served>,
}

impl Cached {
    pub(crate) const fn new(engine: EngineId, served: Option<Served>) -> Self {
        Self { engine, served }
    }

    #[must_use]
    pub fn last_sent(tree: &Tree, engine: &EngineId) -> Self {
        Requests::from_tree(tree).cached(engine)
    }

    #[must_use]
    pub fn engine(&self) -> &EngineId {
        &self.engine
    }

    #[must_use]
    pub fn requests(&self) -> usize {
        self.sent().len()
    }

    fn sent(&self) -> &[Prior] {
        self.served.as_ref().map_or(&[], Served::sent)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Price {
    Floor {
        prompt: Tokens,
        floor: Tokens,
        reread: Tokens,
        time: Option<Millis>,
    },
    NoFloor {
        prompt: Tokens,
        time: Option<Millis>,
    },
    NotReported,
    Unknown {
        missing: Capability,
    },
    ImageUnavailable {
        entry: EntryId,
        why: Unavailability,
    },
}

impl Price {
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

    #[must_use]
    pub const fn reread(&self) -> Option<Tokens> {
        match self {
            Self::Floor { reread, .. } => Some(*reread),
            Self::NoFloor { prompt, .. } => Some(*prompt),
            Self::NotReported | Self::Unknown { .. } | Self::ImageUnavailable { .. } => None,
        }
    }

    #[must_use]
    pub const fn time(&self) -> Option<Millis> {
        match self {
            Self::Floor { time, .. } | Self::NoFloor { time, .. } => *time,
            Self::NotReported | Self::Unknown { .. } | Self::ImageUnavailable { .. } => None,
        }
    }
}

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

#[derive(Clone, Copy, Default)]
enum AlwaysPrior {
    #[default]
    None,
    Unknown,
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

struct HeldBucket {
    digest: PrefixDigest,
    always: AlwaysPrior,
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

struct HeldIndex {
    buckets: Vec<HeldBucket>,
    last: Prior,
    last_answer: Option<PrefixDigest>,
}

impl HeldIndex {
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

#[derive(Clone, Default)]
struct Track {
    checked_closed: usize,
    best_always: Option<Tokens>,
    expiring: Vec<(u32, Tokens)>,
}

impl Track {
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

enum HeldState {
    NoLast,
    Unreadable { last: Prior },
    Indexed(HeldIndex),
}

struct IndexedPricing {
    reuse: ReuseModel,
    echo: Echo,
    prompts: HashMap<(u32, PrefixDigest), Tokens>,
    held: HeldState,
}

enum PricingMode {
    NoReuse,
    Indexed(Box<IndexedPricing>),
}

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
    let held_index = match served.last().shape() {
        Some(shape) => HeldIndex::build(
            served,
            |k| u32::try_from(k).ok().and_then(|len| shape.digest_at(len)),
            echo,
        ),
        None => tree
            .path_to(served.last().parent())
            .and_then(|path| Projection::open(path, tree.images()).ok())
            .and_then(|proj| HeldIndex::build(served, |k| proj.digest_at(k), echo)),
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
        let Some((first, others)) = next.split_first() else {
            continue;
        };
        for child in others.iter().rev() {
            let let_go = projection.let_go();
            let mut own = projection.clone();
            if own.push_open(Arc::clone(child), tree.images()).is_ok() {
                let child_track = if child.kind() == Kind::Header || own.let_go() != let_go {
                    Track::default()
                } else {
                    track.clone()
                };
                walk.push((child.id, own, tally.after(child), child_track));
            }
        }
        let let_go = projection.let_go();
        let mut own = projection;
        if own.push_open(Arc::clone(first), tree.images()).is_ok() {
            let child_track = if first.kind() == Kind::Header || own.let_go() != let_go {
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
