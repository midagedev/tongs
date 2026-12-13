//! What the session sent, as the floor reads it (design §4.3): every request an `assistant`, `partial`, `refused` or
//! `empty` entry records, grouped by the engine that answered it, and the tally of the active path's tip. It is read from the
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
            // A cut answer closes with a user-side note (the person's, that they stopped it), which is the path's last
            // user message until the next text joins it: the assistant message before it is not after a user message.
            EntryBody::User(_) | EntryBody::Command(_) | EntryBody::Cut(_) | EntryBody::Note(_) => {
                Self {
                    users: self.users.saturating_add(1),
                    reasoning_after_user: false,
                    rule: self.rule,
                }
            }
            EntryBody::Assistant(assistant) => Self {
                reasoning_after_user: self.reasoning_after_user
                    || (self.rule == ReasoningRule::Send && !assistant.answer.reasoning.is_empty()),
                ..self
            },
            EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::Policy(_) => self,
        }
    }
}

/// L, the last request an engine answered, as the floor finds its list again (design §4.3 step 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Last {
    /// L's own record: the digest and the length of its list.
    prior: Prior,
    /// The last path entry L sent: the entry its list is read again from.
    parent: EntryId,
    /// The digest of L's list plus its answer, when the answer is on a path.
    answer: Option<PrefixDigest>,
    /// Prefix chain (`d₀`..=`prior.digest`) of L's list, cached so [`Held::of`] works in O(1) even after `parent`'s
    /// path is shed from memory.
    chain: Vec<PrefixDigest>,
}

impl Last {
    /// The last path entry L sent.
    pub(crate) const fn parent(&self) -> EntryId {
        self.parent
    }

    /// The cached prefix chain of L's list, if captured.
    pub(crate) fn chain(&self) -> &[PrefixDigest] {
        &self.chain
    }
}

/// The requests an engine answered, oldest first, and L, the last of them: an engine is listed by answering, so there
/// is always an L. [`Served::push`] is the only writer, and keeps `sent`'s last the same request as `last`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Served {
    sent: Vec<Prior>,
    last: Last,
}

impl Served {
    /// An engine's first answered request: `prior`, whose last path entry is `parent`, with `answer` the digest of its
    /// list plus its answer when that is on a path.
    fn first(
        prior: Prior,
        parent: EntryId,
        answer: Option<PrefixDigest>,
        chain: Vec<PrefixDigest>,
    ) -> Self {
        Self {
            sent: vec![prior],
            last: Last {
                prior,
                parent,
                answer,
                chain,
            },
        }
    }

    /// The engine's next answered request, which is L from now on.
    fn push(
        &mut self,
        prior: Prior,
        parent: EntryId,
        answer: Option<PrefixDigest>,
        chain: Vec<PrefixDigest>,
    ) {
        self.sent.push(prior);
        self.last = Last {
            prior,
            parent,
            answer,
            chain,
        };
    }

    /// Its requests, oldest first.
    pub(crate) fn sent(&self) -> &[Prior] {
        &self.sent
    }

    /// The last of them.
    pub(crate) const fn last(&self) -> &Last {
        &self.last
    }
}

/// The requests one engine answered.
#[derive(Debug)]
struct ByEngine {
    /// The engine.
    engine: EngineId,
    /// The requests it answered, and L.
    served: Served,
}

/// Every request the session sent, by engine, and the tip's tally.
#[derive(Debug, Default)]
pub(crate) struct Requests {
    /// By engine, the engine of the session's last request last.
    engines: Vec<ByEngine>,
    /// The active path's tally at its tip.
    tip: Tally,
}

impl Requests {
    /// Reads every request in `tree`, in journal order, and caches each engine's last request prefix chain so verdicts
    /// and prices remain exact after shedding.
    pub(crate) fn from_tree(tree: &Tree) -> Self {
        let mut tallies: HashMap<EntryId, Tally> = HashMap::with_capacity(tree.len());
        let mut requests = Self::default();
        for entry in tree.resident_entries() {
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
                // An empty answer is off the path, so no list of a later request holds it, and the engine reported its
                // counts, which the floor reads as it does an answer's.
                EntryBody::Empty(empty) => {
                    let prompt = reported(empty.usage.reused);
                    requests.record_sent(&empty.request, prompt, before, entry, None);
                }
                // A cut answer's request is its `partial` entry's, recorded there: the `cut` adds no request.
                EntryBody::Header(_)
                | EntryBody::User(_)
                | EntryBody::Command(_)
                | EntryBody::Note(_)
                | EntryBody::Cut(_)
                | EntryBody::Tool(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Engine(_)
                | EntryBody::Inbox(_)
                | EntryBody::Todo(_)
                | EntryBody::Policy(_) => {}
            }
            if entry.kind().class() == crate::entry::Class::Path {
                tallies.insert(entry.id, before.after(entry));
            }
        }
        for by in &mut requests.engines {
            let last = &mut by.served.last;
            if let Some(projection) = tree
                .path_to(last.parent)
                .and_then(|path| Projection::open(path, tree.images()).ok())
                .filter(|projection| {
                    Chain::digest_at(projection, last.prior.messages) == Some(last.prior.digest)
                })
            {
                last.chain = projection.prefix_chain();
            }
        }
        requests.tip = tree.active_tally();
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
            self.record(&sent.engine, prior, parent, answer, Vec::new());
        }
    }

    /// The active path's tally at its tip.
    pub(crate) fn tip(&self) -> Tally {
        self.tip
    }

    /// Sets the active path's tip tally directly (used when moving heads without re-scanning shed entries).
    pub(crate) fn set_tip(&mut self, tip: Tally) {
        self.tip = tip;
    }

    /// Moves the tip's tally over a path entry the run appended at the tip.
    pub(crate) fn advance(&mut self, entry: &Entry) {
        self.tip = self.tip.after(entry);
    }

    /// Records a request `engine` answered: its `prior`, the last path entry it sent (`parent`), the digest of its
    /// list plus its answer when the answer is on the path, and its prefix chain. The engine becomes the one of the
    /// session's last request.
    pub(crate) fn record(
        &mut self,
        engine: &EngineId,
        prior: Prior,
        parent: EntryId,
        answer: Option<PrefixDigest>,
        chain: Vec<PrefixDigest>,
    ) {
        let by = match self
            .engines
            .extract_if(.., |by| by.engine == *engine)
            .next()
        {
            Some(mut by) => {
                by.served.push(prior, parent, answer, chain);
                by
            }
            None => ByEngine {
                engine: engine.clone(),
                served: Served::first(prior, parent, answer, chain),
            },
        };
        self.engines.push(by);
    }

    /// What `engine` holds, as these requests know it: the ones it answered, oldest first, and the last one's place.
    pub(crate) fn cached(&self, engine: &EngineId) -> Cached {
        Cached::new(engine.clone(), self.by(engine).map(|by| by.served.clone()))
    }

    /// The requests `engine` answered, when it answered any.
    fn by(&self, engine: &EngineId) -> Option<&ByEngine> {
        self.engines.iter().find(|by| by.engine == *engine)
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
        let (sent, held) = match self.by(engine) {
            None => (&[][..], Held::NoLast),
            Some(by) => (by.served.sent(), Held::of(n, by.served.last())),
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
    /// The engine answered no request of this session: there is no L.
    NoLast,
    /// L's list could not be read again (a damaged journal): no request qualifies.
    Unreadable,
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
    /// L's list's cached prefix chain, captured when L was sent or loaded (works in O(1) even after L's path is shed).
    Chain {
        /// `d₀`..=`L.digest`.
        chain: &'a [PrefixDigest],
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
}

impl<'a> Held<'a> {
    /// L's list for N: N's own chain when it holds L's list, else L's cached chain, else L's path projected again.
    pub(crate) fn of(n: &ThisRequest<'a>, last: &'a Last) -> Self {
        let Prior {
            digest, messages, ..
        } = last.prior;
        if Chain::digest_at(n.projection, messages) == Some(digest) {
            return Self::InRequest {
                projection: n.projection,
                len: messages,
                answer: last.answer,
            };
        }
        if let Ok(at) = usize::try_from(messages)
            && last.chain.get(at) == Some(&digest)
        {
            return Self::Chain {
                chain: &last.chain,
                len: messages,
                answer: last.answer,
            };
        }
        let projection = n
            .tree
            .path_to(last.parent)
            .and_then(|path| Projection::open(path, n.tree.images()).ok())
            .filter(|projection| Chain::digest_at(projection, messages) == Some(digest));
        match projection {
            Some(projection) => Self::Projected {
                projection: Box::new(projection),
                len: messages,
                answer: last.answer,
            },
            None => Self::Unreadable,
        }
    }

    /// As [`Held::of`], with L's path already projected by the caller (`path`, the projection of the path to L's
    /// last entry): no projection is made here, so pricing many N re-reads L's path once in all.
    pub(crate) fn given(n: &ThisRequest<'a>, last: &'a Last, path: &'a Projection) -> Self {
        let Prior {
            digest, messages, ..
        } = last.prior;
        if Chain::digest_at(n.projection, messages) == Some(digest) {
            return Self::InRequest {
                projection: n.projection,
                len: messages,
                answer: last.answer,
            };
        }
        if let Ok(at) = usize::try_from(messages)
            && last.chain.get(at) == Some(&digest)
        {
            return Self::Chain {
                chain: &last.chain,
                len: messages,
                answer: last.answer,
            };
        }
        if Chain::digest_at(path, messages) == Some(digest) {
            return Self::Given {
                projection: path,
                len: messages,
                answer: last.answer,
            };
        }
        Self::Unreadable
    }
}

impl Chain for Held<'_> {
    fn digest_at(&self, at: u32) -> Option<PrefixDigest> {
        if let Self::Chain { chain, len, answer } = self {
            return if at <= *len {
                usize::try_from(at)
                    .ok()
                    .and_then(|idx| chain.get(idx).copied())
            } else if Some(at) == len.checked_add(1) {
                *answer
            } else {
                None
            };
        }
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
            Self::Chain { .. } | Self::NoLast | Self::Unreadable => return None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ModelName;
    use crate::ids::{Ids, SeqIds};
    use crate::units::Tokens;

    impl Requests {
        fn last_engine(&self) -> Option<&EngineId> {
            self.engines.last().map(|by| &by.engine)
        }
    }

    fn engine(model: &str) -> EngineId {
        EngineId {
            backend: "backend".to_owned(),
            served_model: ModelName::new(model),
            fingerprint: "fingerprint".to_owned(),
        }
    }

    /// A request of `messages` messages whose digest is `n` repeated.
    fn prior(n: u8, messages: u32) -> Prior {
        Prior {
            digest: digest(n),
            messages,
            prompt: Some(Tokens::new(u64::from(messages))),
            reasoning_after_user: false,
            users: 1,
        }
    }

    fn digest(n: u8) -> PrefixDigest {
        PrefixDigest::from_bytes([n; 32])
    }

    #[test]
    fn a_session_that_sent_nothing_has_no_last_engine_and_no_engine_holds_anything() {
        let requests = Requests::default();
        assert_eq!(requests.last_engine(), None, "no request, no engine");
        assert_eq!(
            requests.cached(&engine("a")).requests(),
            0,
            "an engine that answered nothing holds no request"
        );
    }

    #[test]
    fn the_engine_that_answered_last_is_the_last_engine_whatever_order_each_first_answered_in() {
        let ids = SeqIds::new();
        let mut requests = Requests::default();
        let steps = [("a", 1), ("b", 2), ("b", 3), ("a", 4), ("c", 5)];
        for (model, n) in steps {
            requests.record(
                &engine(model),
                prior(n, u32::from(n)),
                ids.entry(),
                None,
                Vec::new(),
            );
            assert_eq!(
                requests.last_engine(),
                Some(&engine(model)),
                "after request {n} the last engine is {model}, whichever answered first"
            );
        }
        for (model, count) in [("a", 2), ("b", 2), ("c", 1), ("d", 0)] {
            assert_eq!(
                requests.cached(&engine(model)).requests(),
                count,
                "{model} answered {count} request(s)"
            );
        }
    }

    #[test]
    fn l_is_the_engines_last_answered_request_and_the_one_its_list_ends_in() {
        let ids = SeqIds::new();
        let (first_parent, last_parent) = (ids.entry(), ids.entry());
        let mut requests = Requests::default();
        requests.record(
            &engine("a"),
            prior(1, 2),
            first_parent,
            Some(digest(11)),
            Vec::new(),
        );
        requests.record(
            &engine("b"),
            prior(7, 2),
            ids.entry(),
            Some(digest(17)),
            Vec::new(),
        );
        requests.record(&engine("a"), prior(2, 4), last_parent, None, Vec::new());
        let by = requests.by(&engine("a")).unwrap();
        assert_eq!(
            by.served.sent(),
            [prior(1, 2), prior(2, 4)],
            "its requests, oldest first, and none of the other engine's"
        );
        assert_eq!(
            by.served.last(),
            &Last {
                prior: prior(2, 4),
                parent: last_parent,
                answer: None,
                chain: Vec::new(),
            },
            "L is the second request, with its own entry and its own answer, not the first's"
        );
        assert_eq!(
            by.served.sent().last(),
            Some(&by.served.last().prior),
            "the last of the requests is L's own record"
        );
    }
}
