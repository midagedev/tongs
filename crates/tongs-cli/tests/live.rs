#![cfg(test)]
//! The live gate (design §15.4): the M0 script against a real server, by the real binary. It is `#[ignore]`d and
//! closed unless the person who runs it opens it, so `cargo test` never reaches an engine:
//!
//! ```text
//! TONGS_LIVE=1 TONGS_ENDPOINT=http://127.0.0.1:8080 cargo test -p tongs-cli --test live -- --ignored m0 --nocapture
//! ```
//!
//! Without both variables the test fails by name (`live_gate_closed`) before it starts anything. `TONGS_MODEL` names
//! the model when the server serves several, `TONGS_REUSE` is a `--reuse` fact (without one every line with counts is
//! `no_floor`, as design §4.3 says of M0's live runs) and `TONGS_EXCLUSIVE=1` adds `--exclusive`. The test prints the
//! five outcome lines and checks their shape, not their numbers: a live model's counts are its own.

mod common;

use std::ffi::OsStr;
use std::time::Duration;

use common::{DEADLINE, Res, Tmp, script, tongs};

/// How long the live run may take. Five model turns on a slow machine are minutes; a hang is not.
// PIN(2026-12-09): ten minutes covers five turns of a large local model; the lead sets it from the first live run.
const LIVE_DEADLINE: Duration = DEADLINE.saturating_mul(10);

/// The values the gate reads from the environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Gate {
    /// `TONGS_LIVE`.
    live: Option<String>,
    /// `TONGS_ENDPOINT`.
    endpoint: Option<String>,
}

impl Gate {
    /// The endpoint to run against, or the refusal that names the gate and how to open it.
    fn open(&self) -> Result<&str, String> {
        let live = self.live.as_deref() == Some("1");
        match (
            live,
            self.endpoint
                .as_deref()
                .filter(|endpoint| !endpoint.is_empty()),
        ) {
            (true, Some(endpoint)) => Ok(endpoint),
            (live, endpoint) => {
                let missing: Vec<&str> = [
                    (!live).then_some("TONGS_LIVE=1"),
                    endpoint.is_none().then_some("TONGS_ENDPOINT=URL"),
                ]
                .into_iter()
                .flatten()
                .collect();
                Err(format!(
                    "live_gate_closed: {} not set — run `{} cargo test -p tongs-cli --test live -- --ignored m0 --nocapture`",
                    missing.join(" and "),
                    "TONGS_LIVE=1 TONGS_ENDPOINT=URL"
                ))
            }
        }
    }
}

/// An environment variable, `None` when unset or not UTF-8. This and nothing else here reads the environment.
#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place this live test reads the environment"
)]
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[test]
fn the_gate_is_closed_without_both_variables_and_says_which_is_missing() {
    let gate = |live: Option<&str>, endpoint: Option<&str>| Gate {
        live: live.map(str::to_owned),
        endpoint: endpoint.map(str::to_owned),
    };
    assert_eq!(gate(Some("1"), Some("http://h:1")).open(), Ok("http://h:1"));
    let both = gate(None, None).open().unwrap_err();
    assert!(
        both.starts_with("live_gate_closed: TONGS_LIVE=1 and TONGS_ENDPOINT=URL not set — run `"),
        "{both}"
    );
    let no_endpoint = gate(Some("1"), None).open().unwrap_err();
    assert!(
        no_endpoint.starts_with("live_gate_closed: TONGS_ENDPOINT=URL not set"),
        "{no_endpoint}"
    );
    let not_one = gate(Some("yes"), Some("http://h:1")).open().unwrap_err();
    assert!(
        not_one.starts_with("live_gate_closed: TONGS_LIVE=1 not set"),
        "only 1 opens it: {not_one}"
    );
    let empty = gate(Some("1"), Some("")).open().unwrap_err();
    assert!(
        empty.contains("TONGS_ENDPOINT=URL"),
        "an empty URL is no URL: {empty}"
    );
    assert!(
        both.contains("-- --ignored m0"),
        "it says how to select this test: {both}"
    );
}

#[tokio::test]
#[ignore = "live: needs TONGS_LIVE=1 and TONGS_ENDPOINT, a real server"]
async fn m0_against_a_live_server() -> Res<()> {
    let gate = Gate {
        live: env("TONGS_LIVE"),
        endpoint: env("TONGS_ENDPOINT"),
    };
    let endpoint = gate.open()?;
    let (model, reuse, exclusive) = (
        env("TONGS_MODEL"),
        env("TONGS_REUSE"),
        env("TONGS_EXCLUSIVE").as_deref() == Some("1"),
    );
    let state = Tmp::new()?;
    let script = script("m0.txt");
    let mut args: Vec<&OsStr> = vec![
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(endpoint),
        OsStr::new("--script"),
        script.as_os_str(),
        OsStr::new("--state-dir"),
        state.path().as_os_str(),
    ];
    if let Some(model) = &model {
        args.extend([OsStr::new("--model"), OsStr::new(model)]);
    }
    if let Some(reuse) = &reuse {
        args.extend([OsStr::new("--reuse"), OsStr::new(reuse)]);
    }
    if exclusive {
        args.push(OsStr::new("--exclusive"));
    }
    let ran = tongs(LIVE_DEADLINE, &args, &[]).await?;
    println!("endpoint {endpoint}\n{}", ran.stdout);
    assert_eq!(
        ran.code,
        Some(0),
        "the script ran to its end; stderr: {}",
        ran.stderr
    );

    let lines = ran.lines();
    assert_eq!(lines.len(), 5, "one line a model turn: {lines:?}");
    for (at, line) in lines.iter().enumerate() {
        let fields: Vec<&str> = line.split(' ').collect();
        assert_eq!(
            fields.len(),
            7,
            "turn prompt cached reread floor verdict end: {line}"
        );
        assert_eq!(
            fields[0],
            (at + 1).to_string(),
            "the turns are numbered in order: {line}"
        );
    }
    let field = |line: usize, at: usize| {
        lines[line]
            .split(' ')
            .nth(at)
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(
        (field(2, 5), field(2, 6)),
        ("not_reported".to_owned(), "cancelled".to_owned()),
        "the third turn is the one the script cancels"
    );
    for line in [0, 1, 3, 4] {
        let end = field(line, 6);
        assert!(
            end == "stop" || end == "length",
            "line {}: the answer ended `{end}`, not a finish",
            line + 1
        );
    }
    if reuse.is_none() {
        for line in [0, 1, 3, 4] {
            let verdict = field(line, 5);
            assert!(
                verdict == "no_floor" || verdict == "not_reported",
                "with no reuse fact: {verdict}"
            );
        }
    }
    Ok(())
}
