use std::time::Duration;

use tokio::time::timeout;
use tongs_core::engine::{ReleaseError, Released};
use tongs_core::image::SizeText;
use tongs_core::run::Session;
use tongs_core::units::{Bytes, Millis};

use crate::signals::Signals;

// PIN(2026-12-21): design value of the cache_release contract with bloomery (tongs-cache-release.md §3): the client
// waits at most 2 s for the answer and does not ask again.
const BOUND_MS: u64 = 2_000;
pub(crate) const BOUND: Duration = Duration::from_millis(BOUND_MS);

pub(crate) async fn at_end(session: &Session) -> Result<Released, ReleaseError> {
    timeout(BOUND, session.release_cache(BOUND))
        .await
        .unwrap_or(Err(ReleaseError::TimedOut {
            waited: Millis::new(BOUND_MS),
        }))
}

pub(crate) async fn of_run(session: &Session, signals: &mut Signals) -> Option<Released> {
    signals.or_exit(at_end(session)).await.ok()?.ok()
}

pub(crate) fn failed_row(error: &ReleaseError) -> Option<String> {
    match error {
        ReleaseError::NotOffered => None,
        ReleaseError::Busy
        | ReleaseError::Status(_)
        | ReleaseError::Malformed { .. }
        | ReleaseError::Unreachable { .. }
        | ReleaseError::TimedOut { .. } => Some(format!(
            "the server kept this session's cache ({error}); it drops it by its own rules (cache_release_failed)"
        )),
    }
}

// WHY: what the server let go of, in counts a person reads; an answer of zeros (nothing was held, or it was released
// already) says nothing.
pub(crate) fn words(released: &Released) -> Option<String> {
    let mut parts = Vec::new();
    if released.states > 0 {
        let states = counted(released.states, "state");
        parts.push(if released.host_bytes > 0 {
            format!("{states} ({})", SizeText(Bytes::new(released.host_bytes)))
        } else {
            states
        });
    }
    if released.slots > 0 {
        parts.push(counted(released.slots, "slot"));
    }
    if released.pending > 0 {
        parts.push(format!(
            "{} when its request ends",
            counted(released.pending, "busy slot")
        ));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

pub(crate) fn released_row(released: &Released) -> Option<String> {
    words(released).map(|words| format!("released this session's cache on the server: {words}"))
}

fn counted(count: u64, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

pub(crate) fn json(released: Option<&Released>) -> serde_json::Value {
    released.map_or(serde_json::Value::Null, |released| {
        serde_json::json!({
            "states": released.states,
            "slots": released.slots,
            "host_bytes": released.host_bytes,
            "slot_positions": released.slot_positions,
            "gave_back": released.gave_back,
            "pending": released.pending,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_not_offered_says_nothing_and_any_other_failure_is_one_named_row() {
        assert_eq!(failed_row(&ReleaseError::NotOffered), None);
        let row = failed_row(&ReleaseError::Status(400)).unwrap_or_default();
        assert!(
            row.starts_with("the server kept this session's cache (")
                && row.ends_with(" (cache_release_failed)"),
            "a row leads with words and its name ends it: {row}"
        );
        assert!(row.contains("400"), "{row}");
        assert!(!row.contains('\n'), "one row: {row}");
    }

    #[test]
    fn a_release_is_one_row_of_what_the_server_let_go_and_an_answer_of_zeros_is_none() {
        let answer = Released {
            states: 3,
            slots: 1,
            host_bytes: 187_695_104,
            slot_positions: 3480,
            gave_back: None,
            pending: 0,
        };
        assert_eq!(
            released_row(&answer).as_deref(),
            Some("released this session's cache on the server: 3 states (179 MiB), 1 slot")
        );
        let one = Released {
            states: 1,
            slots: 0,
            host_bytes: 0,
            pending: 2,
            ..answer
        };
        assert_eq!(
            words(&one).as_deref(),
            Some("1 state, 2 busy slots when its request ends")
        );
        assert_eq!(
            released_row(&Released::default()),
            None,
            "nothing held, or released already: no row"
        );
    }

    #[test]
    fn the_answer_is_its_counts_and_none_is_null() {
        assert_eq!(json(None), serde_json::Value::Null);
        let answer = Released {
            states: 3,
            slots: 1,
            host_bytes: 8192,
            slot_positions: 120,
            gave_back: Some(1 << 20),
            pending: 0,
        };
        assert_eq!(
            json(Some(&answer)),
            serde_json::json!({"states": 3, "slots": 1, "host_bytes": 8192, "slot_positions": 120, "gave_back": 1_048_576, "pending": 0})
        );
    }
}
