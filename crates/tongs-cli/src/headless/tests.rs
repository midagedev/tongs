//! What `tongs run PROMPT` hands the harness from its settings.

use std::num::NonZeroU64;

use super::{Limits, Millis, STREAM_IDLE, limits_of};
use crate::config::{Given, Origin, Resolved};

/// Added 2026-12-13: a stream that began may say nothing for the default idle limit until the flag or the file names
/// another, given in seconds. FAIL-first: the limit did not exist, `Limits::idle` was absent and a silent stream was
/// waited for until the run's token fired.
#[test]
fn the_idle_limit_of_a_run_is_the_default_until_a_flag_or_the_file_names_another() {
    assert_eq!(limits_of(&Resolved::default()).idle, Some(STREAM_IDLE));
    let given = |seconds, origin| Given {
        value: NonZeroU64::new(seconds).unwrap(),
        origin,
    };
    let settings = Resolved {
        idle_timeout: Some(given(45, Origin::Flag)),
        ..Resolved::default()
    };
    assert_eq!(limits_of(&settings).idle, Some(Millis::new(45_000)));
    assert_eq!(
        limits_of(&settings).turns,
        Limits::default().turns,
        "nothing else of the limits moved"
    );
}
