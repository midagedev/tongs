//! The transport's small parts: the connect limit, the `Retry-After` and `Content-Type` readers.

use std::future::{Future, pending, ready};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER};

use super::super::units::UnixMillis;
use super::*;

/// What a test connector does when called.
#[derive(Clone, Copy)]
enum Behaviour {
    /// Never finishes: a black-holed address.
    Hang,
    /// Fails at once.
    Refuse,
    /// Succeeds at once.
    Connect,
}

/// A stand-in for the connector under the limit.
#[derive(Clone)]
struct Stub(Behaviour);

impl Service<Uri> for Stub {
    type Response = u8;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<u8, io::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), io::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _uri: Uri) -> Self::Future {
        match self.0 {
            Behaviour::Hang => Box::pin(pending()),
            Behaviour::Refuse => Box::pin(ready(Err(io::Error::from(
                io::ErrorKind::ConnectionRefused,
            )))),
            Behaviour::Connect => Box::pin(ready(Ok(7))),
        }
    }
}

async fn connect(behaviour: Behaviour, limit: Duration) -> Result<u8, ConnectFailure> {
    let mut connector = TimedConnector {
        inner: Stub(behaviour),
        limit,
    };
    std::future::poll_fn(|cx| connector.poll_ready(cx)).await?;
    connector.call(Uri::from_static("http://h/")).await
}

#[tokio::test]
async fn a_connect_that_never_finishes_fails_at_the_limit() {
    let started = Instant::now();
    let failure = connect(Behaviour::Hang, Duration::from_millis(80))
        .await
        .expect_err("it hangs");
    assert!(
        matches!(failure, ConnectFailure::TimedOut { limit } if limit == Duration::from_millis(80)),
        "the limit ran out: {failure:?}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(80),
        "after the whole limit: {:?}",
        started.elapsed()
    );
    assert!(
        failure.to_string().contains("80 ms") || failure.to_string().contains("80ms"),
        "it names the limit: {failure}"
    );
}

#[tokio::test]
async fn a_connect_that_fails_keeps_its_cause_and_one_that_works_passes_through() {
    let failure = connect(Behaviour::Refuse, Duration::from_secs(5))
        .await
        .expect_err("refused");
    assert!(matches!(failure, ConnectFailure::Failed(_)), "{failure:?}");
    let cause = Error::source(&failure)
        .map(ToString::to_string)
        .unwrap_or_default();
    assert!(
        cause.contains("refused"),
        "the cause is the source: {cause:?}"
    );
    assert_eq!(
        connect(Behaviour::Connect, Duration::from_secs(5))
            .await
            .expect("connects"),
        7,
        "a response passes through"
    );
}

fn retry_header(value: &'static str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(RETRY_AFTER, HeaderValue::from_static(value));
    headers
}

#[test]
fn retry_after_is_seconds_in_milliseconds_or_a_date_and_anything_else_is_no_hint() {
    assert_eq!(
        retry_after(&retry_header("2")),
        Some(RetryAfter::Delay(Millis::new(2000))),
        "delta-seconds"
    );
    assert_eq!(
        retry_after(&retry_header(" 30 ")),
        Some(RetryAfter::Delay(Millis::new(30_000))),
        "spaces around it"
    );
    assert_eq!(
        retry_after(&retry_header("0")),
        Some(RetryAfter::Delay(Millis::new(0))),
        "zero is a hint to retry at once"
    );
    assert_eq!(
        retry_after(&retry_header("18446744073709551615")),
        Some(RetryAfter::Delay(Millis::new(u64::MAX))),
        "a delay too long for a count is the longest one"
    );
    // RE-PIN 2026-12-12: the HTTP-date form was in this list of values that are no hint, because reading it needs a clock
    // and the wire layer had none to give; it is read now as the instant it names and the run (which holds the clock
    // seat) turns it into a wait. FAIL-first: with the date still in the list below, this line failed
    // on `Some(At(..))`.
    assert_eq!(
        retry_after(&retry_header("Wed, 21 Oct 2015 07:28:00 GMT")),
        Some(RetryAfter::At(UnixMillis::new(1_445_412_480_000))),
        "an HTTP-date is the instant it names"
    );
    for odd in [
        "soon",
        "-1",
        "1.5",
        "",
        "Wednesday, 21-Oct-15 07:28:00 GMT",
        "Wed Oct 21 07:28:00 2015",
    ] {
        assert_eq!(retry_after(&retry_header(odd)), None, "{odd:?} is no hint");
    }
    assert_eq!(retry_after(&HeaderMap::new()), None, "no header, no hint");
}

#[test]
fn an_event_stream_is_named_whatever_its_parameters_and_case() {
    for yes in [
        "text/event-stream",
        "text/event-stream; charset=utf-8",
        "Text/Event-Stream",
        " text/event-stream ;x=y",
    ] {
        assert!(is_event_stream(&HeaderValue::from_static(yes)), "{yes:?}");
    }
    for no in [
        "application/json",
        "text/html",
        "text/event-streams",
        "text/plain; text/event-stream",
        "",
    ] {
        assert!(!is_event_stream(&HeaderValue::from_static(no)), "{no:?}");
    }
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    assert!(
        headers
            .get(CONTENT_TYPE)
            .is_some_and(|kind| !is_event_stream(kind)),
        "a JSON answer is not a stream"
    );
}

#[test]
fn the_defaults_are_the_design_values() {
    let timeouts = Timeouts::default();
    assert_eq!(
        (timeouts.connect, timeouts.first_byte),
        (Duration::from_secs(10), Duration::from_secs(600)),
        "10 s to connect; 600 s to the first byte, a ceiling above any first-token limit the run sets (design §6.3)"
    );
}

#[test]
fn each_builder_sets_its_part_and_keeps_the_other_two() {
    let base = Timeouts::default()
        .with_connect(Duration::from_millis(1))
        .with_first_byte(Duration::from_millis(2))
        .with_drain(Duration::from_millis(3));
    assert_eq!(
        (base.connect, base.first_byte, base.drain),
        (
            Duration::from_millis(1),
            Duration::from_millis(2),
            Duration::from_millis(3)
        ),
        "three builders in a row set three different parts"
    );
    let moved = [
        base.with_connect(Duration::from_secs(9)),
        base.with_first_byte(Duration::from_secs(9)),
        base.with_drain(Duration::from_secs(9)),
    ];
    for (n, timeouts) in moved.iter().enumerate() {
        let parts = [timeouts.connect, timeouts.first_byte, timeouts.drain];
        let expected = [
            Duration::from_millis(1),
            Duration::from_millis(2),
            Duration::from_millis(3),
        ];
        for (at, (part, was)) in parts.iter().zip(expected).enumerate() {
            let want = if at == n { Duration::from_secs(9) } else { was };
            assert_eq!(
                *part, want,
                "builder {n} moves part {n} and leaves part {at} as it was"
            );
        }
    }
}

mod tls;
