//! The context policy: when a compaction is due and how long a summary may be, on windows of every size.

use tongs_core::compaction::INSTRUCTION;

use super::*;

fn known(window: u64, at: CompactAt) -> Context {
    Context::of(Some(window), at)
}

/// The share of `percent`, which the test names in range.
fn share(percent: u8) -> Percent {
    Percent::new(percent).expect("a share from 1 to 99")
}

/// The policy a known window holds.
fn policy_of(context: Context) -> Policy {
    let Context::Known { policy, .. } = context else {
        panic!("a known window: {context:?}");
    };
    policy
}

#[test]
fn a_window_the_file_does_not_name_never_compacts_and_bounds_nothing() {
    for at in [
        CompactAt::DEFAULT,
        CompactAt::Percent(share(1)),
        CompactAt::Off,
    ] {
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
    let context = known(1_000, CompactAt::Percent(share(75)));
    assert!(!context.due(Tokens::new(0)));
    assert!(!context.due(Tokens::new(749)), "one token under the line");
    assert!(context.due(Tokens::new(750)), "at the line");
    assert!(context.due(Tokens::new(751)));
    assert!(
        context.due(Tokens::new(5_000)),
        "past the window itself, which a prompt the engine took can be"
    );
    // A window that does not divide by a hundred: the line is the exact share, not a rounded one.
    let odd = known(131_072, CompactAt::Percent(share(75)));
    assert!(!odd.due(Tokens::new(98_303)), "75 % of 131072 is 98304");
    assert!(odd.due(Tokens::new(98_304)));
}

#[test]
fn a_count_from_the_wire_cannot_overflow_the_share() {
    let context = known(1_000_000_000, CompactAt::Percent(share(99)));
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
fn twenty_images_on_the_path_call_for_a_compaction_by_the_same_policy_and_not_nineteen() {
    let armed = known(131_072, CompactAt::DEFAULT);
    assert_eq!(
        IMAGES_ARM, 20,
        "the request bound of the engines that publish one"
    );
    assert!(
        !armed.due_by_images(0),
        "a path with no image is not due by images"
    );
    assert!(
        !armed.due_by_images(IMAGES_ARM - 1),
        "nineteen images are a request that still fits"
    );
    assert!(
        armed.due_by_images(IMAGES_ARM),
        "twenty are the bound: the next one would be refused"
    );
    assert!(
        armed.due_by_images(IMAGES_ARM + 5),
        "and more is later than that"
    );
    let off = known(131_072, CompactAt::Off);
    assert!(
        !off.due_by_images(1_000),
        "off is off for images too: only /compact compacts"
    );
    assert!(
        !known(131_072, CompactAt::DEFAULT)
            .stopped()
            .due_by_images(1_000),
        "a stopped policy asks again for nothing, by tokens or by images"
    );
    assert!(
        !Context::Unknown.due_by_images(1_000),
        "an engine with no window named has no policy to arm"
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
fn the_summary_cap_follows_the_share_the_policy_compacts_at() {
    // 2026-12-13: `Line::limit` derives the cap from the window and the line's share, so the chat gives it the policy's
    // own share (armed or stopped) and, for `off`, the default's: the table is in `tongs_core::compaction`'s tests.
    let sixty = CompactAt::Percent(share(60));
    assert_eq!(
        known(16_384, CompactAt::DEFAULT).limit(),
        Some(Tokens::new(2_367)),
        "at the default 75 %, a window of 16384 gains a little over an eighth"
    );
    assert_eq!(
        known(16_384, sixty).limit(),
        Some(Tokens::new(4_096)),
        "at 60 % the window leaves the measured 4096"
    );
    assert_eq!(
        known(16_384, sixty).stopped().limit(),
        Some(Tokens::new(4_096)),
        "a stopped policy keeps its share"
    );
    assert_eq!(
        known(16_384, CompactAt::Off).limit(),
        known(16_384, CompactAt::DEFAULT).limit(),
        "off has no line: the default's"
    );
}

#[test]
fn the_default_share_leaves_the_summary_request_its_room() {
    // 2026-12-11: the derivation in the module's text. At the line the prompt is `p % of W`; the summary request adds the
    // instruction (at most its byte length in tokens) and may answer with `L = W / 8`; what is left of the window is the
    // room for the turn's last answer and the prompt's growth past the line. Re-derived the same day for the review's S4,
    // which made the instruction 619 bytes (it was 500, and 16 I was 8000): the 8192-token window no longer holds a
    // sixteenth (1024 - 619 = 405 < 512), so the smallest window the loop names is 16384 and the one the text calls short
    // is 8192.
    let CompactAt::Percent(percent) = CompactAt::DEFAULT else {
        panic!("the default is a share");
    };
    let percent = percent.get();
    let instruction = u64::try_from(INSTRUCTION.len()).expect("the instruction's length fits");
    // The window from which the default holds a sixteenth: `W / 8 - I >= W / 16` is `W >= 16 I`.
    assert_eq!(
        16 * instruction,
        9_904,
        "the instruction is 619 bytes: re-derive the module's text when it changes"
    );
    for window in [16_384_u64, 32_768, 65_536, 131_072, 262_144, 1_000_000] {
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
    let small = 8_192_u64;
    let line = small * u64::from(percent) / 100;
    let limit = known(small, CompactAt::DEFAULT)
        .limit()
        .expect("a known window bounds the summary")
        .get();
    assert!(
        small - (line + limit + instruction) < small / 16,
        "the 8192-token window is one the text says the default leaves short"
    );
}

#[test]
fn a_policy_is_stopped_and_armed_again_and_off_is_neither() {
    let armed = known(131_072, CompactAt::DEFAULT);
    assert_eq!(policy_of(armed), Policy::Armed(share(75)));
    let stopped = armed.stopped();
    assert_eq!(policy_of(stopped), Policy::Stopped(share(75)));
    assert!(
        !stopped.due(Tokens::new(u64::MAX)),
        "a stopped policy is due at no size: only `/compact` compacts"
    );
    assert_eq!(
        stopped.stopped(),
        stopped,
        "stopping what is stopped changes nothing"
    );
    let again = stopped.armed();
    assert_eq!(
        again, armed,
        "arming it again keeps the share and the window"
    );
    assert!(again.due(Tokens::new(98_304)));
    let off = known(131_072, CompactAt::Off);
    assert_eq!(off.stopped(), off, "off has nothing to stop");
    assert_eq!(off.armed(), off, "and arming does not turn it on");
    assert_eq!(Context::Unknown.stopped(), Context::Unknown);
    assert_eq!(Context::Unknown.armed(), Context::Unknown);
}

#[test]
fn the_window_comes_from_the_file_or_the_server_and_a_difference_is_named_and_not_settled_in_silence()
 {
    let tokens = Tokens::new;
    assert_eq!(Window::settle(None, None), Window::Unnamed);
    assert_eq!(
        Window::settle(None, Some(tokens(16_384))),
        Window::Server(tokens(16_384)),
        "the file names none: the server's window is used"
    );
    assert_eq!(
        Window::settle(Some(8_192), None),
        Window::File(tokens(8_192)),
        "a server that declares none contradicts nothing"
    );
    assert_eq!(
        Window::settle(Some(16_384), Some(tokens(16_384))),
        Window::File(tokens(16_384)),
        "the same number twice is the file's"
    );
    let differ = Window::settle(Some(8_192), Some(tokens(16_384)));
    assert_eq!(
        differ,
        Window::Differ {
            file: tokens(8_192),
            server: tokens(16_384)
        }
    );
    assert_eq!(differ.tokens(), Some(8_192), "the file's is in force");
    assert_eq!(
        Window::settle(Some(0), Some(tokens(0))),
        Window::Unnamed,
        "a window of zero is none, from either"
    );
    assert_eq!(Window::settle(None, None).tokens(), None);
}

// RE-PIN(2026-12-12): these rows were `context: N is the server's window…` in the refusal grammar, which the
// chat drew as `refused: context: …` before the first prompt: a fact about the window read as a refusal (the first-run
// audit). The facts are the same numbers, now said as sentences that say what they mean for the person (the
// window the server declares, what the meter counts against, and where compaction is armed), and drawn as information.
#[test]
fn the_row_says_where_the_window_came_from_only_when_the_file_did_not_say_it_alone() {
    let tokens = Tokens::new;
    let armed = CompactAt::DEFAULT;
    assert_eq!(Window::Unnamed.note(armed), None);
    assert_eq!(
        Window::File(tokens(8_192)).note(armed),
        None,
        "the person wrote it"
    );
    assert_eq!(
        Window::Server(tokens(16_384)).note(armed).as_deref(),
        Some(
            "the server declares a context window of 16384 tokens (at /props) and the config file names none, so the meter counts against it and the chat compacts on its own at 75 % of it — write `context` in the engine's entry to name another"
        )
    );
    assert_eq!(
        Window::Differ {
            file: tokens(8_192),
            server: tokens(16_384)
        }
        .note(armed)
        .as_deref(),
        Some(
            "the config file names a context window of 8192 tokens and the server declares 16384 tokens (at /props): the chat uses the file's 8192 tokens, and compacts on its own at 75 % of it — fix `context` in the engine's entry, or remove it to use the server's"
        ),
        "both numbers, and which is used"
    );
}

#[test]
fn the_row_says_where_compaction_is_armed_or_that_it_is_off() {
    let server = Window::Server(Tokens::new(8_192));
    let row = |compact| server.note(compact).unwrap_or_default();
    assert!(
        row(CompactAt::Percent(Percent::DEFAULT)).contains("compacts on its own at 75 % of it"),
        "the default share"
    );
    let ninety = Percent::new(90).map_or(CompactAt::Off, CompactAt::Percent);
    assert!(
        row(ninety).contains("compacts on its own at 90 % of it"),
        "the file's share"
    );
    let off = row(CompactAt::Off);
    assert!(
        off.contains("does not compact on its own") && !off.contains(" % "),
        "{off}"
    );
}

#[test]
fn the_row_of_an_unread_model_list_names_what_it_leaves_unknown_and_only_that() {
    let model = ModelName::new("hosted-model");
    let blind = Sight::decide(None, None);
    let both = unlisted_row(
        &model,
        NoList::Refused { status: 404 },
        Window::Unnamed,
        blind,
    );
    assert_eq!(
        both,
        "the server's list of its models could not be read (GET /v1/models: http_404), so hosted-model is used as named and was not checked against the server. The context window and whether it takes images are unknown here — write `context` and `vision` in the engine's entry to say them"
    );
    let window_known = unlisted_row(
        &model,
        NoList::NotAList,
        Window::File(Tokens::new(8_192)),
        blind,
    );
    assert!(
        window_known.contains("(GET /v1/models: not_openai)")
            && window_known.ends_with(". Whether it takes images is unknown here — write `vision` in the engine's entry to say it"),
        "{window_known}"
    );
    let sight_known = unlisted_row(
        &model,
        NoList::Refused { status: 500 },
        Window::Unnamed,
        Sight::decide(Some(false), None),
    );
    assert!(
        sight_known.ends_with(
            ". The context window is unknown here — write `context` in the engine's entry to say it"
        ),
        "{sight_known}"
    );
    let nothing = unlisted_row(
        &model,
        NoList::Refused { status: 404 },
        Window::Server(Tokens::new(8_192)),
        Sight::decide(Some(true), None),
    );
    assert!(
        nothing.ends_with("was not checked against the server") && !nothing.contains("unknown"),
        "what is known is not called unknown: {nothing}"
    );
}

#[test]
fn a_server_window_arms_the_default_share_as_a_file_window_does() {
    let window = Window::settle(None, Some(Tokens::new(16_384)));
    let context = Context::of(window.tokens(), CompactAt::DEFAULT);
    assert!(
        context.due(Tokens::new(12_288)),
        "75 percent of the server's 16384 is due"
    );
    assert!(!context.due(Tokens::new(12_287)));
}
