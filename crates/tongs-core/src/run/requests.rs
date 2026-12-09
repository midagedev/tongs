//! What the session sent, as the floor reads it (design §4.3): every request an `assistant`, `partial` or `refused`
//! entry records, grouped by the engine that answered it, and the tally of the active path's tip. It is read from the
//! journal at open and after a repair, and kept by the run between, so a verdict reads the same from a session that
//! was reopened as from one that ran on.

use std::collections::HashMap;

use super::price::Cached;
use crate::digest::PrefixDigest;
use crate::engine::EngineId;
use crate::entry::{Entry, EntryBody, Sent};
use crate::facts::EngineFacts;
use crate::ids::EntryId;
use crate::outcome::{self, Chain, Prior, Reused, Series, Verdict};
use crate::projection::Projection;
use crate::tree::Tree;
use crate::wire::{ReasoningRule, WireMessage};

/// What the floor reads of a path at one of its entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    /// The `user` entries on the path.
    pub(crate) users: u32,
    /// Whether an assistant message with reasoning, sent back, follows the path's last user entry.
    pub(crate) reasoning_after_user: bool,
    /// The reasoning rule of the path's last header.
    rule: ReasoningRule,
}

impl Tally {
    /// The tally one path entry further on.
    pub(crate) fn after(self, entry: &Entry) -> Self {
        match &entry.body {
            EntryBody::Header(header) => Self {
                rule: header.wire.reasoning,
                ..self
            },
            EntryBody::User(_) => Self {
                users: self.users.saturating_add(1),
                reasoning_after_user: false,
                rule: self.rule,
            },
            EntryBody::Assistant(assistant) => Self {
                reasoning_after_user: self.reasoning_after_user
                    || (self.rule == ReasoningRule::Send && !assistant.answer.reasoning.is_empty()),
                ..self
            },
            EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_) => self,
        }
    }
}

/// The requests one engine answered.
#[derive(Debug)]
struct ByEngine {
    /// The engine.
    engine: EngineId,
    /// Its requests, oldest first.
    sent: Vec<Prior>,
    /// The last one's request entry (the last path entry it sent) and the digest of its list plus its answer, when
    /// the answer is on a path.
    last: (EntryId, Option<PrefixDigest>),
}

/// Every request the session sent, by engine, and the tip's tally.
#[derive(Debug, Default)]
pub(crate) struct Requests {
    /// By engine, in the order each first answered.
    engines: Vec<ByEngine>,
    /// The engine of the session's last request.
    last_engine: Option<usize>,
    /// The active path's tally at its tip.
    tip: Tally,
}

impl Requests {
    /// Reads every request in `tree`, in journal order.
    pub(crate) fn from_tree(tree: &Tree) -> Self {
        let mut tallies: HashMap<EntryId, Tally> = HashMap::with_capacity(tree.entries().len());
        let mut requests = Self::default();
        for entry in tree.entries() {
            let before = entry
                .parent
                .and_then(|parent| tallies.get(&parent).copied())
                .unwrap_or_default();
            match &entry.body {
                EntryBody::Assistant(assistant) => {
                    let answer = assistant
                        .request
                        .digest
                        .extend(WireMessage::assistant(&assistant.answer, before.rule).as_bytes());
                    let prompt = reported(assistant.usage.reused);
                    requests.record_sent(&assistant.request, prompt, before, entry, Some(answer));
                }
                EntryBody::Partial(partial) => {
                    requests.record_sent(&partial.request, None, before, entry, None);
                }
                EntryBody::Refused(refused) => {
                    requests.record_sent(&refused.request, None, before, entry, None);
                }
                EntryBody::Header(_)
                | EntryBody::User(_)
                | EntryBody::Tool(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Policy(_) => {}
            }
            if entry.kind().class() == crate::entry::Class::Path {
                tallies.insert(entry.id, before.after(entry));
            }
        }
        requests.tip = tallies
            .get(&tree.active_entry())
            .copied()
            .unwrap_or_default();
        requests
    }

    /// Records a request read from the journal: `entry` holds it, `before` is its path's tally.
    fn record_sent(
        &mut self,
        sent: &Sent,
        prompt: Option<crate::units::Tokens>,
        before: Tally,
        entry: &Entry,
        answer: Option<PrefixDigest>,
    ) {
        let prior = Prior {
            digest: sent.digest,
            messages: sent.messages,
            prompt,
            reasoning_after_user: before.reasoning_after_user,
            users: before.users,
        };
        if let Some(parent) = entry.parent {
            self.record(&sent.engine, prior, parent, answer);
        }
    }

    /// The active path's tally at its tip.
    pub(crate) fn tip(&self) -> Tally {
        self.tip
    }

    /// Moves the tip's tally over a path entry the run appended at the tip.
    pub(crate) fn advance(&mut self, entry: &Entry) {
        self.tip = self.tip.after(entry);
    }

    /// Records a request `engine` answered: its `prior`, the last path entry it sent (`parent`) and the digest of its
    /// list plus its answer when the answer is on the path.
    pub(crate) fn record(
        &mut self,
        engine: &EngineId,
        prior: Prior,
        parent: EntryId,
        answer: Option<PrefixDigest>,
    ) {
        let at = if let Some(at) = self.engines.iter().position(|by| by.engine == *engine) {
            at
        } else {
            self.engines.push(ByEngine {
                engine: engine.clone(),
                sent: Vec::new(),
                last: (parent, answer),
            });
            self.engines.len() - 1
        };
        if let Some(by) = self.engines.get_mut(at) {
            by.sent.push(prior);
            by.last = (parent, answer);
        }
        self.last_engine = Some(at);
    }

    /// What `engine` holds, as these requests know it: the ones it answered, oldest first, and the last one's place.
    pub(crate) fn cached(&self, engine: &EngineId) -> Cached {
        let by = self.engines.iter().find(|by| by.engine == *engine);
        Cached::new(
            engine.clone(),
            by.map(|by| by.sent.clone()).unwrap_or_default(),
            by.map(|by| by.last),
        )
    }

    /// The engine of the session's last request.
    pub(crate) fn last_engine(&self) -> Option<&EngineId> {
        self.last_engine
            .and_then(|at| self.engines.get(at))
            .map(|by| &by.engine)
    }

    /// Request N's verdict: N is the request `projection` sends now, `messages` long, answered by `engine` with
    /// `reused` and the cause `cache_refused`.
    pub(crate) fn verdict(
        &self,
        n: &ThisRequest<'_>,
        engine: &EngineId,
        facts: &EngineFacts,
        reused: Reused,
        cache_refused: Option<&str>,
    ) -> Verdict {
        let by = self.engines.iter().find(|by| by.engine == *engine);
        let sent = by.map_or(&[][..], |by| by.sent.as_slice());
        let held = match (by, sent.last()) {
            (Some(by), Some(last)) => Held::of(n, last, by.last),
            _ => Held::Nothing,
        };
        let series = Series {
            request: n.projection,
            messages: n.messages,
            users: self.tip.users,
            sent,
            held: &held,
        };
        outcome::verdict(&series, reused, cache_refused, facts)
    }
}

/// Request N as the verdict reads it.
pub(crate) struct ThisRequest<'a> {
    /// The projection that made it, unchanged since.
    pub(crate) projection: &'a Projection,
    /// Its messages.
    pub(crate) messages: u32,
    /// The journal, to read L's list again when N's does not hold it.
    pub(crate) tree: &'a Tree,
}

/// The prompt count of a report.
pub(crate) const fn reported(reused: Reused) -> Option<crate::units::Tokens> {
    match reused {
        Reused::Reported { prompt, .. } => Some(prompt),
        Reused::NotReported => None,
    }
}

/// L's list plus its answer, as the floor reads it.
pub(crate) enum Held<'a> {
    /// L's list is a whole-message prefix of N's: read from N's chain up to L's length.
    InRequest {
        /// N's projection.
        projection: &'a Projection,
        /// L's messages.
        len: u32,
        /// The digest of L's list plus its answer, when on a path.
        answer: Option<PrefixDigest>,
    },
    /// N's list leaves L's before its end (a prompt after a cut turn merges into L's last user message): L's list
    /// projected again from the journal.
    Projected {
        /// L's list's projection.
        projection: Box<Projection>,
        /// L's messages.
        len: u32,
        /// The digest of L's list plus its answer, when on a path.
        answer: Option<PrefixDigest>,
    },
    /// As `Projected`, with L's list projected once by the caller for many N (a tree's prices).
    Given {
        /// L's list's projection.
        projection: &'a Projection,
        /// L's messages.
        len: u32,
        /// The digest of L's list plus its answer, when on a path.
        answer: Option<PrefixDigest>,
    },
    /// L's list could not be read again (a damaged journal): no request qualifies.
    Nothing,
}

impl<'a> Held<'a> {
    /// L's list for N: N's own chain when it holds L's list, else L's path projected again.
    pub(crate) fn of(
        n: &ThisRequest<'a>,
        last: &Prior,
        (parent, answer): (EntryId, Option<PrefixDigest>),
    ) -> Self {
        if Chain::digest_at(n.projection, last.messages) == Some(last.digest) {
            return Self::InRequest {
                projection: n.projection,
                len: last.messages,
                answer,
            };
        }
        let projection = n
            .tree
            .path_to(parent)
            .and_then(|path| Projection::new(path).ok())
            .filter(|projection| Chain::digest_at(projection, last.messages) == Some(last.digest));
        match projection {
            Some(projection) => Self::Projected {
                projection: Box::new(projection),
                len: last.messages,
                answer,
            },
            None => Self::Nothing,
        }
    }

    /// As [`Held::of`], with L's path already projected by the caller (`path`, the projection of the path to L's
    /// last entry): no projection is made here, so pricing many N re-reads L's path once in all.
    pub(crate) fn given(
        n: &ThisRequest<'a>,
        last: &Prior,
        answer: Option<PrefixDigest>,
        path: &'a Projection,
    ) -> Self {
        if Chain::digest_at(n.projection, last.messages) == Some(last.digest) {
            return Self::InRequest {
                projection: n.projection,
                len: last.messages,
                answer,
            };
        }
        if Chain::digest_at(path, last.messages) == Some(last.digest) {
            return Self::Given {
                projection: path,
                len: last.messages,
                answer,
            };
        }
        Self::Nothing
    }
}

impl Chain for Held<'_> {
    fn digest_at(&self, at: u32) -> Option<PrefixDigest> {
        let (chain, len, answer): (&Projection, u32, Option<PrefixDigest>) = match self {
            Self::InRequest {
                projection,
                len,
                answer,
            }
            | Self::Given {
                projection,
                len,
                answer,
            } => (projection, *len, *answer),
            Self::Projected {
                projection,
                len,
                answer,
            } => (projection, *len, *answer),
            Self::Nothing => return None,
        };
        if at <= len {
            Chain::digest_at(chain, at)
        } else if Some(at) == len.checked_add(1) {
            answer
        } else {
            None
        }
    }
}
