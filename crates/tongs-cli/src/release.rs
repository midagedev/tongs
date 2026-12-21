use std::time::Duration;

use tokio::time::timeout;
use tongs_core::engine::{ReleaseError, Released};
use tongs_core::run::Session;
use tongs_core::units::Millis;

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
            "cache_release_failed: the server kept this session's cache ({error}); it drops it by its own rules"
        )),
    }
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
        assert!(row.starts_with("cache_release_failed: "), "{row}");
        assert!(row.contains("400"), "{row}");
        assert!(!row.contains('\n'), "one row: {row}");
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
