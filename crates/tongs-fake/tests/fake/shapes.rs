//! Shape conformance: the fake answers the captured requests of `tests/shapes` in the shape the real servers answered
//! them (design §15.1: the fake is checked against what a server really sends, not against what the fake's author
//! believes one sends).
//!
//! For each set, the fake takes the profile of the server that was captured. Each captured chat answer becomes a scripted
//! reply (the text, the reasoning and the calls, read back out of the capture), the captured request is sent as it was
//! sent, and the answer is compared with the capture **structurally**: the same keys at every level, the same kind
//! (null, bool, number, string, array, object) at every key, the same values where a value is a constant of the protocol,
//! and for a stream the same events in the same order, with a run of events of one shape counted once (a server cuts a
//! text into tokens, the fake into pieces of eight characters).
//!
//! What cannot match is named in [`NAMED`] with its reason, and every name must still be needed: an entry that no
//! difference falls under fails the test, so the list cannot go stale. What the fake does not serve at all is named in
//! [`NOT_MODELLED`]; a step in a set's `index.tsv` that is neither replayed nor named fails. A failure says which set,
//! which step, which key and what each side held.
//!
//! Headers: `Content-Type` and `Cache-Control` are compared. The rest (`Access-Control-Allow-Origin`, `Keep-Alive`,
//! `Connection`, `Transfer-Encoding`) are the transport's or a browser's and are not modelled.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tongs_fake::{Answer, FakeServer, Profile, Reply, ToolCallReply};

use crate::support::{Raw, Res, call};

// ---- what is captured ----

/// A captured set and the profile that imitates its server.
struct Set {
    name: &'static str,
    profile: Profile,
}

const SETS: [Set; 3] = [
    Set {
        name: "bloomery",
        profile: Profile::Bloomery,
    },
    Set {
        name: "llama",
        profile: Profile::Slot,
    },
    Set {
        name: "bloomery-inkling2",
        profile: Profile::Bloomery,
    },
];

/// The chat series, in the order it was captured and so in the order the fake must answer it (the reuse relations read
/// the order): a step, and how its cache count relates to the step before it.
const CHAT_STEPS: [(&str, Relation); 10] = [
    ("10-chat-cold", Relation::Cold),
    ("11-chat-stream-extend", Relation::Extension("10-chat-cold")),
    ("12-chat-stream-repeat", Relation::Repeat),
    (
        "13-chat-extend",
        Relation::Extension("12-chat-stream-repeat"),
    ),
    ("14-chat-stream-differs", Relation::Diverges),
    ("20-tool-call", Relation::Cold),
    ("21-tool-call-stream", Relation::Repeat),
    (
        "22-tool-result-stream",
        Relation::Extension("21-tool-call-stream"),
    ),
    ("30-thinking-stream", Relation::Cold),
    ("31-thinking", Relation::Repeat),
];

const READ_STEPS: [(&str, &str); 2] = [("01-health", "/health"), ("02-models", "/v1/models")];

const REFUSED_STEPS: [&str; 2] = ["40-bad-messages", "41-bad-json"];

/// Steps the fake does not serve, by the number that starts the step's name, with the reason. The cache routes are
/// M3 (design §15.1): a later round models them from these captures.
const NOT_MODELLED: [(&[&str], &str); 4] = [
    (
        &["03", "04"],
        "`GET /slots` describes a slot, which the fake has not; `GET /props` is served only on request \
         (`FakeBuilder::props`, 2026-12-11) and holds the keys a client reads, in the captured shape, not the captured \
         document with its sampler settings and template: a replay would list every key it leaves out",
    ),
    (
        &["50", "51", "55", "56", "57"],
        "the cache routes `GET /cache` and `POST /cache/fork` (M3): a later round models them from \
         `bloomery/50..57` (200, 409 `cache_exists`) and `bloomery-inkling2/50..57` (501 `cache_unsupported`)",
    ),
    (
        &["52", "53", "54"],
        "a chat that names a cache, and a fork of a name that exists (M3): `bloomery/52..54` (200 with `cached_tokens` of \
         the fork, 409, 404 `cache_not_found`)",
    ),
    (
        &[
            "60", "61", "62", "63", "64", "65", "66", "67", "68", "69", "70",
        ],
        "save, load, list, delete and clear of cache files (M3): `bloomery/60..70`, and `bloomery-inkling2/60..70` where \
         every save and load is 501",
    ),
];

fn shapes_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/shapes")
}

fn read(set: &str, file: &str) -> Res<String> {
    let path = shapes_dir().join(set).join(file);
    fs::read_to_string(&path).map_err(|source| format!("{}: {source}", path.display()).into())
}

/// The step names of a set, from its `index.tsv`.
fn index(set: &str) -> Res<Vec<String>> {
    Ok(read(set, "index.tsv")?
        .lines()
        .skip(1)
        .filter_map(|line| line.split('\t').next())
        .map(str::to_owned)
        .collect())
}

/// A captured answer's head and body.
struct Captured {
    status: u16,
    content_type: Option<String>,
    cache_control: Option<String>,
    body: Body,
}

/// The status line and the headers a capture's `.headers` file holds.
fn head_of(text: &str) -> Res<(u16, Vec<(String, String)>)> {
    let mut lines = text.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or("no status line")?
        .parse()?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    Ok((status, headers))
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a String> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn captured(set: &str, step: &str) -> Res<Captured> {
    let (status, headers) = head_of(&read(set, &format!("{step}.headers"))?)?;
    Ok(Captured {
        status,
        content_type: header(&headers, "content-type").cloned(),
        cache_control: header(&headers, "cache-control").cloned(),
        body: Body::parse(&read(set, &format!("{step}.body"))?),
    })
}

/// A body: a JSON text, a stream of events (`[DONE]` is [`DONE`]), or text that is neither (a broken-JSON refusal's
/// body is still JSON; this is for a body a test must not trust).
#[derive(Debug, Clone)]
enum Body {
    Json(Value),
    Stream(Vec<Value>),
    Other,
}

/// How `[DONE]` is held among the events of a stream.
const DONE: &str = "[DONE]";

impl Body {
    fn parse(text: &str) -> Self {
        if text.starts_with("data:") {
            let events: Result<Vec<Value>, _> = text
                .split("\n\n")
                .filter(|event| !event.is_empty())
                .map(|event| {
                    let data = event.strip_prefix("data: ").unwrap_or(event);
                    if data == DONE {
                        Ok(Value::String(DONE.to_owned()))
                    } else {
                        serde_json::from_str(data)
                    }
                })
                .collect();
            return events.map_or_else(|_| Self::Other, Self::Stream);
        }
        serde_json::from_str(text).map_or_else(|_| Self::Other, Self::Json)
    }

    /// The JSON values to look at: the body, or the events but `[DONE]`.
    fn values(&self) -> Vec<&Value> {
        match self {
            Self::Json(value) => vec![value],
            Self::Stream(events) => events
                .iter()
                .filter(|event| event.as_str() != Some(DONE))
                .collect(),
            Self::Other => Vec::new(),
        }
    }
}

// ---- the answer a capture holds ----

/// The reply that makes the fake say what a capture says: text, reasoning and calls, read back out of either form.
fn answer_of(body: &Body) -> Res<Answer> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut calls: Vec<(String, String, String)> = Vec::new();
    for value in body.values() {
        for pointer in ["/choices/0/message", "/choices/0/delta"] {
            let Some(part) = value.pointer(pointer) else {
                continue;
            };
            content.push_str(part.get("content").and_then(Value::as_str).unwrap_or(""));
            reasoning.push_str(
                part.get("reasoning_content")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            for call in part
                .get("tool_calls")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
            {
                let arguments = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    let name = call
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .ok_or("a call header with no name")?;
                    calls.push((id.to_owned(), name.to_owned(), arguments.to_owned()));
                } else {
                    calls
                        .last_mut()
                        .ok_or("arguments with no call header")?
                        .2
                        .push_str(arguments);
                }
            }
        }
    }
    let mut answer = Answer::text(content);
    if !reasoning.is_empty() {
        answer = answer.with_reasoning(reasoning);
    }
    for (id, name, arguments) in calls {
        answer = answer.with_call(ToolCallReply::new(id, name, arguments));
    }
    Ok(answer)
}

// ---- structural comparison ----

/// What a difference is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A leaf holds another value.
    Value,
    /// A key is in the capture and not in the fake.
    OnlyInCapture,
    /// A key is in the fake and not in the capture.
    OnlyInFake,
    /// The two hold different kinds of JSON (null, bool, number, string, array, object).
    Type,
}

#[derive(Debug, Clone)]
struct Diff {
    /// A JSON pointer into the answer.
    path: String,
    kind: Kind,
    capture: String,
    fake: String,
}

fn kind_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a bool",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// `/choices/0/delta` as `/choices/*/delta`: the path a named difference is written with.
fn generic(path: &str) -> String {
    path.split('/')
        .map(|part| {
            if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) {
                "*"
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn compare(capture: &Value, fake: &Value, path: &str, out: &mut Vec<Diff>) {
    match (capture, fake) {
        (Value::Object(have), Value::Object(got)) => {
            for (key, value) in have {
                match got.get(key) {
                    Some(other) => compare(value, other, &format!("{path}/{key}"), out),
                    None => out.push(Diff {
                        path: format!("{path}/{key}"),
                        kind: Kind::OnlyInCapture,
                        capture: value.to_string(),
                        fake: "absent".to_owned(),
                    }),
                }
            }
            for (key, value) in got {
                if !have.contains_key(key) {
                    out.push(Diff {
                        path: format!("{path}/{key}"),
                        kind: Kind::OnlyInFake,
                        capture: "absent".to_owned(),
                        fake: value.to_string(),
                    });
                }
            }
        }
        (Value::Array(have), Value::Array(got)) => {
            if have.len() != got.len() {
                out.push(Diff {
                    path: path.to_owned(),
                    kind: Kind::Value,
                    capture: format!("{} elements", have.len()),
                    fake: format!("{} elements", got.len()),
                });
            }
            for (index, (value, other)) in have.iter().zip(got).enumerate() {
                compare(value, other, &format!("{path}/{index}"), out);
            }
        }
        _ if std::mem::discriminant(capture) != std::mem::discriminant(fake) => out.push(Diff {
            path: path.to_owned(),
            kind: Kind::Type,
            capture: kind_name(capture).to_owned(),
            fake: kind_name(fake).to_owned(),
        }),
        _ if capture != fake => out.push(Diff {
            path: path.to_owned(),
            kind: Kind::Value,
            capture: capture.to_string(),
            fake: fake.to_string(),
        }),
        _ => {}
    }
}

/// A difference that cannot be closed, with why. `path` is generic (`*` for an index) and covers the keys below it.
struct Named {
    set: &'static str,
    step: &'static str,
    path: &'static str,
    kind: Kind,
    reason: &'static str,
}

impl Named {
    fn covers(&self, set: &str, step: &str, diff: &Diff) -> bool {
        let path = generic(&diff.path);
        (self.set == "*" || self.set == set)
            && (self.step == "*" || self.step == step)
            && self.kind == diff.kind
            && (path == self.path || path.starts_with(&format!("{}/", self.path)))
    }
}

/// Everything that differs on purpose. A step is `*` for every step; a set is `*` for every set.
const NAMED: &[Named] = &[
    Named {
        set: "*",
        step: "*",
        path: "/id",
        kind: Kind::Value,
        reason: "a fresh id per answer: the server's is random, the fake's counts",
    },
    Named {
        set: "*",
        step: "*",
        path: "/created",
        kind: Kind::Value,
        reason: "a clock stamp: the fake keeps no clock (R18), so every answer is stamped 0",
    },
    Named {
        set: "llama",
        step: "*",
        path: "/system_fingerprint",
        kind: Kind::Value,
        reason: "llama-server writes its build, the fake its own name",
    },
    Named {
        set: "*",
        step: "*",
        path: "/usage",
        kind: Kind::Value,
        reason: "a real tokenizer's counts; the fake counts one token per four bytes of a unit. The relations of the counts \
                 (slack, echo) are asserted in the replay, from COUNTS_NAMED and the series' relations",
    },
    Named {
        set: "*",
        step: "*",
        path: "/timings",
        kind: Kind::Value,
        reason: "counts as above, and times the fake does not spend (0)",
    },
    Named {
        set: "bloomery",
        step: "*",
        path: "/timings/constrained",
        kind: Kind::OnlyInCapture,
        reason: "bloomery's statistics of constrained decoding of a tool call; not modelled (crate docs, M3)",
    },
    Named {
        set: "*",
        step: "*",
        path: "/choices/*/delta/content",
        kind: Kind::Value,
        reason: "a server cuts a text into tokens, the fake into pieces of eight characters; the whole text is asserted equal",
    },
    Named {
        set: "*",
        step: "*",
        path: "/choices/*/delta/reasoning_content",
        kind: Kind::Value,
        reason: "pieces as above; the whole reasoning is asserted equal",
    },
    Named {
        set: "*",
        step: "*",
        path: "/choices/*/delta/tool_calls/*/function/arguments",
        kind: Kind::Value,
        reason: "pieces as above; the whole argument string is asserted equal",
    },
    Named {
        set: "*",
        step: "*",
        path: "/error/message",
        kind: Kind::Value,
        reason: "the wording is each server's own (llama-server quotes its JSON library's parse error)",
    },
    Named {
        set: "*",
        step: "02-models",
        path: "/data/*/created",
        kind: Kind::Value,
        reason: "a clock stamp, as above",
    },
    Named {
        set: "llama",
        step: "02-models",
        path: "/data/*/meta",
        kind: Kind::Value,
        reason: "the model's vocabulary, parameter count and size: the fake has no model, so they are 0 and the strings empty",
    },
    Named {
        set: "*",
        step: "02-models",
        path: "/data/*/meta/n_vocab",
        kind: Kind::Value,
        reason: "the model's vocabulary: the fake has no model, so 0",
    },
];

/// The differences of one answer and what to say about them.
struct Checker {
    set: &'static str,
    problems: Vec<String>,
    used: BTreeSet<usize>,
}

impl Checker {
    fn new(set: &'static str) -> Self {
        Self {
            set,
            problems: Vec::new(),
            used: BTreeSet::new(),
        }
    }

    fn problem(&mut self, step: &str, mut what: String) {
        what.insert_str(0, &format!("{} {step}: ", self.set));
        self.problems.push(what);
    }

    /// Records the differences no name covers as problems.
    fn check(&mut self, step: &str, at: &str, diffs: Vec<Diff>) {
        for diff in diffs {
            let covered = NAMED
                .iter()
                .position(|named| named.covers(self.set, step, &diff));
            if let Some(index) = covered {
                self.used.insert(index);
                continue;
            }
            let what = match diff.kind {
                Kind::Value => format!(
                    "{at}: key {} holds {} in the capture and {} in the fake",
                    diff.path, diff.capture, diff.fake
                ),
                Kind::OnlyInCapture => format!(
                    "{at}: key {} is in the capture ({}) and not in the fake",
                    diff.path, diff.capture
                ),
                Kind::OnlyInFake => format!(
                    "{at}: key {} is in the fake ({}) and not in the capture",
                    diff.path, diff.fake
                ),
                Kind::Type => format!(
                    "{at}: key {} is {} in the capture and {} in the fake",
                    diff.path, diff.capture, diff.fake
                ),
            };
            self.problem(step, what);
        }
    }
}

// ---- streams ----

/// Strings that are constants of the protocol, whose value is part of an event's shape.
const SHAPED_STRINGS: [&str; 4] = [
    "/object",
    "/choices/*/finish_reason",
    "/choices/*/delta/role",
    "/choices/*/delta/tool_calls/*/type",
];

/// An event's shape: its keys, the kind at each, and the protocol constants. `usage` and `timings` are an object each
/// here: their own keys are compared by [`compare`], where a named difference can cover them.
fn skeleton(value: &Value, path: &str) -> String {
    if matches!(generic(path).as_str(), "/usage" | "/timings") {
        return kind_name(value).to_owned();
    }
    match value {
        Value::Object(fields) => {
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort();
            let inner: Vec<String> = keys
                .into_iter()
                .filter_map(|key| {
                    fields
                        .get(key)
                        .map(|child| format!("{key}:{}", skeleton(child, &format!("{path}/{key}"))))
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Value::Array(items) => {
            let inner: Vec<String> = items
                .iter()
                .enumerate()
                .map(|(index, child)| skeleton(child, &format!("{path}/{index}")))
                .collect();
            format!("[{}]", inner.join(","))
        }
        Value::String(text) if SHAPED_STRINGS.contains(&generic(path).as_str()) => {
            format!("{text:?}")
        }
        leaf @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) => {
            kind_name(leaf).to_owned()
        }
    }
}

/// The events with each run of one shape counted once: its first event, and how many there were.
fn collapse(events: &[Value]) -> Vec<(&Value, usize)> {
    let mut groups: Vec<(&Value, String, usize)> = Vec::new();
    for event in events {
        let shape = skeleton(event, "");
        match groups.last_mut() {
            Some((_, last, count)) if *last == shape => *count += 1,
            _ => groups.push((event, shape, 1)),
        }
    }
    groups
        .into_iter()
        .map(|(event, _, count)| (event, count))
        .collect()
}

fn shapes_of(events: &[Value]) -> String {
    collapse(events)
        .into_iter()
        .map(|(event, count)| format!("{}×{count}", skeleton(event, "")))
        .collect::<Vec<_>>()
        .join("\n    ")
}

// ---- the replay ----

/// A step's answer on the fake: its status, its headers and its body.
struct Replayed {
    raw: Raw,
    body: Body,
}

async fn send(server: &FakeServer, method: &str, path: &str, body: &str) -> Res<Replayed> {
    let raw = call(server.addr(), method, path, body).await?;
    let parsed = Body::parse(&raw.body);
    Ok(Replayed { raw, body: parsed })
}

/// Compares a replayed answer with its capture: the status, the two headers, and the body (a stream event by event).
fn check_step(checker: &mut Checker, step: &str, capture: &Captured, fake: &Replayed) {
    if capture.status != fake.raw.status {
        checker.problem(
            step,
            format!(
                "status is {} in the capture and {} in the fake",
                capture.status, fake.raw.status
            ),
        );
    }
    let fake_type = fake.raw.header("content-type").map(str::to_owned);
    if capture.content_type != fake_type {
        checker.problem(
            step,
            format!(
                "header Content-Type is {:?} in the capture and {fake_type:?} in the fake",
                capture.content_type
            ),
        );
    }
    let fake_cache = fake.raw.header("cache-control").map(str::to_owned);
    if capture.cache_control != fake_cache {
        checker.problem(
            step,
            format!(
                "header Cache-Control is {:?} in the capture and {fake_cache:?} in the fake",
                capture.cache_control
            ),
        );
    }
    match (&capture.body, &fake.body) {
        (Body::Json(have), Body::Json(got)) => {
            let mut diffs = Vec::new();
            compare(have, got, "", &mut diffs);
            checker.check(step, "body", diffs);
        }
        (Body::Stream(have), Body::Stream(got)) => {
            let (want, made) = (collapse(have), collapse(got));
            if want.len() != made.len()
                || want
                    .iter()
                    .zip(&made)
                    .any(|((a, _), (b, _))| skeleton(a, "") != skeleton(b, ""))
            {
                checker.problem(
                    step,
                    format!(
                        "the stream's events differ in kind or order.\n  capture:\n    {}\n  fake:\n    {}",
                        shapes_of(have),
                        shapes_of(got)
                    ),
                );
                return;
            }
            for (index, ((a, _), (b, _))) in want.iter().zip(&made).enumerate() {
                let mut diffs = Vec::new();
                compare(a, b, "", &mut diffs);
                checker.check(step, &format!("event group {index}"), diffs);
            }
        }
        (have, got) => checker.problem(
            step,
            format!("the capture's body is {have:?} and the fake's is {got:?}: not the same kind of body"),
        ),
    }
}

/// How the captured series sits next to the step before it, in tokens.
#[derive(Clone, Copy)]
enum Relation {
    /// Nothing is held that matches: `cached` is what a cold request reads from the cache.
    Cold,
    /// The same prompt as the step before: `prompt - cached` is the slack, what an exact repeat reads again.
    Repeat,
    /// The step named, its prompt and its answer, then new messages: `prompt(of) + completion(of) - cached` is what of
    /// the held sequence the server did not keep.
    Extension(&'static str),
    /// The first message differs. Not asserted: bloomery shares the common token prefix inside the message (13 tokens: the
    /// template's head and "You are a"), `llama-server` on this hybrid model shares none (0), and the fake shares whole
    /// units, which here is the render-settings header, 13 tokens by coincidence. The step is replayed for its shape.
    Diverges,
}

#[derive(Clone, Copy)]
struct Counts {
    prompt: usize,
    completion: usize,
    cached: usize,
}

/// The counts an answer reports in `usage`, from the last chunk that has one.
fn counts_of(body: &Body) -> Res<Counts> {
    let usage = body
        .values()
        .into_iter()
        .rev()
        .find_map(|value| value.get("usage"))
        .ok_or("no usage in the answer")?;
    let count = |pointer: &str| -> Res<usize> {
        let number = usage
            .pointer(pointer)
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("no {pointer} in usage"))?;
        Ok(usize::try_from(number)?)
    };
    Ok(Counts {
        prompt: count("/prompt_tokens")?,
        completion: count("/completion_tokens")?,
        cached: count("/prompt_tokens_details/cached_tokens")?,
    })
}

/// The number a relation reads from a step's counts and the counts of the step it names.
fn measure(relation: Relation, now: Counts, earlier: Option<Counts>) -> Res<usize> {
    let short = |held: usize, cached: usize| {
        held.checked_sub(cached)
            .ok_or_else(|| format!("{cached} tokens cached of {held} held"))
    };
    Ok(match relation {
        Relation::Cold => now.cached,
        Relation::Diverges => 0,
        Relation::Repeat => short(now.prompt, now.cached)?,
        Relation::Extension(_) => {
            let of = earlier.ok_or("an extension needs the step it extends")?;
            short(of.prompt + of.completion, now.cached)?
        }
    })
}

/// Where the counts differ on purpose, by set and step, with why. The fake has one slack and one echo rule per profile.
const COUNTS_NAMED: [(&str, &str, &str); 2] = [
    (
        "bloomery",
        "21-tool-call-stream",
        "a request with tools re-reads 38 tokens of an exact repeat on bloomery (158 of 196 cached), where a request \
         without re-reads 1; the cause is not known, and the fake has one slack",
    ),
    (
        "bloomery",
        "22-tool-result-stream",
        "bloomery caches an answer of calls one token short (221 of 222) and a text answer whole; the fake has one echo rule",
    ),
];

/// Sets whose cache counts are not asserted, with why.
const COUNTS_NOT_ASSERTED: [(&str, &str); 1] = [(
    "bloomery-inkling2",
    "the Inkling 2 Mini template reads a repeat and a tool turn back differently (21: 112 of 126 cached, 22: 126 of 183, 31: \
     12 of 29), a model's template rule the fake does not have; its shapes are still compared",
)];

/// Replays a set: every read route, chat step and refusal, in the captured order, on a fake of the set's profile.
/// Returns the problems, the named differences used, and the counts relations that were named and still differ.
async fn replay(set: &Set) -> Res<(Checker, BTreeSet<(&'static str, &'static str)>)> {
    let mut checker = Checker::new(set.name);
    let mut counts_named_used = BTreeSet::new();

    let models: Value = serde_json::from_str(&read(set.name, "02-models.body")?)?;
    let model = models
        .pointer("/data/0/id")
        .and_then(Value::as_str)
        .ok_or("no model id in 02-models")?
        .to_owned();
    let mut replies = Vec::new();
    for (step, _) in CHAT_STEPS {
        replies.push(Reply::Answer(answer_of(&captured(set.name, step)?.body)?));
    }
    let server = FakeServer::builder(set.profile)
        .models([model])
        .replies(replies)
        .start()
        .await?;

    for (step, path) in READ_STEPS {
        let fake = send(&server, "GET", path, "").await?;
        check_step(&mut checker, step, &captured(set.name, step)?, &fake);
    }

    let mut earlier: Vec<(&str, Counts, Counts)> = Vec::new();
    for (step, relation) in CHAT_STEPS {
        let capture = captured(set.name, step)?;
        let request = read(set.name, &format!("{step}.request.json"))?;
        let fake = send(&server, "POST", "/v1/chat/completions", &request).await?;
        check_step(&mut checker, step, &capture, &fake);

        // The whole answer, read back out of the fake's body, is the one that was scripted from the capture.
        let scripted = answer_of(&capture.body)?;
        if answer_of(&fake.body)? != scripted {
            checker.problem(
                step,
                format!("the text, reasoning or calls the fake delivered are not the captured ones: {scripted:?}"),
            );
        }
        // Where the first piece of a call's arguments goes.
        if let (Some(have), Some(got)) = (
            header_arguments(&capture.body),
            header_arguments(&fake.body),
        ) && have.is_empty() != got.is_empty()
        {
            checker.problem(
                step,
                format!(
                    "the header delta of a streamed call carries arguments {have:?} in the capture and {got:?} in the fake: \
                     llama-server puts the first piece there, bloomery sends none"
                ),
            );
        }

        let (have, got) = (counts_of(&capture.body)?, counts_of(&fake.body)?);
        let of = match relation {
            Relation::Extension(name) => earlier.iter().find(|(step, ..)| *step == name),
            Relation::Cold | Relation::Repeat | Relation::Diverges => None,
        };
        let measured = (
            measure(relation, have, of.map(|(_, have, _)| *have))?,
            measure(relation, got, of.map(|(_, _, got)| *got))?,
        );
        let skipped = COUNTS_NOT_ASSERTED
            .iter()
            .any(|(skipped, _)| *skipped == set.name);
        let named = COUNTS_NAMED
            .iter()
            .find(|(named_set, named_step, _)| *named_set == set.name && *named_step == step);
        match named {
            Some((named_set, named_step, _)) => {
                if measured.0 == measured.1 {
                    checker.problem(
                        step,
                        format!(
                            "the counts relation is named as a difference but both read {}: remove the name",
                            measured.0
                        ),
                    );
                } else {
                    counts_named_used.insert((*named_set, *named_step));
                }
            }
            None if !skipped && measured.0 != measured.1 => checker.problem(
                step,
                format!(
                    "{}: the capture reads {} and the fake {}",
                    relation_text(relation),
                    measured.0,
                    measured.1
                ),
            ),
            None => {}
        }
        earlier.push((step, have, got));
    }

    for step in REFUSED_STEPS {
        let request = read(set.name, &format!("{step}.request.json"))?;
        let fake = send(&server, "POST", "/v1/chat/completions", &request).await?;
        check_step(&mut checker, step, &captured(set.name, step)?, &fake);
    }

    // Every step of the capture is replayed or named.
    let replayed: BTreeSet<&str> = CHAT_STEPS
        .iter()
        .map(|(step, _)| *step)
        .chain(READ_STEPS.iter().map(|(step, _)| *step))
        .chain(REFUSED_STEPS)
        .collect();
    for step in index(set.name)? {
        let number = step.split('-').next().unwrap_or("");
        let named = NOT_MODELLED
            .iter()
            .any(|(numbers, _)| numbers.contains(&number));
        if !replayed.contains(step.as_str()) && !named {
            checker.problem(
                &step,
                "is in the capture's index and is neither replayed nor named in NOT_MODELLED"
                    .to_owned(),
            );
        }
    }
    server.shutdown().await?;
    Ok((checker, counts_named_used))
}

fn relation_text(relation: Relation) -> &'static str {
    match relation {
        Relation::Cold => "tokens a cold request reads from the cache",
        Relation::Repeat => "tokens an exact repeat reads again (the slack)",
        Relation::Extension(_) => {
            "tokens of the held prompt and answer an extension does not keep (the echo's short-by)"
        }
        Relation::Diverges => "a diverging first message",
    }
}

/// The `arguments` of the header delta of a streamed call, when the body is a stream with one.
fn header_arguments(body: &Body) -> Option<String> {
    let Body::Stream(_) = body else {
        return None;
    };
    body.values().into_iter().find_map(|value| {
        let call = value.pointer("/choices/0/delta/tool_calls/0")?;
        call.get("id")?;
        call.pointer("/function/arguments")
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

#[tokio::test]
async fn every_profile_answers_in_the_shape_its_server_does() -> Res<()> {
    let mut problems = Vec::new();
    let mut used = BTreeSet::new();
    let mut counts_used = BTreeSet::new();
    for set in &SETS {
        let (checker, counts) = replay(set).await?;
        problems.extend(checker.problems);
        used.extend(checker.used);
        counts_used.extend(counts);
    }
    for (index, named) in NAMED.iter().enumerate() {
        if !used.contains(&index) {
            problems.push(format!(
                "NAMED {} {} {} ({:?}) covers no difference any more: remove it (it said: {})",
                named.set, named.step, named.path, named.kind, named.reason
            ));
        }
    }
    for (set, step, _) in COUNTS_NAMED {
        if !counts_used.contains(&(set, step)) {
            problems.push(format!(
                "COUNTS_NAMED {set} {step} is not exercised: remove it"
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{} differences between the captured servers and the fake:\n{}",
        problems.len(),
        problems.join("\n")
    );
    Ok(())
}

/// The not-modelled list names only steps a capture has, so it cannot name a step nobody captured.
#[test]
fn the_not_modelled_steps_are_steps_a_capture_holds() -> Res<()> {
    let mut held = BTreeSet::new();
    for set in &SETS {
        for step in index(set.name)? {
            held.insert(step.split('-').next().unwrap_or("").to_owned());
        }
    }
    for (numbers, reason) in NOT_MODELLED {
        for number in numbers {
            assert!(
                held.contains(*number),
                "NOT_MODELLED names step {number}, which no capture holds ({reason})"
            );
        }
    }
    Ok(())
}
