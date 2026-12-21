use std::collections::HashMap;

use super::price::Cached;
use crate::digest::PrefixDigest;
use crate::engine::EngineId;
use crate::entry::{Entry, EntryBody, Sent};
use crate::facts::EngineFacts;
use crate::ids::EntryId;
use crate::outcome::{
    self, CacheBreak, Chain, PrevSent, Prior, Reused, SentShape, Series, Verdict,
};
use crate::projection::Projection;
use crate::tree::Tree;
use crate::wire::{ReasoningRule, RequestFields, WireMessage};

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
    anchor: EntryId,
    answer: Option<PrefixDigest>,
    shape: Option<SentShape>,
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

    pub(crate) const fn shape(&self) -> Option<&SentShape> {
        self.shape.as_ref()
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
        anchor: EntryId,
        answer: Option<PrefixDigest>,
        shape: Option<SentShape>,
    ) -> Self {
        Self {
            sent: vec![prior],
            last: Last {
                prior,
                parent,
                anchor,
                answer,
                shape,
            },
        }
    }

    fn push(
        &mut self,
        prior: Prior,
        parent: EntryId,
        anchor: EntryId,
        answer: Option<PrefixDigest>,
        shape: Option<SentShape>,
    ) {
        self.sent.push(prior);
        self.last = Last {
            prior,
            parent,
            anchor,
            answer,
            shape,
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
        let mut last_fields: Vec<(&EngineId, &RequestFields)> = Vec::new();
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
                    requests.record_sent(
                        &assistant.request,
                        prompt,
                        before,
                        entry,
                        Some(answer),
                        &mut last_fields,
                    );
                }
                EntryBody::Partial(partial) => {
                    requests.record_sent(
                        &partial.request,
                        None,
                        before,
                        entry,
                        None,
                        &mut last_fields,
                    );
                }
                EntryBody::Refused(refused) => {
                    requests.record_sent(
                        &refused.request,
                        None,
                        before,
                        entry,
                        None,
                        &mut last_fields,
                    );
                }
                EntryBody::Empty(empty) => {
                    let prompt = reported(empty.usage.reused);
                    requests.record_sent(
                        &empty.request,
                        prompt,
                        before,
                        entry,
                        None,
                        &mut last_fields,
                    );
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
            if let Some((_, fields)) = last_fields.iter().find(|(engine, _)| **engine == by.engine)
                && let Some(projection) = tree
                    .path_to(last.parent)
                    .and_then(|path| Projection::open(path, tree.images()).ok())
                    .filter(|projection| {
                        Chain::digest_at(projection, last.prior.messages) == Some(last.prior.digest)
                    })
            {
                last.shape = projection.sent_shape_from_fields(fields);
            }
        }
        requests.tip = tree.active_tally();
        requests
    }

    fn record_sent<'a>(
        &mut self,
        sent: &'a Sent,
        prompt: Option<crate::units::Tokens>,
        before: Tally,
        entry: &Entry,
        answer: Option<PrefixDigest>,
        last_fields: &mut Vec<(&'a EngineId, &'a RequestFields)>,
    ) {
        let prior = Prior {
            digest: sent.digest,
            messages: sent.messages,
            prompt,
            reasoning_after_user: before.reasoning_after_user,
            users: before.users,
        };
        if let Some(parent) = entry.parent {
            let anchor = if entry.kind().class() == crate::entry::Class::Path {
                entry.id
            } else {
                parent
            };
            if let Some((_, slot)) = last_fields
                .iter_mut()
                .find(|(engine, _)| **engine == sent.engine)
            {
                *slot = &sent.fields;
            } else {
                last_fields.push((&sent.engine, &sent.fields));
            }
            self.record(&sent.engine, prior, parent, anchor, answer, None);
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
        anchor: EntryId,
        answer: Option<PrefixDigest>,
        shape: Option<SentShape>,
    ) {
        let by = match self
            .engines
            .extract_if(.., |by| by.engine == *engine)
            .next()
        {
            Some(mut by) => {
                by.served.push(prior, parent, anchor, answer, shape);
                by
            }
            None => ByEngine {
                engine: engine.clone(),
                served: Served::first(prior, parent, anchor, answer, shape),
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

    #[inline(never)]
    pub(crate) fn diagnose(
        &self,
        n: &ThisRequest<'_>,
        curr: &SentShape,
        engine: &EngineId,
        facts: &EngineFacts,
        reported: (&Verdict, Reused),
    ) -> Option<CacheBreak> {
        let by = self.by(engine)?;
        let last = by.served.last();
        let prev_shape = last.shape()?;
        let curr_tip = n.projection.tip();
        let branched = n.tree.path_depth(curr_tip, last.anchor).is_none();
        let prev = PrevSent {
            shape: prev_shape,
            prior: last.prior,
            answer: last.answer,
            branched,
        };
        let (verdict, reused) = reported;
        outcome::diagnose(Some(prev), curr, facts, verdict, reused, by.served.sent())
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
    Shape {
        shape: &'a SentShape,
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
        if let Some(shape) = &last.shape
            && shape.digest_at(messages) == Some(digest)
        {
            return Self::Shape {
                shape,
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
        if let Self::Shape { shape, len, answer } = self {
            return if at <= *len {
                shape.digest_at(at)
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
            Self::Shape { .. } | Self::NoLast | Self::Unreadable => return None,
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
            let parent = ids.entry();
            requests.record(
                &engine(model),
                prior(n, u32::from(n)),
                parent,
                parent,
                None,
                None,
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
            first_parent,
            Some(digest(11)),
            None,
        );
        let b_parent = ids.entry();
        requests.record(
            &engine("b"),
            prior(7, 2),
            b_parent,
            b_parent,
            Some(digest(17)),
            None,
        );
        requests.record(
            &engine("a"),
            prior(2, 4),
            last_parent,
            last_parent,
            None,
            None,
        );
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
                anchor: last_parent,
                answer: None,
                shape: None,
            },
            "L is the second request, with its own entry and its own answer, not the first's"
        );
        assert_eq!(
            by.served.sent().last(),
            Some(&by.served.last().prior),
            "the last of the requests is L's own record"
        );
    }

    #[test]
    fn from_tree_replays_a_0_1_6_journal_and_stays_silent_when_the_digest_check_fails() {
        use std::sync::Arc;

        use crate::facts::EngineFacts;
        use crate::outcome::Reused;

        let header = Entry::from_line(
            br#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1765000000000,"kind":"header","system":"You are terse.","wire":{"version":1,"reasoning":"send"},"why":"start"}"#,
            1,
        )
        .unwrap();
        let user = Entry::from_line(
            br#"{"v":1,"id":"00000000000000000000000000000002","parent":"00000000000000000000000000000001","at":1765000000001,"kind":"user","text":"hello","origin":"typed"}"#,
            2,
        )
        .unwrap();
        let user_id = user.id;
        let mut tree = Tree::new(Arc::new(header)).unwrap();
        tree.push(Arc::new(user)).unwrap();
        let path = tree.path_to(user_id).unwrap();
        let proj = Projection::open(path, tree.images()).unwrap();
        let real_digest = Chain::digest_at(&proj, 2).unwrap();

        let make_assistant = |digest_hex: &str| -> Entry {
            let line = format!(
                r#"{{"v":1,"id":"00000000000000000000000000000003","parent":"00000000000000000000000000000002","at":1765000000002,"kind":"assistant","answer":{{"text":"Hi.","reasoning":"","calls":[],"finish":"stop"}},"request":{{"digest":"{digest_hex}","messages":2,"engine":{{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"}},"fields":{{"model":"qwen"}}}},"usage":{{"prompt":20,"cached":0,"completion":2}},"verdict":"no_floor"}}"#
            );
            Entry::from_line(line.as_bytes(), 3).unwrap()
        };
        let eng = EngineId {
            backend: "bloomery-cuda".to_owned(),
            served_model: ModelName::new("qwen"),
            fingerprint: "unknown".to_owned(),
        };

        let mut matching = tree.clone();
        matching
            .push(Arc::new(make_assistant(&real_digest.to_string())))
            .unwrap();
        let reqs_ok = Requests::from_tree(&matching);
        let shape = reqs_ok
            .by(&eng)
            .and_then(|by| by.served.last().shape())
            .expect("matching 0.1.6 journal reconstructs last.shape");
        assert_eq!(
            shape.items.len(),
            2,
            "reconstructed shape holds system + user"
        );

        let mut stale = tree;
        stale
            .push(Arc::new(make_assistant(
                "abababababababababababababababababababababababababababababababab",
            )))
            .unwrap();
        let reqs_stale = Requests::from_tree(&stale);
        assert!(
            reqs_stale
                .by(&eng)
                .and_then(|by| by.served.last().shape())
                .is_none(),
            "stale 0.1.6 digest leaves last.shape as None instead of guessing"
        );
        let curr_fields = RequestFields::model(ModelName::new("qwen"));
        let curr_shape = proj.sent_shape_from_fields(&curr_fields).unwrap();
        let this_req = ThisRequest {
            projection: &proj,
            messages: 2,
            tree: &stale,
        };
        let missed = crate::outcome::Verdict::Missed {
            floor: Tokens::new(19),
            cached: Tokens::new(0),
        };
        assert_eq!(
            reqs_stale.diagnose(
                &this_req,
                &curr_shape,
                &eng,
                &EngineFacts::default(),
                (
                    &missed,
                    Reused::Reported {
                        prompt: Tokens::new(20),
                        cached: Tokens::new(0),
                    },
                ),
            ),
            None,
            "diagnose stays silent when from_tree rejected a mismatched old digest"
        );
    }
}
