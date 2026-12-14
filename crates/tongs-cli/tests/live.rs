#![cfg(test)]

mod common;

use std::ffi::OsStr;
use std::time::Duration;

use common::{DEADLINE, Res, Tmp, script, tongs};

// PIN(2026-12-09): ten minutes covers five turns of a large local model; the first live run sets it.
const LIVE_DEADLINE: Duration = DEADLINE.saturating_mul(10);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Gate {
    live: Option<String>,
    endpoint: Option<String>,
}

impl Gate {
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
