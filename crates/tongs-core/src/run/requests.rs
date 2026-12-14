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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) users: u32,
    pub(crate) reasoning_after_user: bool,
    rule: ReasoningRule,
}

impl Tally {
    pub(crate) const fn from_parts(
        users: u32,
        reasoning_after_user: bool,
        rule: ReasoningRule,
    ) -> Self {
        Self {
            users,
            reasoning_after_user,
            rule,
        }
    }

    pub(crate) const fn rule(self) -> ReasoningRule {
        self.rule
    }

    pub(crate) fn after(self, entry: &Entry) -> Self {
        match &entry.body {
            EntryBody::Header(header) => Self {
                rule: header.wire.reasoning,
                ..self
            },
            EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_) => Self {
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
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_)
            | EntryBody::Policy(_) => self,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Last {
    prior: Prior,
    parent: EntryId,
    answer: Option<PrefixDigest>,
    chain: Vec<PrefixDigest>,
}

impl Last {
    pub(crate) const fn parent(&self) -> EntryId {
        self.parent
    }

    pub(crate) const fn prior(&self) -> Prior {
        self.prior
    }

    pub(crate) const fn answer(&self) -> Option<PrefixDigest> {
        self.answer
    }

    pub(crate) fn chain(&self) -> &[PrefixDigest] {
        &self.chain
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Served {
    sent: Vec<Prior>,
    last: Last,
}

impl Served {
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

    pub(crate) fn sent(&self) -> &[Prior] {
        &self.sent
    }

    pub(crate) const fn last(&self) -> &Last {
        &self.last
    }
}

#[derive(Debug)]
struct ByEngine {
    engine: EngineId,
    served: Served,
}

#[derive(Debug, Default)]
pub(crate) struct Requests {
    engines: Vec<ByEngine>,
    tip: Tally,
}

impl Requests {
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
                EntryBody::Empty(empty) => {
                    let prompt = reported(empty.usage.reused);
                    requests.record_sent(&empty.request, prompt, before, entry, None);
                }
                EntryBody::Header(_)
                | EntryBody::User(_)
                | EntryBody::Command(_)
                | EntryBody::Note(_)
                | EntryBody::Hook(_)
                | EntryBody::Cut(_)
                | EntryBody::Tool(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Engine(_)
                | EntryBody::Inbox(_)
                | EntryBody::Todo(_)
                | EntryBody::HookEffect(_)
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

    pub(crate) fn tip(&self) -> Tally {
        self.tip
    }

    pub(crate) fn set_tip(&mut self, tip: Tally) {
        self.tip = tip;
    }

    pub(crate) fn advance(&mut self, entry: &Entry) {
        self.tip = self.tip.after(entry);
    }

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

    pub(crate) fn cached(&self, engine: &EngineId) -> Cached {
        Cached::new(engine.clone(), self.by(engine).map(|by| by.served.clone()))
    }

    fn by(&self, engine: &EngineId) -> Option<&ByEngine> {
        self.engines.iter().find(|by| by.engine == *engine)
    }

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

pub(crate) struct ThisRequest<'a> {
    pub(crate) projection: &'a Projection,
    pub(crate) messages: u32,
    pub(crate) tree: &'a Tree,
}

pub(crate) const fn reported(reused: Reused) -> Option<crate::units::Tokens> {
    match reused {
        Reused::Reported { prompt, .. } => Some(prompt),
        Reused::NotReported => None,
    }
}

pub(crate) enum Held<'a> {
    NoLast,
    Unreadable,
    InRequest {
        projection: &'a Projection,
        len: u32,
        answer: Option<PrefixDigest>,
    },
    Projected {
        projection: Box<Projection>,
        len: u32,
        answer: Option<PrefixDigest>,
    },
    Chain {
        chain: &'a [PrefixDigest],
        len: u32,
        answer: Option<PrefixDigest>,
    },
}

impl<'a> Held<'a> {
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
