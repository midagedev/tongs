#![cfg(test)]
//! Where a compaction cuts (design §8), over generated histories: turns with rounds of calls, user runs that merge,
//! notes between turns, commands the person ran (`!cmd`), headers that are not compactions, turns left unfinished (in the middle, and at the end, where
//! the path stops in the person's message or in a tool result, as a run the engine refused as too long leaves it), and
//! compactions made by the cut itself (so later cuts count from a floor).
//!
//! Each history is checked against rules written here independently of the code under test:
//!
//! - the cut falls before the last turn start at or after the floor, and not at all when fewer than two start there;
//! - the kept turn is unfinished when the last entry that is not a header or a command is not an answer without calls;
//! - no call is parted from its result by the cut (the pair-not-split rule);
//! - the history with the compaction header projects, sends the summary and what is at or after the cut and nothing
//!   before it, and cuts nothing more right after;
//! - the summary request holds what the projection sends before the kept turn and the instruction, and no entry at or
//!   after the cut; its messages are a prefix of the messages of the request the whole path sends;
//! - the turns a header covers are the ones the cut counted, and it says whether the kept turn had its answer.

mod common;

use std::sync::Arc;

use common::{PathBuilder, assistant, header, tool, user};
use proptest::prelude::*;
use tongs_core::compaction::{Covered, END, INSTRUCTION, Kept, NoCut, covered, cut, marked};
use tongs_core::engine::ModelName;
use tongs_core::entry::{
    CommandEnd, CommandEntry, Compaction, Entry, EntryBody, Folder, HeaderEntry, Kind, NoteEntry,
    NoteKind, Origin, UserEntry, Why,
};
use tongs_core::outcome::{Reused, Usage};
use tongs_core::projection::Projection;
use tongs_core::wire::{RequestFields, WireProfile};

/// One part of a generated history.
#[derive(Clone, Debug)]
enum Part {
    /// A turn: a typed message, then a round of calls with their results for each count in `rounds`, then the answer
    /// that ends it (when `finished`); `merged` adds an attachment entry right after the message, which continues the
    /// user run and so opens no turn of its own; `noted` is how many notes the host wrote before the message (a place,
    /// an unattended or an attended note), which belong to the turn the message opens.
    Turn {
        rounds: Vec<usize>,
        finished: bool,
        merged: bool,
        noted: u8,
    },
    /// A note between turns: a `user` entry that opens no turn.
    Note,
    /// A command the person ran between turns: a `command` entry, which opens no turn and is read with the user text
    /// that follows it.
    Command,
    /// A header that is not a compaction.
    Break,
    /// A compaction made by the cut, when it finds one.
    Compact,
}

/// A history: parts, and half the time an unfinished turn at the end (the person's message alone when it has no rounds,
/// else a tool result last), which is the path a refused or stopped run leaves.
fn history() -> impl Strategy<Value = Vec<Part>> {
    (
        prop::collection::vec(part(), 0..14),
        prop::option::of((
            prop::collection::vec(1..3usize, 0..3),
            any::<bool>(),
            0..3u8,
        )),
    )
        .prop_map(|(mut parts, tail)| {
            if let Some((rounds, merged, noted)) = tail {
                parts.push(Part::Turn {
                    rounds,
                    finished: false,
                    merged,
                    noted,
                });
            }
            parts
        })
}

fn part() -> impl Strategy<Value = Part> {
    prop_oneof![
        6 => (prop::collection::vec(1..3usize, 0..3), prop::bool::weighted(0.85), any::<bool>(), 0..3u8)
            .prop_map(|(rounds, finished, merged, noted)| Part::Turn { rounds, finished, merged, noted }),
        2 => Just(Part::Note),
        2 => Just(Part::Command),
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
        image: None,
    })
}

/// The system text the path's last header has, which a compaction header keeps as it is.
fn system_of(path: &[Arc<Entry>]) -> String {
    path.iter()
        .rev()
        .find_map(|entry| match &entry.body {
            EntryBody::Header(header) => Some(header.system.clone()),
            EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Cut(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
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
                noted,
            } => {
                for k in 0..*noted {
                    let kind = if k == 0 {
                        NoteKind::Unattended
                    } else {
                        NoteKind::Attended
                    };
                    path.push(Arc::new(p.path(EntryBody::Note(NoteEntry::of(
                        kind,
                        format!("<p{n}_{k}>"),
                    )))));
                }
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
            Part::Command => path.push(Arc::new(p.path(EntryBody::Command(CommandEntry {
                command: format!("<x{n}>"),
                ended: CommandEnd::Exited { code: 0 },
                output: String::new(),
            })))),
            Part::Break => {
                let system = format!("S{n}");
                path.push(Arc::new(p.path(header_why(&system, Why::System))));
            }
            Part::Compact => {
                if let Ok(found) = cut(&path) {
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
            | EntryBody::Command(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Cut(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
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
            | EntryBody::Policy(_) => None,
        })
        .unwrap_or(0)
}

/// The indexes from `from` on where a turn starts, by the rule written out: a `user` entry that is not a note and does
/// not follow another `user` entry, or the first of the notes the host wrote just before it (a place, an unattended or
/// an attended note: not a `limit` note, which is written in the middle of a turn).
fn starts(path: &[Arc<Entry>], from: usize) -> Vec<usize> {
    let prefix_note =
        |at: usize| matches!(&path[at].body, EntryBody::Note(n) if n.note != NoteKind::Limit);
    (from..path.len())
        .filter_map(|at| match &path[at].body {
            EntryBody::User(u) => {
                let opens =
                    u.origin != Origin::Note && (at == 0 || path[at - 1].kind() != Kind::User);
                opens.then(|| {
                    let mut start = at;
                    while start > from && prefix_note(start - 1) {
                        start -= 1;
                    }
                    start
                })
            }
            EntryBody::Header(_)
            | EntryBody::Command(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Cut(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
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
            | EntryBody::Policy(_) => None,
        })
        .collect()
}

/// What the last turn is, by the rule written out: the last entry that is neither a header nor a command the person ran,
/// an answer without calls ending it. `None` for a path of those alone.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test names the one kind that ends a turn and passes over the rest"
)]
fn kept_by_rule(path: &[Arc<Entry>]) -> Option<Kept> {
    let last = path
        .iter()
        .rev()
        .find(|entry| !matches!(entry.kind(), Kind::Header | Kind::Command))?;
    Some(match &last.body {
        EntryBody::Assistant(a) if a.answer.calls.is_empty() => Kept::Answered,
        _ => Kept::Unfinished,
    })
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
        EntryBody::Note(n) => Some(n.text.clone()),
        EntryBody::Command(c) => Some(c.command.clone()),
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

/// How many cases each property runs: 512, or what `PROPTEST_CASES` says when that is more. (A struct literal's `cases`
/// beats the variable, which proptest reads into its own default config, so the default is the one place read here and
/// this test reads no environment itself, R18: a longer sitting looks for another shape.)
fn cases() -> u32 {
    ProptestConfig::default().cases.max(512)
}

proptest! {
    // No failure file: a failing case shrinks and prints; the tree stays as checked out.
    // `max_global_rejects` follows the case count: a case a `prop_assume!` drops counts against it (a few in a hundred here),
    // and its default of 1024 would end a long sitting by name before it ran its cases.
    #![proptest_config(ProptestConfig { cases: cases(), max_global_rejects: cases().saturating_mul(4).max(1024), failure_persistence: None, ..ProptestConfig::default() })]

    // RE-PIN 2026-12-11: the cut falls before the last turn, or before the earlier turn that holds the first
    // result after the last answer: a result no answered request held is not put in the summary request. Derived: the
    // engine refused a tool loop as too long, and the message sent after it was a turn of its own, so the old cut left the
    // refused loop in the summary request (`summary_too_long` with `/compact` advised). FAIL-first: with the old cut, the
    // case "a loop whose result is unread, then a message" shrank to `cut` summarizing three turns, not two (see
    // `a_message_sent_after_a_refused_tool_loop_is_refused_too_and_the_compaction_still_works` in `tests/run_api`).
    #[test]
    fn the_cut_falls_before_the_last_turn_or_the_turn_holding_an_unread_result_at_or_after_the_floor(parts in history()) {
        let (path, _) = build(&parts);
        let from = floor(&path);
        let turns = starts(&path, from);
        let kept = kept_by_rule(&path);
        // The oracle: the first tool result after the last answer at or after the floor, and the turn it is in.
        let unread = path
            .iter()
            .rposition(|e| matches!(e.body, EntryBody::Assistant(_)))
            .filter(|&answer| answer >= from)
            .and_then(|answer| (answer + 1..path.len()).find(|&at| matches!(path[at].body, EntryBody::Tool(_))));
        let last_turn = turns.len().saturating_sub(1);
        let kept_turn = unread.map_or(last_turn, |unread| {
            turns.iter().rposition(|&start| start <= unread).unwrap_or(0).min(last_turn)
        });
        match cut(&path) {
            Err(why) => {
                prop_assert!(
                    turns.is_empty() || kept_turn == 0,
                    "no cut, yet {} turns start at or after the floor {from} and the kept one is the {}th", turns.len(), kept_turn
                );
                // An unfinished turn with nothing before it is its own case; no turn, or one that has its answer, is a
                // short history.
                let alone_unfinished = !turns.is_empty() && kept == Some(Kept::Unfinished);
                prop_assert_eq!(
                    why,
                    if alone_unfinished { NoCut::AloneUnfinished } else { NoCut::Short },
                    "{} turn(s) from the floor, the last one {:?}", turns.len(), kept
                );
            }
            Ok(found) => {
                prop_assert!(kept_turn > 0, "a cut keeps the kept turn and summarizes one earlier at least");
                prop_assert_eq!(found.tail_start, path[turns[kept_turn]].id, "the kept turn is the last, or the one with the unread result");
                prop_assert_eq!(found.summarized as usize, kept_turn, "the turns before it, from the floor");
                prop_assert_eq!(Some(found.kept), kept, "the kept turn is finished when its last entry is an answer without calls");
                // RE-PIN 2026-12-12: the cut falls before a user entry, or before the notes the host wrote for it
                // (a place, an unattended or an attended note belongs to the turn its prompt opens): the first entry
                // from there that is not a note is the user entry. Derived: a turn opens at the first of those notes,
                // so a cut keeps them with their prompt. FAIL-first: with the assertion as it was (`Kind::User`
                // alone) and a history of a turn with notes, `left: Note, right: User`.
                let prompt = path[turns[kept_turn]..].iter().find(|e| e.kind() != Kind::Note);
                prop_assert_eq!(prompt.map(|e| e.kind()), Some(Kind::User), "the cut falls before a user entry or the notes written for it");
            }
        }
    }

    #[test]
    fn no_call_is_parted_from_its_result_by_the_cut(parts in history()) {
        let (path, _) = build(&parts);
        let Ok(found) = cut(&path) else { return Ok(()); };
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
    fn the_header_projects_sends_the_summary_and_the_kept_turn_on_and_nothing_before_it(parts in history()) {
        let (mut path, mut p) = build(&parts);
        let Ok(found) = cut(&path) else { return Ok(()); };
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
        // Right after a compaction, the kept turn is all the projection sends: there is nothing more to compact. Whether
        // that turn is the unfinished one decides which reason.
        prop_assert_eq!(
            cut(&path),
            Err(if found.kept == Kept::Unfinished { NoCut::AloneUnfinished } else { NoCut::Short })
        );
        // And the header covers the turns the cut counted, and says whether the kept turn had its answer.
        prop_assert_eq!(
            covered(&path, path.len() - 1),
            Some(Covered { turns: found.summarized, kept: found.kept })
        );
    }

    // RE-PIN 2026-12-13: three changes, found with the history in `the_second_summary_request_of_the_shrunk_counterexample_is_the_first_summary_and_the_round_after_it`.
    // (1) The prefix check compares the request the summary asks with the request the whole path sends, message by message
    // (the old model projected `path[..at]`, which is the slice that lost the compaction after the cut, so it agreed with
    // the code it checked). (2) `prop_assume!` drops only a break after the cut, not a compaction: the old assumption
    // skipped every history of this shape (21 of 512 cases were rejected there). (3) The summary of the compaction the
    // floor came from must be sent: the loop over labels could not see a request that lost it together with what it
    // covers. Derived: design §3.4 (a compaction is the only thing that leaves history out) and §8 (the summary request is
    // a prefix of what the engine last read). FAIL-first: with the old `Cut::request` the property shrank to
    // `<u0> at 1 (the floor is 3, the cut 6): sent is ["<u0>", "<a0>", "<u1>", "<r1_0>", "<tc1_0_0>"]` (after 1245 passing
    // cases in one run, 505 in another); with the fix and a request that holds no summary text, to `the summary <s3> of
    // the compaction at the floor 3 is not sent: ["<u1>", "<r1_0>", "<tc1_0_0>"]` (after 8162 passing cases).
    #[test]
    fn the_summary_request_holds_what_comes_before_the_kept_turn_and_the_instruction(parts in history()) {
        let (path, _) = build(&parts);
        let Ok(found) = cut(&path) else { return Ok(()); };
        let at = path.iter().position(|e| e.id == found.tail_start).expect("the cut is on the path");
        let from = floor(&path);
        let request = found.request(&path, fields()).expect("the summary request is sendable");
        let body = String::from_utf8(request.body()).expect("utf-8");
        let sent = labels(&body);
        // Which entries the request holds, by the rule written out: those from the floor up to the cut, the summary of
        // the compaction the floor came from (when there is one) in place of what lies before the floor, and no entry
        // of the kept turn or after it.
        for (i, entry) in path.iter().enumerate() {
            let Some(label) = label_of(entry) else { continue };
            prop_assert_eq!(
                sent.contains(&label), (from..at).contains(&i),
                "{} at {} (the floor is {}, the cut {}): sent is {:?}", label, i, from, at, sent
            );
        }
        // The summary of the compaction the floor came from stands in place of what lies before the floor.
        let floor_came_from = path.iter().rev().find_map(|entry| {
            if let EntryBody::Header(h) = &entry.body
                && let Why::Compaction(c) = &h.why
            {
                Some(c)
            } else {
                None
            }
        });
        if let Some(c) = floor_came_from {
            for held in labels(&c.summary) {
                prop_assert!(sent.contains(&held), "the summary {held} of the compaction at the floor {from} is not sent: {sent:?}");
            }
        }
        // The instruction ends it, once, and nothing is sent after it.
        prop_assert_eq!(body.matches(INSTRUCTION).count(), 1, "the instruction is in the request once: {}", body);
        let after = &body[body.rfind(INSTRUCTION).expect("it is in the request")..];
        prop_assert!(labels(after).is_empty(), "no entry's text follows the instruction: {}", after);
        // The request is a prefix of what the engine last read: its messages but the last (the open user run and the
        // instruction) are the first messages of the request the whole path sends. Under the same header:
        // a break written after the cut (a changed system text or tool list) is not applied to the summary request, so a
        // path with one is not compared. A compaction written after the cut is part of what the engine read: the cut can
        // fall inside the span an earlier compaction kept, and the request then holds that summary.
        prop_assume!(path[at..].iter().all(|entry| {
            !matches!(&entry.body, EntryBody::Header(h) if !matches!(h.why, Why::Compaction(_)))
        }));
        let whole = Projection::new(path.clone()).expect("the path projects").request(fields()).expect("it sends");
        let whole = String::from_utf8(whole.body()).expect("utf-8");
        prop_assert!(prefix_fault(&body, &whole).is_none(), "{:?}", prefix_fault(&body, &whole));
    }
}

/// A request body as the wire has it: the fields beside the messages, and the messages.
fn wire_body(body: &str) -> (serde_json::Value, Vec<serde_json::Value>) {
    let mut parsed: serde_json::Value = serde_json::from_str(body).expect("a request body is JSON");
    let messages = parsed
        .as_object_mut()
        .and_then(|fields| fields.remove("messages"))
        .and_then(|messages| messages.as_array().cloned())
        .expect("a request body has messages");
    (parsed, messages)
}

/// What is wrong with `asked` as a prefix of what `whole` sends, when something is: the fields beside the messages are the
/// same, and every message of `asked` but the last (which holds the instruction) is a first message of `whole`, as the
/// JSON parses (key order is not compared; the wire function fixes it), which is what makes the summary request a hit on
/// an engine that reuses.
fn prefix_fault(asked: &str, whole: &str) -> Option<String> {
    let (asked_fields, asked) = wire_body(asked);
    let (whole_fields, whole) = wire_body(whole);
    if asked_fields != whole_fields {
        return Some(format!(
            "the fields differ: {asked_fields} and {whole_fields}"
        ));
    }
    let Some(closed) = asked.len().checked_sub(1) else {
        return Some("the request holds no message".to_owned());
    };
    (whole.get(..closed) != asked.get(..closed))
        .then(|| format!("the first {closed} messages differ: {asked:?} and {whole:?}"))
}

/// The second compaction of `path`, which a first one is in: its cut and the labels its summary request sends, in
/// order. The request is a prefix of what the whole path sends, and ends with the instruction, once.
fn second_summary_request(path: &[Arc<Entry>]) -> (tongs_core::compaction::Cut, Vec<String>) {
    let found = cut(path).expect("a second compaction has turns to summarize");
    let request = found
        .request(path, fields())
        .expect("the summary request is sendable");
    let body = String::from_utf8(request.body()).expect("utf-8");
    let whole = Projection::new(path.to_vec())
        .expect("the path projects")
        .request(fields())
        .expect("it sends");
    let whole = String::from_utf8(whole.body()).expect("utf-8");
    assert_eq!(
        prefix_fault(&body, &whole),
        None,
        "the summary request is a prefix of what the engine last read: {body}"
    );
    assert_eq!(
        body.matches(INSTRUCTION).count(),
        1,
        "the instruction, once: {body}"
    );
    assert!(
        labels(&body[body.rfind(INSTRUCTION).expect("it is in the request")..]).is_empty(),
        "nothing follows the instruction: {body}"
    );
    (found, labels(&body))
}

// 2026-12-13: found by the property above (one run in several, shrunk to the history below). A refused tool loop (`<u1>`
// with a call whose result no answer read) and a message after it (`<u2>`): the first compaction keeps both turns
// (design §8: the kept span starts at the turn that holds the first unread result), so a later cut can fall before
// `<u2>`, which is inside the first compaction's kept span, with that compaction's header after it. The summary request
// is the projection of what comes before the cut, which is the first summary and `<u1>`'s round (design §3.4: a
// compaction is the only thing that leaves history out); it sent `<u0>` and `<a0>` again, the turn the first summary
// stands for, and no summary.
#[test]
fn a_second_compaction_inside_the_first_ones_kept_turns_asks_about_the_first_summary_and_what_followed_it()
 {
    let mut p = PathBuilder::new();
    let mut path = vec![Arc::new(p.path(header("S")))];
    for body in [
        user("<u0>"),
        assistant("<a0>", &[]),
        user("<u1>"),
        assistant("<r1>", &["c1"]),
        tool("c1", "<tc1>"),
        user("<u2>"),
    ] {
        path.push(Arc::new(p.path(body)));
    }
    let first = cut(&path).expect("the history has a first cut");
    assert_eq!(
        (first.tail_start, first.summarized, first.kept),
        (path[3].id, 1, Kept::Unfinished),
        "the first cut keeps the turn with the unread result, and the message after it"
    );
    let body = compaction(&path, 1, first.tail_start);
    path.push(Arc::new(p.path(body)));
    path.push(Arc::new(p.path(assistant("<a2>", &[]))));

    let (second, sent) = second_summary_request(&path);
    assert_eq!(
        (second.tail_start, second.summarized, second.kept),
        (path[6].id, 1, Kept::Answered),
        "the second cut keeps `<u2>`'s turn and summarizes the one before it, from the first compaction's floor"
    );
    assert_eq!(
        sent,
        ["<s1>", "<u1>", "<r1>", "<tc1>"],
        "the first summary stands for `<u0>` and `<a0>`; the round of `<u1>` follows it; `<u2>` and its answer are kept"
    );
}

// The history the property shrank to (the counterexample as printed): a turn, a refused loop, a message, a compaction,
// a note, and a turn with a loop whose result is unread. The note joins `<u5>` into one user run with it, so `<u5>`
// opens no turn of its own and the second cut falls at `<u2>` again.
#[test]
fn the_second_summary_request_of_the_shrunk_counterexample_is_the_first_summary_and_the_round_after_it()
 {
    let (path, _) = build(&[
        Part::Turn {
            rounds: vec![],
            finished: true,
            merged: false,
            noted: 0,
        },
        Part::Turn {
            rounds: vec![1],
            finished: false,
            merged: false,
            noted: 0,
        },
        Part::Turn {
            rounds: vec![],
            finished: false,
            merged: false,
            noted: 0,
        },
        Part::Compact,
        Part::Note,
        Part::Turn {
            rounds: vec![1],
            finished: false,
            merged: false,
            noted: 0,
        },
    ]);
    let (second, sent) = second_summary_request(&path);
    assert_eq!(
        (second.tail_start, second.summarized, second.kept),
        (path[6].id, 1, Kept::Unfinished),
        "the cut falls before `<u2>`, before the first compaction's header at 7"
    );
    assert_eq!(
        sent,
        ["<s3>", "<u1>", "<r1_0>", "<tc1_0_0>"],
        "the summary of the first compaction, then what it kept before the cut"
    );
}

/// What a compaction header written before the end line existed holds as its summary: the earlier mark, a blank line and
/// the model's text, and nothing after (a journal is append-only, so such headers are still read).
const SUMMARY_BEFORE_THE_END_LINE: &str = "[Summary of the earlier conversation. Those messages were left out to free context; \
the messages after this one are kept as they were.]\n\n<old> The user asked about X.";

#[test]
fn a_journal_written_before_the_end_line_replays_the_summary_it_stored_unchanged() {
    let mut p = PathBuilder::new();
    let mut path = vec![Arc::new(p.path(header("S")))];
    for body in [user("<u0>"), assistant("<a0>", &[]), user("<u1>")] {
        path.push(Arc::new(p.path(body)));
    }
    let tail_start = path[3].id;
    path.push(Arc::new(p.path(header_why(
        "S",
        Why::Compaction(Compaction {
            summary: SUMMARY_BEFORE_THE_END_LINE.to_owned(),
            tail_start,
            instruction: "Summarise.".into(),
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
        }),
    ))));
    let projection = Projection::new(path).expect("an older compaction projects");
    let body =
        String::from_utf8(projection.request(fields()).expect("it sends").body()).expect("utf-8");
    assert!(
        body.contains(&SUMMARY_BEFORE_THE_END_LINE.replace('\n', "\\n")),
        "the stored summary is sent byte for byte, as the journal holds it: {body}"
    );
    assert!(
        !body.contains(END),
        "and no end line is added to what an older build wrote: {body}"
    );
}
