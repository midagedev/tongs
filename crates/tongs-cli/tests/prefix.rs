#![cfg(test)]
//! The recorded prefix test (design §15.2): the bodies the binary sends for `tests/scripts/m0.txt` on the fake are
//! compared byte for byte with `tests/golden/m0/NN.request.json`, and inside one run every request's messages must
//! extend its predecessor's, byte for byte, plus the answer as the fake sent it, unless the script names a break.
//!
//! A change to a byte the wire function writes (field order, escaping, the merge rule, a new field) fails the golden
//! comparison until the same change bumps `WireVersion`, adds a `PREFIX_MOVES` entry and re-records:
//!
//! ```text
//! TONGS_RECORD=1 cargo test -p tongs-cli --test prefix
//! ```
//!
//! Re-recording is refused when `CI` is set, so a build server can never write the goldens it then compares with.

mod common;
mod m0_fixture;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use serde_json::value::RawValue;
use tongs_core::wire::{PREFIX_MOVES, WireVersion};
use tongs_fake::{ReuseModel, Tokens};

use common::Res;
use m0_fixture::{CHAT, play};

/// The file in the golden directory that holds the wire version the bodies were recorded at.
const VERSION_FILE: &str = "wire_version";

/// What the test does with the goldens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Compare the bodies sent with the goldens.
    Compare,
    /// Write the bodies sent as the goldens.
    Record,
}

/// The mode for `TONGS_RECORD` and `CI`: recording on a build server is refused by name.
fn mode(record: bool, ci: bool) -> Result<Mode, String> {
    match (record, ci) {
        (false, _) => Ok(Mode::Compare),
        (true, false) => Ok(Mode::Record),
        (true, true) => Err(
            "record_in_ci: TONGS_RECORD=1 and CI are both set — re-record on a machine of your own, where CI is not set, and commit the goldens"
                .to_owned(),
        ),
    }
}

/// Whether the environment variable `name` is set to something. This and nothing else here reads the environment.
#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place this test reads the environment"
)]
fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// `tests/golden/m0/`.
fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("golden")
        .join("m0")
}

fn golden_name(index: usize) -> String {
    format!("{:02}.request.json", index + 1)
}

/// The bodies of the chat requests the binary sends for the M0 script, and what the fake answered each.
struct Sent {
    bodies: Vec<String>,
    answers: Vec<Vec<u8>>,
}

async fn sent() -> Res<Sent> {
    let played = play(
        ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        },
        &[],
    )
    .await?;
    assert_eq!(
        played.ran.code,
        Some(0),
        "the script runs clean: {}",
        played.ran.stderr
    );
    assert_eq!(
        played.ran.lines().len(),
        5,
        "five outcome lines: {}",
        played.ran.stdout
    );
    assert!(
        played.chats.iter().all(|request| request.path == CHAT),
        "chat requests only"
    );
    Ok(Sent {
        bodies: played
            .chats
            .iter()
            .map(|request| request.body.clone())
            .collect(),
        answers: played
            .chats
            .iter()
            .map(|request| request.answer.clone())
            .collect(),
    })
}

// ---- the series rule -----------------------------------------------------------------------------------------

/// What the fake sent of one answer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Answer {
    /// The whole answer, with its text.
    Complete(String),
    /// A stream that ended before `[DONE]`: a cancelled or cut one. The script cancels one; the request after it repeats
    /// its list (the resume), and a message typed instead would carry the text that arrived (`tests/run_api/carry.rs`).
    Partial,
}

/// One request: its messages as the bytes they were sent in, and the answer it got.
#[derive(Clone, Debug)]
struct Turn {
    messages: Vec<String>,
    answer: Answer,
}

/// The `messages` of a body, each as the bytes it was written in.
fn messages_of(body: &str) -> Res<Vec<String>> {
    let top: HashMap<&str, &RawValue> = serde_json::from_str(body)?;
    let raw = top.get("messages").ok_or("the body has no `messages`")?;
    let each: Vec<&RawValue> = serde_json::from_str(raw.get())?;
    Ok(each
        .iter()
        .map(|message| message.get().to_owned())
        .collect())
}

/// The text of an answer as the fake sent it, and whether it sent it to the end (`[DONE]`).
fn answer_of(sse: &[u8]) -> Res<Answer> {
    let text = String::from_utf8_lossy(sse);
    let (mut content, mut done) = (String::new(), false);
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" {
            done = true;
            continue;
        }
        let chunk: serde_json::Value = serde_json::from_str(data)?;
        if let Some(piece) = chunk["choices"][0]["delta"]["content"].as_str() {
            content.push_str(piece);
        }
    }
    Ok(if done {
        Answer::Complete(content)
    } else {
        Answer::Partial
    })
}

fn turns(sent: &Sent) -> Res<Vec<Turn>> {
    sent.bodies
        .iter()
        .zip(&sent.answers)
        .map(|(body, answer)| {
            Ok(Turn {
                messages: messages_of(body)?,
                answer: answer_of(answer)?,
            })
        })
        .collect()
}

/// The series rule: request `n` (counted from 1) lists request `n - 1`'s messages byte for byte, then its answer as
/// the fake sent it when that answer was whole; after an answer that was cut short, a repeat or an extension. A request
/// whose number is in `breaks` starts a new series and is not compared.
fn check(turns: &[Turn], breaks: &[usize]) -> Result<(), String> {
    for (at, pair) in turns.windows(2).enumerate() {
        let n = at + 2;
        let [prev, next] = pair else { continue };
        if breaks.contains(&n) {
            continue;
        }
        for (index, message) in prev.messages.iter().enumerate() {
            match next.messages.get(index) {
                Some(sent) if sent == message => {}
                Some(sent) => {
                    return Err(format!(
                        "request {n}: message {index} changed — was {message}, now {sent}"
                    ));
                }
                None => {
                    return Err(format!(
                        "request {n}: it lists {} messages, fewer than request {}'s {}",
                        next.messages.len(),
                        n - 1,
                        prev.messages.len()
                    ));
                }
            }
        }
        if let Answer::Complete(text) = &prev.answer {
            let index = prev.messages.len();
            let Some(sent) = next.messages.get(index) else {
                return Err(format!(
                    "request {n}: the answer to request {} is missing from the list",
                    n - 1
                ));
            };
            let wanted = json!({"role": "assistant", "content": text});
            let got: serde_json::Value = serde_json::from_str(sent)
                .map_err(|error| format!("request {n}: message {index}: {error}"))?;
            if got != wanted {
                return Err(format!(
                    "request {n}: message {index} is {sent}, not the assistant message for the answer the fake sent ({wanted})"
                ));
            }
        }
    }
    Ok(())
}

fn turn(messages: &[&str], answer: Answer) -> Turn {
    Turn {
        messages: messages
            .iter()
            .map(|message| (*message).to_owned())
            .collect(),
        answer,
    }
}

const SYSTEM: &str = r#"{"role":"system","content":"s"}"#;
const USER_1: &str = r#"{"role":"user","content":"one"}"#;
const USER_2: &str = r#"{"role":"user","content":"two"}"#;
const ASSISTANT_1: &str = r#"{"role":"assistant","content":"red"}"#;

fn whole(text: &str) -> Answer {
    Answer::Complete(text.to_owned())
}

// ---- the tests -----------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_bodies_sent_are_the_recorded_goldens() -> Res<()> {
    let sent = sent().await?;
    let dir = golden_dir();
    let want: Vec<String> = (0..sent.bodies.len()).map(golden_name).collect();
    match mode(flag("TONGS_RECORD"), flag("CI"))? {
        Mode::Record => {
            fs::create_dir_all(&dir)?;
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                if path.file_name().is_some_and(|name| name != VERSION_FILE) {
                    fs::remove_file(path)?;
                }
            }
            for (name, body) in want.iter().zip(&sent.bodies) {
                fs::write(dir.join(name), body)?;
            }
            let version = format!("{}\n", WireVersion::CURRENT.get());
            // Only when it changed: the version test reads this file while a recording runs.
            if fs::read_to_string(dir.join(VERSION_FILE)).ok().as_deref() != Some(&version) {
                fs::write(dir.join(VERSION_FILE), version)?;
            }
        }
        Mode::Compare => {
            let mut have: Vec<String> = fs::read_dir(&dir)?
                .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
                .collect::<Result<_, _>>()?;
            have.retain(|name| name != VERSION_FILE);
            have.sort();
            assert_eq!(
                have, want,
                "the golden files are one a request the script sends; re-record with TONGS_RECORD=1 after bumping the wire version"
            );
            for (name, body) in want.iter().zip(&sent.bodies) {
                let golden = fs::read_to_string(dir.join(name))?;
                assert_eq!(
                    &golden, body,
                    "{name}: the bytes the binary sent moved. A change to the wire bumps WireVersion, adds a PREFIX_MOVES entry and re-records (TONGS_RECORD=1 cargo test -p tongs-cli --test prefix)"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn the_goldens_were_recorded_at_the_wire_version_this_build_writes() -> Res<()> {
    let recorded: u32 = fs::read_to_string(golden_dir().join(VERSION_FILE))?
        .trim()
        .parse()?;
    assert_eq!(
        recorded,
        WireVersion::CURRENT.get(),
        "the goldens are of wire version {recorded}, the build writes {}: add a PREFIX_MOVES entry for it and re-record",
        WireVersion::CURRENT.get()
    );
    Ok(())
}

#[test]
fn every_wire_version_has_a_prefix_move_with_a_reason_and_the_last_is_current() {
    assert!(!PREFIX_MOVES.is_empty(), "V1 is the first entry");
    for (index, entry) in PREFIX_MOVES.iter().enumerate() {
        let want = u32::try_from(index + 1).unwrap_or(u32::MAX);
        assert_eq!(
            entry.version.get(),
            want,
            "versions are 1, 2, 3, … with no gap: entry {index}"
        );
        assert!(
            entry.reason.len() > 20,
            "v{want} names why the bytes moved: {:?}",
            entry.reason
        );
    }
    assert_eq!(
        PREFIX_MOVES.first().map(|entry| entry.version),
        Some(WireVersion::V1)
    );
    assert_eq!(
        PREFIX_MOVES.last().map(|entry| entry.version),
        Some(WireVersion::CURRENT)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_request_extends_its_predecessor_byte_for_byte_with_the_answer_the_fake_sent()
-> Res<()> {
    let turns = turns(&sent().await?)?;
    assert_eq!(turns.len(), 5, "the script sends five requests");
    let answers: Vec<bool> = turns
        .iter()
        .map(|turn| matches!(turn.answer, Answer::Complete(_)))
        .collect();
    assert_eq!(
        answers,
        [true, true, false, true, true],
        "the third was cut short by the cancel; the rest are whole"
    );
    let lengths: Vec<usize> = turns.iter().map(|turn| turn.messages.len()).collect();
    assert_eq!(
        lengths,
        [2, 4, 6, 6, 8],
        "system+user; +answer+user; +answer+user; the resume repeats; +answer+user"
    );
    // The script names no break.
    check(&turns, &[]).map_err(Into::into)
}

#[test]
fn the_checker_passes_an_extension_a_repeat_after_a_cut_answer_and_a_named_break() {
    let ok = [
        turn(&[SYSTEM, USER_1], whole("red")),
        turn(&[SYSTEM, USER_1, ASSISTANT_1, USER_2], Answer::Partial),
        turn(&[SYSTEM, USER_1, ASSISTANT_1, USER_2], whole("blue")),
    ];
    assert_eq!(
        check(&ok, &[]),
        Ok(()),
        "an extension with the answer, then an exact repeat of a cut request"
    );
    let extended = [
        turn(&[SYSTEM, USER_1], Answer::Partial),
        turn(&[SYSTEM, USER_1, USER_2], whole("x")),
    ];
    assert_eq!(
        check(&extended, &[]),
        Ok(()),
        "after a cut answer the next list may also extend the last"
    );
    let broken = [
        turn(&[SYSTEM, USER_1], whole("red")),
        turn(
            &[r#"{"role":"system","content":"another"}"#, USER_1],
            whole("red"),
        ),
    ];
    assert_eq!(check(&broken, &[2]), Ok(()), "request 2 is a named break");
}

#[test]
fn the_checker_names_the_request_and_message_that_moved() {
    let changed = [
        turn(&[SYSTEM, USER_1], whole("red")),
        turn(
            &[
                SYSTEM,
                r#"{"role":"user","content":"ONE"}"#,
                ASSISTANT_1,
                USER_2,
            ],
            whole("x"),
        ),
    ];
    let error = check(&changed, &[]).unwrap_err();
    assert!(error.starts_with("request 2: message 1 changed"), "{error}");
    let reordered = [
        turn(&[SYSTEM, USER_1], whole("red")),
        turn(
            &[r#"{"content":"s","role":"system"}"#, USER_1, ASSISTANT_1],
            whole("x"),
        ),
    ];
    assert!(
        check(&reordered, &[])
            .unwrap_err()
            .starts_with("request 2: message 0 changed"),
        "key order is a byte change"
    );
    let shorter = [
        turn(&[SYSTEM, USER_1, USER_2], whole("red")),
        turn(&[SYSTEM, USER_1], whole("x")),
    ];
    assert!(
        check(&shorter, &[])
            .unwrap_err()
            .contains("fewer than request 1's 3")
    );
}

#[test]
fn the_checker_requires_the_answer_the_fake_sent_after_a_whole_answer() {
    let dropped = [
        turn(&[SYSTEM, USER_1], whole("red")),
        turn(&[SYSTEM, USER_1], whole("x")),
    ];
    assert!(
        check(&dropped, &[])
            .unwrap_err()
            .contains("the answer to request 1 is missing")
    );
    let wrong = [
        turn(&[SYSTEM, USER_1], whole("green")),
        turn(&[SYSTEM, USER_1, ASSISTANT_1, USER_2], whole("x")),
    ];
    assert!(
        check(&wrong, &[])
            .unwrap_err()
            .contains("not the assistant message for the answer the fake sent"),
        "red was sent back where green was answered"
    );
    let extra_key = [
        turn(&[SYSTEM, USER_1], whole("red")),
        turn(
            &[
                SYSTEM,
                USER_1,
                r#"{"role":"assistant","content":"red","reasoning_content":"r"}"#,
                USER_2,
            ],
            whole("x"),
        ),
    ];
    assert!(
        check(&extra_key, &[]).is_err(),
        "a field the fake did not send is not the answer as sent"
    );
}

#[test]
fn an_answer_is_read_from_the_stream_the_fake_sent() -> Res<()> {
    let whole_stream = b"data: {\"choices\":[{\"delta\":{\"content\":\"He\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"llo\"}}]}\n\ndata: [DONE]\n\n";
    assert_eq!(
        answer_of(whole_stream)?,
        Answer::Complete("Hello".to_owned())
    );
    let cut = b"data: {\"choices\":[{\"delta\":{\"content\":\"He\"}}]}\n\n";
    assert_eq!(answer_of(cut)?, Answer::Partial, "no [DONE]: cut short");
    assert!(
        answer_of(b"data: {not json}\n\n").is_err(),
        "a chunk that is not JSON is an error, not an empty answer"
    );
    Ok(())
}

#[test]
fn recording_is_refused_when_ci_is_set() {
    assert_eq!(mode(false, false), Ok(Mode::Compare));
    assert_eq!(
        mode(false, true),
        Ok(Mode::Compare),
        "comparing is what CI does"
    );
    assert_eq!(mode(true, false), Ok(Mode::Record));
    let refused = mode(true, true).unwrap_err();
    assert!(
        refused.starts_with("record_in_ci: ") && refused.contains(" — "),
        "{refused}"
    );
}
