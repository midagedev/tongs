use tongs_core::engine::openai::{
    ConnectError, Endpoint, Millis as WireMillis, OpenAiConfig, RetryAfter, ServerError,
    ServerState, Timeouts,
};

use super::*;
use crate::exit::Exit;

const SERVER: &str = "http://127.0.0.1:8080";

#[test]
fn the_live_line_names_the_server_the_seconds_waited_and_the_way_out() {
    assert_eq!(
        live(SERVER, Millis::new(48_000), 80),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s (Ctrl-C stops waiting)"
    );
    assert_eq!(
        live(SERVER, Millis::new(999), 80),
        "tongs: http://127.0.0.1:8080 is loading the model · 0 s (Ctrl-C stops waiting)",
        "whole seconds, rounded down: a wait of 999 ms has lasted 0 s"
    );
    assert_eq!(
        live(SERVER, Millis::new(61_500), 80),
        "tongs: http://127.0.0.1:8080 is loading the model · 61 s (Ctrl-C stops waiting)"
    );
}

#[test]
fn a_narrow_terminal_loses_the_way_out_first_then_the_servers_address_and_never_wraps() {
    let line = live(SERVER, Millis::new(48_000), 60);
    assert_eq!(
        line,
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s"
    );
    let cut = live(SERVER, Millis::new(48_000), 50);
    assert_eq!(cut, "tongs: http://127.0.… is loading the model · 48 s");
    for cols in 0..=100 {
        let line = live(SERVER, Millis::new(48_000), cols);
        assert!(
            line.chars().count() < usize::from(cols).max(1),
            "{cols} columns: `{line}` is {} wide",
            line.chars().count()
        );
    }
}

#[test]
fn the_line_of_a_run_names_the_wait_it_will_make() {
    assert_eq!(
        once(SERVER, Millis::new(600_000)),
        "tongs: http://127.0.0.1:8080 is loading the model — waiting for it, at most 600 s (Ctrl-C stops)"
    );
}

/// A configuration whose first-byte limit is `seconds`.
fn config(seconds: u64) -> OpenAiConfig {
    let endpoint = Endpoint::parse(SERVER).expect("a literal endpoint");
    OpenAiConfig::new(endpoint)
        .timeouts(Timeouts::default().with_first_byte(std::time::Duration::from_secs(seconds)))
}

fn loading() -> ConnectError {
    ConnectError::Named {
        endpoint: SERVER.to_owned(),
        state: ServerState::Loading,
        status: 503,
        error: Box::new(ServerError {
            message: "Loading model".to_owned(),
            kind: Some("unavailable_error".to_owned()),
            code: None,
        }),
    }
}

#[test]
fn a_run_waits_as_long_as_the_transport_does_unless_timeout_is_shorter() {
    let timeout = |seconds| NonZeroU64::new(seconds);
    assert_eq!(Limit::of(&config(600), None).wait, Millis::new(600_000));
    assert_eq!(
        Limit::of(&config(600), timeout(30)).wait,
        Millis::new(30_000),
        "--timeout 30 ends the wait at 30 s"
    );
    assert_eq!(
        Limit::of(&config(600), timeout(3_600)).wait,
        Millis::new(600_000),
        "a longer --timeout does not lengthen the wait: the transport's own limit stands"
    );
}

/// The connect's own failure, with no address to say where it came from.
fn own(error: ConnectError) -> Failure {
    Failure::Connect { error, from: None }
}

#[test]
fn a_wait_that_timeout_ended_is_timed_out_and_every_other_end_is_the_connects_own() {
    let short = Limit::of(&config(600), NonZeroU64::new(30));
    assert!(
        matches!(short.ended(loading(), own), Failure::LoadingTimedOut { seconds, .. } if seconds.get() == 30),
        "--timeout ran out while the server was loading"
    );
    assert_eq!(
        short.ended(loading(), own).exit(),
        Exit::TimedOut,
        "and ends with the exit of every other way --timeout ends a run"
    );
    let transport = Limit::of(&config(600), None);
    assert!(
        matches!(
            transport.ended(loading(), own),
            Failure::Connect {
                error: ConnectError::Named {
                    state: ServerState::Loading,
                    ..
                },
                ..
            }
        ),
        "the transport's limit ran out: the server's state, loading"
    );
    let busy = ConnectError::Named {
        endpoint: SERVER.to_owned(),
        state: ServerState::Busy {
            retry_after: RetryAfter::Delay(WireMillis::new(7_000)),
        },
        status: 503,
        error: Box::new(ServerError {
            message: "all slots are busy".to_owned(),
            kind: Some("unavailable_error".to_owned()),
            code: None,
        }),
    };
    assert!(
        matches!(short.ended(busy, own), Failure::Connect { .. }),
        "a server that is busy is not a timeout: it is named"
    );
}
