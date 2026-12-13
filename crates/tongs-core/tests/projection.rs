#![cfg(test)]
//! The projection (design §3.4) and the prefix digest (§3.2).
//!
//! Property tests over generated paths (turns with text, reasoning and calls; user runs that merge; breaks of every
//! kind; compactions with a kept tail), each checked at every entry:
//!
//! - built entry by entry, the projection equals the one built from scratch;
//! - a request extends the previous sendable one byte for byte (its body less the closing `]}` is a prefix of the
//!   next), except that a trailing user message grows when user content follows it (the one named exception);
//! - after a break that changes the header, the system text or the history sent, it does not extend;
//! - the digest equals a from-scratch SHA-256 chain over the header and message bytes read back out of the body.
//!
//! Then fixed cases: a compaction's exact messages, the shared message bytes across turns, and each error.

mod common;

use std::sync::Arc;

use common::{PathBuilder, assistant, header, tool, user};
use proptest::prelude::*;
use ring::digest::{Context, SHA256};
use serde::Deserialize;
use serde_json::value::RawValue;
use tongs_core::engine::{Answer, CallId, ModelName};
use tongs_core::entry::{
    AssistantEntry, CommandEnd, CommandEntry, Compaction, CutEntry, Entry, EntryBody, Folder,
    HeaderEntry, Origin, UserEntry, Why,
};
use tongs_core::ids::EntryId;
use tongs_core::outcome::{Reused, Usage};
use tongs_core::projection::{Projection, ProjectionError};
use tongs_core::wire::{
    ChatRequest, ReasoningRule, RenderSettings, RequestFields, ToolSpecs, WireMessage, WireProfile,
    WireVersion,
};

/// One step of a generated session.
#[derive(Clone, Debug)]
enum Step {
    /// A user entry (typed or a note).
    User(String),
    /// A person's own command, with its output: a user-side note that merges into the open user run.
    Command(String),
    /// A stopped answer carried: an assistant message and the person's note, which joins the user run after it.
    Cut {
        text: String,
        reasoning: String,
        calls: u32,
    },
    /// An assistant entry with `calls` calls, then a tool entry for each.
    Answer {
        text: String,
        reasoning: String,
        calls: usize,
    },
    /// A header that changes the tools, the system text, the settings or the reasoning rule.
    Break(u8),
    /// A compaction keeping the tail from the `back`-th last user entry.
    Compact(usize),
}

fn text() -> impl Strategy<Value = String> {
    // Quotes, backslashes, newlines and a non-ASCII letter, so escaping is exercised; no `S`, so no user text equals
    // a generated summary.
    "[a-z \"\\\\\n\u{e9}]{0,12}"
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => text().prop_map(Step::User),
        2 => text().prop_map(Step::Command),
        2 => (text(), text(), 0..3u32).prop_map(|(text, reasoning, calls)| Step::Cut { text, reasoning, calls }),
        4 => (text(), text(), 0..3usize).prop_map(|(text, reasoning, calls)| Step::Answer { text, reasoning, calls }),
        1 => (0..4u8).prop_map(Step::Break),
        1 => (1..4usize).prop_map(Step::Compact),
    ]
}

/// What a step's header changes, for the property's expectation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    /// A break that changes bytes every later request sends from its start.
    Moves,
    /// A wire break: bytes change only where reasoning was sent.
    Wire,
}

/// A carried stopped answer of `text` (made non-blank, as a stopped answer is carried only with text in it) and
/// `reasoning`, which had begun `calls` calls, repeating the `partial` entry `partial`.
fn cut(partial: EntryId, text: &str, reasoning: &str, calls: u32) -> EntryBody {
    EntryBody::Cut(CutEntry {
        partial,
        answer: Answer {
            text: format!("x{text}"),
            reasoning: reasoning.to_owned(),
            ..Answer::default()
        },
        calls,
    })
}

/// Builds the path a script makes: each entry with what, if anything, its header changes.
fn build(steps: &[Step]) -> Vec<(Entry, Option<Change>)> {
    let mut p = PathBuilder::new();
    let mut current = HeaderEntry {
        system: "You are terse.".into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why: Why::Start,
        folder: Folder::Unrecorded,
    };
    let mut path = vec![(p.path(EntryBody::Header(current.clone())), None)];
    let mut users: Vec<EntryId> = Vec::new();
    for (n, step) in steps.iter().enumerate() {
        match step {
            Step::User(text) => {
                let entry = p.path(EntryBody::User(UserEntry {
                    text: text.clone(),
                    origin: if n % 3 == 0 {
                        Origin::Note
                    } else {
                        Origin::Typed
                    },
                    image: None,
                }));
                users.push(entry.id);
                path.push((entry, None));
            }
            Step::Command(output) => {
                let entry = p.path(EntryBody::Command(CommandEntry {
                    command: format!("run {n}"),
                    ended: CommandEnd::Exited { code: 0 },
                    output: output.clone(),
                }));
                path.push((entry, None));
            }
            Step::Cut {
                text,
                reasoning,
                calls,
            } => {
                let partial = path
                    .last()
                    .map_or_else(|| EntryId::from_bytes([0; 16]), |(e, _)| e.id);
                path.push((p.path(cut(partial, text, reasoning, *calls)), None));
            }
            Step::Answer {
                text,
                reasoning,
                calls,
            } => {
                let ids: Vec<String> = (0..*calls).map(|c| format!("call_{c}")).collect();
                let names: Vec<&str> = ids.iter().map(String::as_str).collect();
                let mut body = assistant(text, &names);
                if let EntryBody::Assistant(a) = &mut body {
                    a.answer.reasoning.clone_from(reasoning);
                }
                path.push((p.path(body), None));
                for id in &ids {
                    path.push((p.path(tool(id, &format!("out {n}"))), None));
                }
            }
            Step::Break(kind) => {
                let mut next = current.clone();
                let change = match kind {
                    0 => {
                        next.tools = Some(
                            ToolSpecs::new(&serde_json::json!([{"name": format!("t{n}")}]))
                                .unwrap(),
                        );
                        next.why = Why::Tools;
                        Change::Moves
                    }
                    1 => {
                        next.system = format!("System {n}.");
                        next.why = Why::System;
                        Change::Moves
                    }
                    2 => {
                        next.settings =
                            Some(RenderSettings::new(&serde_json::json!({"n": n})).unwrap());
                        next.why = Why::Settings;
                        Change::Moves
                    }
                    _ => {
                        next.wire.reasoning = match next.wire.reasoning {
                            ReasoningRule::Send => ReasoningRule::Drop,
                            ReasoningRule::Drop => ReasoningRule::Send,
                        };
                        next.why = Why::Wire;
                        Change::Wire
                    }
                };
                current = next.clone();
                path.push((p.path(EntryBody::Header(next)), Some(change)));
            }
            Step::Compact(back) => {
                let Some(at) = users.len().checked_sub(*back) else {
                    continue;
                };
                // The users before the kept tail leave the projection; a later compaction keeps a tail of the rest.
                users.drain(..at);
                let tail_start = users[0];
                let mut next = current.clone();
                next.why = Why::Compaction(Compaction {
                    summary: format!("Summary {n}."),
                    tail_start,
                    instruction: "Summarise.".into(),
                    usage: Usage {
                        reused: Reused::NotReported,
                        completion: None,
                    },
                });
                path.push((p.path(EntryBody::Header(next)), Some(Change::Moves)));
            }
        }
    }
    path
}

/// The body's header and message bytes, read back out of the body by a JSON reader that keeps raw slices.
#[derive(Deserialize)]
struct BodyParts<'a> {
    #[serde(borrow)]
    tools: Option<&'a RawValue>,
    #[serde(borrow)]
    chat_template_kwargs: Option<&'a RawValue>,
    #[serde(borrow)]
    messages: Vec<&'a RawValue>,
}

/// SHA-256 of the concatenated parts: an independent statement of the chain, with `ring` called directly.
fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut context = Context::new(&SHA256);
    for part in parts {
        context.update(part);
    }
    context.finish().as_ref().try_into().unwrap()
}

/// The digest of a body, from scratch: `d₀` over the domain, version 1 and the header; then each message.
fn digest_of_body(body: &[u8]) -> [u8; 32] {
    let parts: BodyParts<'_> = serde_json::from_slice(body).unwrap();
    let mut header = String::new();
    if let Some(tools) = parts.tools {
        header.push_str("\"tools\":");
        header.push_str(tools.get());
    }
    if let Some(settings) = parts.chat_template_kwargs {
        if !header.is_empty() {
            header.push(',');
        }
        header.push_str("\"chat_template_kwargs\":");
        header.push_str(settings.get());
    }
    let mut digest = sha256(&[b"tongs-wire", &1u32.to_be_bytes(), header.as_bytes()]);
    for message in parts.messages {
        let bytes = message.get().as_bytes();
        digest = sha256(&[&digest, &(bytes.len() as u64).to_be_bytes(), bytes]);
    }
    digest
}

/// A user message's `content`, as a JSON reader reads it.
fn user_content(message: &WireMessage) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(message.as_bytes()).unwrap();
    (value["role"] == "user").then(|| value["content"].as_str().unwrap().to_owned())
}

/// Whether `b` extends `a` byte for byte; with `grown`, `a`'s last message may instead be a user message whose
/// content `b`'s message at that place extends.
fn extends(a: &ChatRequest, b: &ChatRequest, grown: bool) -> bool {
    let (am, bm) = (a.messages(), b.messages());
    if bm.len() < am.len() {
        return false;
    }
    let Some((last, before)) = am.split_last() else {
        return true;
    };
    let same_before = before
        .iter()
        .zip(bm)
        .all(|(x, y)| x.as_bytes() == y.as_bytes());
    let Some(at) = bm.get(before.len()) else {
        return false;
    };
    if last.as_bytes() == at.as_bytes() {
        let (ab, bb) = (a.body(), b.body());
        return same_before && bb.starts_with(&ab[..ab.len() - 2]);
    }
    grown
        && same_before
        && match (user_content(last), user_content(at)) {
            (Some(was), Some(now)) => now.starts_with(&was) && now.len() > was.len(),
            _ => false,
        }
}

fn fields() -> RequestFields {
    RequestFields::model(ModelName::new("m"))
}

proptest! {
    // No failure file: a failing case shrinks and prints; the tree stays as checked out.
    #![proptest_config(ProptestConfig { cases: 256, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn requests_extend_until_a_break_and_hash_what_they_send(steps in prop::collection::vec(step(), 1..24)) {
        let path = build(&steps);
        let mut incremental = Projection::new(vec![Arc::new(path[0].0.clone())]).unwrap();
        // The last sendable request, whether a header came since, and whether the entry after it was a user entry.
        let mut last: Option<(ChatRequest, Option<Change>, Option<bool>)> = None;
        for at in 1..path.len() {
            let (entry, change) = &path[at];
            incremental.push(Arc::new(entry.clone())).unwrap();
            let prefix: Vec<Arc<Entry>> = path[..=at].iter().map(|(entry, _)| Arc::new(entry.clone())).collect();
            let scratch = Projection::new(prefix).unwrap();
            prop_assert_eq!(incremental.messages(), scratch.messages(), "built entry by entry or from scratch, the messages are equal");

            if let Some((_, since, first)) = &mut last {
                if let Some(change) = change {
                    *since = Some(if *since == Some(Change::Moves) { Change::Moves } else { *change });
                }
                first.get_or_insert(matches!(entry.body, EntryBody::User(_) | EntryBody::Command(_)));
            }
            let Ok(request) = incremental.request(fields()) else { continue };
            let scratch_request = scratch.request(fields()).unwrap();
            prop_assert_eq!(request.body(), scratch_request.body(), "the incremental body equals the scratch body");
            let users: Vec<bool> = request.messages().iter().map(|m| user_content(m).is_some()).collect();
            prop_assert!(
                !users.windows(2).any(|pair| pair == [true, true]),
                "consecutive user content is one message: no two user messages are adjacent"
            );
            prop_assert_eq!(request.digest(), scratch_request.digest(), "and so does the digest");
            prop_assert_eq!(
                request.digest().to_bytes(),
                digest_of_body(&request.body()),
                "the digest is the SHA-256 chain over the header and message bytes the body carries"
            );
            for len in 0..=request.messages().len() {
                let expected = request.messages()[..len].iter().fold(
                    tongs_core::digest::PrefixDigest::root(WireVersion::V1, request.header().as_bytes()),
                    |d, m| d.extend(m.as_bytes()),
                );
                prop_assert_eq!(incremental.digest_at(len), Some(expected), "digest_at(len) is the chain at len");
            }

            if let Some((previous, since, first)) = &last {
                let grown = first.unwrap_or(false);
                match since {
                    None => {
                        prop_assert!(
                            extends(previous, &request, grown),
                            "with no break between, a request extends the previous one"
                        );
                        let n = previous.messages().len();
                        let same_last = previous.messages().last().map(WireMessage::as_bytes)
                            == request.messages().get(n.wrapping_sub(1)).map(WireMessage::as_bytes);
                        prop_assert_eq!(
                            incremental.digest_at(n) == Some(previous.digest()),
                            same_last,
                            "the chain at the earlier length matches its digest exactly when it is a whole-message prefix"
                        );
                    }
                    Some(Change::Moves) => prop_assert!(
                        !extends(previous, &request, false),
                        "after a break that moves the prefix, the request does not extend the previous one"
                    ),
                    Some(Change::Wire) => {}
                }
            }
            last = Some((request, None, None));
        }
    }
}

#[test]
fn a_compaction_sends_its_summary_merged_with_the_kept_tail() {
    let mut p = PathBuilder::new();
    let mut path = vec![
        p.path(header("S")),
        p.path(user("q1")),
        p.path(assistant("a1", &[])),
    ];
    let q2 = p.path(user("q2"));
    let tail_start = q2.id;
    path.push(q2);
    path.push(p.path(assistant("", &["c1"])));
    path.push(p.path(tool("c1", "out")));
    path.push(p.path(EntryBody::Header(HeaderEntry {
        system: "S".into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why: Why::Compaction(Compaction {
            summary: "Sum".into(),
            tail_start,
            instruction: "Summarise.".into(),
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
        }),
        folder: Folder::Unrecorded,
    })));
    path.push(p.path(user("q3")));
    path.push(p.path(user("q4")));
    let projection = Projection::new(path.into_iter().map(Arc::new).collect()).unwrap();
    let request = projection.request(fields()).unwrap();
    let messages: Vec<&str> = request
        .messages()
        .iter()
        .map(|m| std::str::from_utf8(m.as_bytes()).unwrap())
        .collect();
    assert_eq!(
        messages,
        vec![
            r#"{"role":"system","content":"S"}"#,
            r#"{"role":"user","content":"Sum\n\nq2"}"#,
            r#"{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\":\"c1.txt\"}"}}]}"#,
            r#"{"role":"tool","content":"out","tool_call_id":"c1"}"#,
            r#"{"role":"user","content":"q3\n\nq4"}"#,
        ],
        "the summary and the tail's first user entry are one message; q1 and a1 are left out; q3 and q4 merge"
    );
}

/// The bytes a stopped answer and its note come to, written out: the assistant message with the text and the reasoning as
/// they arrived and no call, then one user message that opens with the note and holds the next prompt after a blank line.
#[test]
fn a_cut_answer_is_an_assistant_message_and_its_note_opens_the_next_user_message() {
    const NOTE: &str =
        "I stopped your last answer before you had finished it; it ends where I stopped it.";
    const CALL: &str = "A tool call you had begun was cut off and did not run.";
    let carried = |calls| {
        EntryBody::Cut(CutEntry {
            partial: EntryId::from_bytes([7; 16]),
            answer: Answer {
                text: "The sea".into(),
                reasoning: "hmm".into(),
                ..Answer::default()
            },
            calls,
        })
    };
    let sent = |projection: &Projection| -> Vec<String> {
        projection
            .request(fields())
            .unwrap()
            .messages()
            .iter()
            .map(|message| String::from_utf8(message.as_bytes().to_vec()).unwrap())
            .collect()
    };
    let mut p = PathBuilder::new();
    let mut projection = Projection::new(vec![Arc::new(p.path(header("S")))]).unwrap();
    projection.push(Arc::new(p.path(user("q")))).unwrap();
    projection.push(Arc::new(p.path(carried(0)))).unwrap();
    projection.push(Arc::new(p.path(user("Go on.")))).unwrap();
    assert_eq!(
        sent(&projection),
        [
            r#"{"role":"system","content":"S"}"#.to_owned(),
            r#"{"role":"user","content":"q"}"#.to_owned(),
            r#"{"role":"assistant","content":"The sea","reasoning_content":"hmm"}"#.to_owned(),
            format!(r#"{{"role":"user","content":"{NOTE}\n\nGo on."}}"#),
        ]
    );

    // With a begun call: the second sentence, in the same message; no call on the wire.
    let mut p = PathBuilder::new();
    let mut projection = Projection::new(vec![Arc::new(p.path(header("S")))]).unwrap();
    projection.push(Arc::new(p.path(user("q")))).unwrap();
    projection.push(Arc::new(p.path(carried(2)))).unwrap();
    projection.push(Arc::new(p.path(user("Go on.")))).unwrap();
    assert_eq!(
        sent(&projection)[3],
        format!(r#"{{"role":"user","content":"{NOTE} {CALL}\n\nGo on."}}"#)
    );
}

#[test]
fn requests_share_the_session_message_bytes_across_turns() {
    let mut p = PathBuilder::new();
    let mut projection = Projection::new(vec![Arc::new(p.path(header("S")))]).unwrap();
    projection.push(Arc::new(p.path(user("q1")))).unwrap();
    projection
        .push(Arc::new(p.path(assistant("a1", &[]))))
        .unwrap();
    let first = projection.request(fields()).unwrap();
    projection.push(Arc::new(p.path(user("q2")))).unwrap();
    projection
        .push(Arc::new(p.path(assistant("a2", &[]))))
        .unwrap();
    let second = projection.request(fields()).unwrap();
    for (n, message) in first.messages().iter().enumerate() {
        assert!(
            std::ptr::eq(message.as_bytes(), second.messages()[n].as_bytes()),
            "message {n} is one allocation shared by both turns' requests, not a copy"
        );
        assert!(
            std::ptr::eq(message.as_bytes(), projection.messages()[n].as_bytes()),
            "and by the projection that rendered it once"
        );
    }
}

#[test]
fn a_path_that_cannot_be_sent_is_refused_by_name() {
    let mut p = PathBuilder::new();
    let root = p.path(header("S"));
    let mut projection = Projection::new(vec![Arc::new(root.clone())]).unwrap();
    projection.push(Arc::new(p.path(user("q")))).unwrap();
    projection
        .push(Arc::new(p.path(assistant("", &["a", "b"]))))
        .unwrap();
    assert_eq!(
        projection.request(fields()).unwrap_err(),
        ProjectionError::CallsPending {
            calls: vec![CallId::new("a"), CallId::new("b")]
        },
        "a path whose calls wait for results is not sendable"
    );
    let early = p.path(user("too soon"));
    let early_id = early.id;
    assert_eq!(
        projection.push(Arc::new(early)).unwrap_err(),
        ProjectionError::UnansweredCalls {
            at: early_id,
            calls: vec![CallId::new("a"), CallId::new("b")]
        },
        "a user entry before the calls' results breaks guarantee 1"
    );
    p.tip = Some(projection.path().last().unwrap().id);
    let wrong = p.path(tool("b", "B"));
    assert!(
        matches!(
            projection.push(Arc::new(wrong)),
            Err(ProjectionError::UnexpectedTool { .. })
        ),
        "results come in call order: b cannot answer before a"
    );
    let stray = Entry {
        id: EntryId::from_bytes([9; 16]),
        parent: Some(root.id),
        at: root.at,
        body: tool("a", "A"),
    };
    assert!(
        matches!(
            projection.push(Arc::new(stray)),
            Err(ProjectionError::NotAnExtension { .. })
        ),
        "an entry off another entry does not extend this path"
    );

    let mut q = PathBuilder::new();
    let first = q.path(header("S"));
    let off = q.path(user("q"));
    let mut compaction = q.path(header("S"));
    if let EntryBody::Header(h) = &mut compaction.body {
        h.why = Why::Compaction(Compaction {
            summary: "x".into(),
            tail_start: EntryId::from_bytes([8; 16]),
            instruction: String::new(),
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
        });
    }
    let error = Projection::new(vec![
        Arc::new(first.clone()),
        Arc::new(off),
        Arc::new(compaction),
    ])
    .unwrap_err();
    assert!(
        matches!(error, ProjectionError::TailStartOffPath { .. }),
        "a kept tail must start on the path before its compaction, got {error:?}"
    );
    let mut newer = first;
    if let EntryBody::Header(h) = &mut newer.body {
        h.wire.version = WireVersion::new(2);
    }
    assert_eq!(
        Projection::new(vec![Arc::new(newer)]).unwrap_err(),
        ProjectionError::UnsupportedWire {
            version: WireVersion::new(2)
        },
        "a wire this build does not render is refused"
    );
}

#[test]
fn reasoning_follows_the_series_rule() {
    let mut p = PathBuilder::new();
    let mut projection = Projection::new(vec![Arc::new(p.path(header("S")))]).unwrap();
    projection.push(Arc::new(p.path(user("q")))).unwrap();
    let mut body = assistant("a", &[]);
    if let EntryBody::Assistant(AssistantEntry { answer, .. }) = &mut body {
        *answer = Answer {
            text: "a".into(),
            reasoning: "because".into(),
            calls: vec![],
            finish: None,
        };
    }
    projection.push(Arc::new(p.path(body))).unwrap();
    let sent = projection.request(fields()).unwrap();
    assert!(
        std::str::from_utf8(sent.messages()[2].as_bytes())
            .unwrap()
            .contains(r#""reasoning_content":"because""#),
        "under the send rule the reasoning goes back as received"
    );
    let mut drop_rule = HeaderEntry {
        system: "S".into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why: Why::Wire,
        folder: Folder::Unrecorded,
    };
    drop_rule.wire.reasoning = ReasoningRule::Drop;
    projection
        .push(Arc::new(p.path(EntryBody::Header(drop_rule))))
        .unwrap();
    let dropped = projection.request(fields()).unwrap();
    assert_eq!(
        std::str::from_utf8(dropped.messages()[2].as_bytes()).unwrap(),
        r#"{"role":"assistant","content":"a"}"#,
        "after a wire break to the drop rule, past reasoning is not sent"
    );
}

/// Whether `text` has the shape `<name>: <what> — <next step>`, `name` in snake case.
fn named(text: &str) -> bool {
    let Some((name, rest)) = text.split_once(": ") else {
        return false;
    };
    let snake = !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    rest.rsplit_once(" — ")
        .is_some_and(|(what, next)| snake && !what.is_empty() && !next.trim().is_empty())
}

#[test]
fn every_projection_and_wire_error_names_itself_and_a_next_step() {
    let id = EntryId::from_bytes([1; 16]);
    let texts = [
        ProjectionError::NoHeader.to_string(),
        ProjectionError::NotAPathEntry {
            id,
            kind: tongs_core::entry::Kind::Head,
        }
        .to_string(),
        ProjectionError::NotAnExtension {
            id,
            parent: None,
            tip: id,
        }
        .to_string(),
        ProjectionError::TailStartOffPath {
            header: id,
            tail_start: id,
        }
        .to_string(),
        ProjectionError::UnansweredCalls {
            at: id,
            calls: vec![],
        }
        .to_string(),
        ProjectionError::UnexpectedTool {
            id,
            call: CallId::new("c"),
        }
        .to_string(),
        ProjectionError::CallsPending { calls: vec![] }.to_string(),
        ProjectionError::UnsupportedWire {
            version: WireVersion::new(2),
        }
        .to_string(),
        tongs_core::wire::WireError::NotJson { detail: "x".into() }.to_string(),
        tongs_core::wire::WireError::NotAnArray { found: '{' }.to_string(),
        tongs_core::wire::WireError::NotAnObject { found: '[' }.to_string(),
        tongs_core::wire::WireError::LineBreak.to_string(),
        tongs_core::wire::WireError::NotFinite { value: f64::NAN }.to_string(),
        tongs_core::wire::WireError::BadBudgetField {
            given: "model".into(),
            why: "names a reserved request field",
        }
        .to_string(),
        tongs_core::entry::HeadName::new("-")
            .unwrap_err()
            .to_string(),
        "x".parse::<EntryId>().unwrap_err().to_string(),
        tongs_core::ids::IdsError::NoRandomness.to_string(),
        tongs_core::ids::IdsError::NoHolderToken.to_string(),
    ];
    for text in texts {
        assert!(
            named(&text),
            "`{text}` has the shape <name>: <what> — <next step>"
        );
    }
}
