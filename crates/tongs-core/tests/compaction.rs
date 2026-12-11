#![cfg(test)]
//! Where a compaction cuts (design §8), over generated histories: turns with rounds of calls, user runs that merge,
//! notes between turns, headers that are not compactions, a turn left unfinished, and compactions made by the cut
//! itself (so later cuts count from a floor).
//!
//! Each history is checked against rules written here independently of the code under test:
//!
//! - the cut falls before the last turn start at or after the floor, and not at all when fewer than two start there;
//! - no call is parted from its result by the cut (the pair-not-split rule);
//! - the history with the compaction header projects, sends the summary and what is at or after the cut and nothing
//!   before it, and cuts nothing more right after;
//! - the turns a header covers are the ones the cut counted.

mod common;

use std::sync::Arc;

use common::{PathBuilder, assistant, header, tool, user};
use proptest::prelude::*;
use tongs_core::compaction::{covered, cut, marked};
use tongs_core::engine::ModelName;
use tongs_core::entry::{
    Compaction, Entry, EntryBody, Folder, HeaderEntry, Kind, Origin, UserEntry, Why,
};
use tongs_core::outcome::{Reused, Usage};
use tongs_core::projection::Projection;
use tongs_core::wire::{RequestFields, WireProfile};

/// One part of a generated history.
#[derive(Clone, Debug)]
enum Part {
    /// A turn: a typed message, then a round of calls with their results for each count in `rounds`, then the answer
    /// that ends it (when `finished`); `merged` adds an attachment entry right after the message, which continues the
    /// user run and so opens no turn of its own.
    Turn {
        rounds: Vec<usize>,
        finished: bool,
        merged: bool,
    },
    /// A note between turns: a `user` entry that opens no turn.
    Note,
    /// A header that is not a compaction.
    Break,
    /// A compaction made by the cut, when it finds one.
    Compact,
}

fn part() -> impl Strategy<Value = Part> {
    prop_oneof![
        6 => (prop::collection::vec(1..3usize, 0..3), prop::bool::weighted(0.85), any::<bool>())
            .prop_map(|(rounds, finished, merged)| Part::Turn { rounds, finished, merged }),
        2 => Just(Part::Note),
        1 => Just(Part::Break),
        2 => Just(Part::Compact),
    ]
}

fn header_why(system: &str, why: Why) -> EntryBody {
    EntryBody::Header(HeaderEntry {
        system: system.into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why,
        folder: Folder::Unrecorded,
    })
}

fn user_from(text: &str, origin: Origin) -> EntryBody {
    EntryBody::User(UserEntry {
        text: text.into(),
        origin,
    })
}

/// The system text the path's last header has, which a compaction header keeps as it is.
fn system_of(path: &[Arc<Entry>]) -> String {
    path.iter()
        .rev()
        .find_map(|entry| match &entry.body {
            EntryBody::Header(header) => Some(header.system.clone()),
            EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_) => None,
        })
        .unwrap_or_default()
}

/// The compaction header of `path` whose kept turn starts at entry `tail_start`, labelled `<sN>`.
fn compaction(path: &[Arc<Entry>], n: usize, tail_start: tongs_core::ids::EntryId) -> EntryBody {
    header_why(
        &system_of(path),
        Why::Compaction(Compaction {
            summary: marked(&format!("<s{n}>")),
            tail_start,
            instruction: "Summarise.".into(),
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
        }),
    )
}

/// The path the parts make, root first, and the builder that made it (so an entry can be added after it). Every text is
/// a unique label `<kN>`, so a request's bytes say which entries it sends.
fn build(parts: &[Part]) -> (Vec<Arc<Entry>>, PathBuilder) {
    let mut p = PathBuilder::new();
    let mut path = vec![Arc::new(p.path(header("S")))];
    for (n, part) in parts.iter().enumerate() {
        match part {
            Part::Turn {
                rounds,
                finished,
                merged,
            } => {
                path.push(Arc::new(p.path(user(&format!("<u{n}>")))));
                if *merged {
                    path.push(Arc::new(
                        p.path(user_from(&format!("<m{n}>"), Origin::Attachment)),
                    ));
                }
                for (round, calls) in rounds.iter().enumerate() {
                    let ids: Vec<String> =
                        (0..*calls).map(|k| format!("c{n}_{round}_{k}")).collect();
                    let names: Vec<&str> = ids.iter().map(String::as_str).collect();
                    path.push(Arc::new(
                        p.path(assistant(&format!("<r{n}_{round}>"), &names)),
                    ));
                    for id in &ids {
                        path.push(Arc::new(p.path(tool(id, &format!("<t{id}>")))));
                    }
                }
                if *finished {
                    path.push(Arc::new(p.path(assistant(&format!("<a{n}>"), &[]))));
                }
            }
            Part::Note => path.push(Arc::new(
                p.path(user_from(&format!("<n{n}>"), Origin::Note)),
            )),
            Part::Break => {
                let system = format!("S{n}");
                path.push(Arc::new(p.path(header_why(&system, Why::System))));
            }
            Part::Compact => {
                if let Some(found) = cut(&path) {
                    let body = compaction(&path, n, found.tail_start);
                    path.push(Arc::new(p.path(body)));
                }
            }
        }
    }
    (path, p)
}

/// The index the projection starts from, by the rule written out: the last compaction header's `tail_start`, else 0.
fn floor(path: &[Arc<Entry>]) -> usize {
    path.iter()
        .rev()
        .find_map(|entry| match &entry.body {
            EntryBody::Header(header) => match &header.why {
                Why::Compaction(c) => path.iter().position(|e| e.id == c.tail_start),
                Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
            },
            EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_) => None,
        })
        .unwrap_or(0)
}

/// The indexes from `from` on where a turn starts, by the rule written out: a `user` entry that is not a note and does
/// not follow another `user` entry.
fn starts(path: &[Arc<Entry>], from: usize) -> Vec<usize> {
    (from..path.len())
        .filter(|&at| match &path[at].body {
            EntryBody::User(u) => {
                u.origin != Origin::Note && (at == 0 || path[at - 1].kind() != Kind::User)
            }
            EntryBody::Header(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_) => false,
        })
        .collect()
}

fn fields() -> RequestFields {
    RequestFields::model(ModelName::new("m"))
}

/// The labels (`<…>`) a request's body holds, in order.
fn labels(body: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else {
            break;
        };
        found.push(rest[open..=open + close].to_owned());
        rest = &rest[open + close + 1..];
    }
    found
}

/// The label an entry's text carries, when it has one the request sends.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the three kinds that carry labels and passes over the rest"
)]
fn label_of(entry: &Entry) -> Option<String> {
    match &entry.body {
        EntryBody::User(u) => Some(u.text.clone()),
        EntryBody::Assistant(a) => Some(a.answer.text.clone()),
        EntryBody::Tool(_) => {
            let calls = path_call(entry)?;
            Some(format!("<t{calls}>"))
        }
        _ => None,
    }
}

/// The call id a `tool` entry answers.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind that answers a call"
)]
fn path_call(entry: &Entry) -> Option<String> {
    match &entry.body {
        EntryBody::Tool(t) => Some(t.call.as_str().to_owned()),
        _ => None,
    }
}

proptest! {
    // No failure file: a failing case shrinks and prints; the tree stays as checked out.
    #![proptest_config(ProptestConfig { cases: 512, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn the_cut_falls_before_the_last_turn_at_or_after_the_floor(parts in prop::collection::vec(part(), 0..14)) {
        let (path, _) = build(&parts);
        let from = floor(&path);
        let turns = starts(&path, from);
        match cut(&path) {
            None => prop_assert!(
                turns.len() < 2,
                "no cut, yet {} turns start at or after the floor {from}", turns.len()
            ),
            Some(found) => {
                let (&last, earlier) = turns.split_last().expect("a cut needs turns");
                prop_assert!(!earlier.is_empty(), "a cut keeps the last turn and summarizes one earlier at least");
                prop_assert_eq!(found.tail_start, path[last].id, "the kept turn is the last one");
                prop_assert_eq!(found.summarized as usize, earlier.len(), "the turns before it, from the floor");
                let kept = &path[last];
                prop_assert_eq!(kept.kind(), Kind::User, "the cut falls before a user entry");
            }
        }
    }

    #[test]
    fn no_call_is_parted_from_its_result_by_the_cut(parts in prop::collection::vec(part(), 0..14)) {
        let (path, _) = build(&parts);
        let Some(found) = cut(&path) else { return Ok(()); };
        let at = path.iter().position(|e| e.id == found.tail_start).expect("the cut is on the path");
        for (i, entry) in path.iter().enumerate() {
            let EntryBody::Assistant(a) = &entry.body else { continue };
            for call in &a.answer.calls {
                let result = path.iter().position(|e| path_call(e).as_deref() == Some(call.id.as_str()));
                // A turn left unfinished has its results (the generator writes every call's), so each call has one.
                let result = result.expect("every generated call has a result entry");
                prop_assert!(result > i, "a result follows its call");
                prop_assert_eq!(
                    i < at, result < at,
                    "call {} at {} and its result at {} fall on one side of the cut at {}", call.id.as_str(), i, result, at
                );
            }
        }
    }

    #[test]
    fn the_header_projects_sends_the_summary_and_the_kept_turn_on_and_nothing_before_it(parts in prop::collection::vec(part(), 0..14)) {
        let (mut path, mut p) = build(&parts);
        let Some(found) = cut(&path) else { return Ok(()); };
        let at = path.iter().position(|e| e.id == found.tail_start).expect("the cut is on the path");
        let before = path.clone();
        let body = compaction(&path, 999, found.tail_start);
        path.push(Arc::new(p.path(body)));
        let projection = Projection::new(path.clone()).expect("a path with its compaction projects");
        let body = String::from_utf8(projection.request(fields()).expect("it sends").body()).expect("utf-8");
        let sent = labels(&body);
        prop_assert!(sent.contains(&"<s999>".to_owned()), "the summary is sent: {sent:?}");
        // A compaction before this one is replaced by it: its summary is not sent.
        for entry in &before {
            if let EntryBody::Header(h) = &entry.body
                && let Why::Compaction(c) = &h.why
            {
                for old in labels(&c.summary) {
                    prop_assert!(!sent.contains(&old), "an earlier summary {old} is sent: {sent:?}");
                }
            }
        }
        for (i, entry) in before.iter().enumerate() {
            let Some(label) = label_of(entry) else { continue };
            prop_assert_eq!(
                sent.contains(&label), i >= at,
                "{} at {} (the cut is at {}): sent is {:?}", label, i, at, sent
            );
        }
        // Right after a compaction, the kept turn is all the projection sends: there is nothing more to compact.
        prop_assert_eq!(cut(&path), None);
        // And the header covers the turns the cut counted.
        prop_assert_eq!(covered(&path, path.len() - 1), Some(found.summarized));
    }
}
