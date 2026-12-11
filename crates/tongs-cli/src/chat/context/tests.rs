//! The context policy: when a compaction is due and how long a summary may be, on windows of every size.

use tongs_core::compaction::INSTRUCTION;

use super::*;

fn known(window: u64, at: CompactAt) -> Context {
    Context::of(Some(window), at)
}

#[test]
fn a_window_the_file_does_not_name_never_compacts_and_bounds_nothing() {
    for at in [CompactAt::DEFAULT, CompactAt::Percent(1), CompactAt::Off] {
        let context = Context::of(None, at);
        assert_eq!(context, Context::Unknown, "no window, whatever the share");
        assert_eq!(context.window(), None);
        assert_eq!(
            context.limit(),
            None,
            "the session's own bound is all there is"
        );
        for prompt in [0, 1, 131_072, u64::MAX] {
            assert!(
                !context.due(Tokens::new(prompt)),
                "no window, so no prompt of {prompt} tokens is a share of it"
            );
        }
    }
}

#[test]
fn a_window_of_zero_is_no_window() {
    // The file refuses it; were one to reach here it would divide nothing and compact on every prompt.
    assert_eq!(Context::of(Some(0), CompactAt::DEFAULT), Context::Unknown);
}

#[test]
fn compaction_is_due_at_the_share_and_not_below_it() {
    let context = known(1_000, CompactAt::Percent(75));
    assert!(!context.due(Tokens::new(0)));
    assert!(!context.due(Tokens::new(749)), "one token under the line");
    assert!(context.due(Tokens::new(750)), "at the line");
    assert!(context.due(Tokens::new(751)));
    assert!(
        context.due(Tokens::new(5_000)),
        "past the window itself, which a prompt the engine took can be"
    );
    // A window that does not divide by a hundred: the line is the exact share, not a rounded one.
    let odd = known(131_072, CompactAt::Percent(75));
    assert!(!odd.due(Tokens::new(98_303)), "75 % of 131072 is 98304");
    assert!(odd.due(Tokens::new(98_304)));
}

#[test]
fn a_count_from_the_wire_cannot_overflow_the_share() {
    let context = known(1_000_000_000, CompactAt::Percent(99));
    assert!(context.due(Tokens::new(u64::MAX)));
    assert!(!context.due(Tokens::new(0)));
}

#[test]
fn off_is_never_due_and_still_has_a_window_for_the_meter() {
    let context = known(131_072, CompactAt::Off);
    assert_eq!(context.window(), Some(Tokens::new(131_072)));
    assert!(
        !context.due(Tokens::new(u64::MAX)),
        "off is off at any size"
    );
}

#[test]
fn a_summary_may_take_an_eighth_of_the_window_and_never_nothing() {
    assert_eq!(
        known(131_072, CompactAt::DEFAULT).limit(),
        Some(Tokens::new(16_384))
    );
    assert_eq!(
        known(8_192, CompactAt::Off).limit(),
        Some(Tokens::new(1_024)),
        "the bound holds with the share off: it is the window's"
    );
    assert_eq!(
        known(3, CompactAt::Off).limit(),
        Some(Tokens::new(1)),
        "a window under eight tokens still lets a summary say one"
    );
}

#[test]
fn the_default_share_leaves_the_summary_request_its_room() {
    // 2026-12-11: the derivation in the module's text. At the line the prompt is `p % of W`; the summary request adds the
    // instruction (at most its byte length in tokens) and may answer with `L = W / 8`; what is left of the window is the
    // room for the turn's last answer and the prompt's growth past the line.
    let CompactAt::Percent(percent) = CompactAt::DEFAULT else {
        panic!("the default is a share");
    };
    let instruction = u64::try_from(INSTRUCTION.len()).expect("the instruction's length fits");
    // The window from which the default holds a sixteenth: `W / 8 - I >= W / 16` is `W >= 16 I`.
    assert_eq!(
        16 * instruction,
        8_000,
        "the instruction is 500 bytes: re-derive the module's text when it changes"
    );
    for window in [
        8_192_u64, 16_384, 32_768, 65_536, 131_072, 262_144, 1_000_000,
    ] {
        let context = known(window, CompactAt::DEFAULT);
        let line = window * u64::from(percent) / 100;
        let limit = context
            .limit()
            .expect("a known window bounds the summary")
            .get();
        let room = window
            .checked_sub(line + limit + instruction)
            .expect("the line, the summary and its instruction fit in the window");
        assert!(
            room >= window / 16,
            "window {window}: {room} tokens of room are left past the line, under a sixteenth of the window"
        );
    }
    // Below it the default does not hold the sixteenth: the module's text says so, and the file names a lower share.
    let small = 4_096_u64;
    let line = small * u64::from(percent) / 100;
    let limit = known(small, CompactAt::DEFAULT)
        .limit()
        .expect("a known window bounds the summary")
        .get();
    assert!(
        small - (line + limit + instruction) < small / 16,
        "the 4096-token window is one the text says the default leaves short"
    );
}
