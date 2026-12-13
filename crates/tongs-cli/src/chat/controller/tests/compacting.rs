//! `/compact` and the compaction the chat starts on its own, through the controller alone: when each starts, what it asks
//! the runtime, how the screen and the queue behave while it runs, and what a failed one leaves.

use std::sync::Arc;

use super::*;
use crate::chat::context::{Context, Policy};
use crate::config::{CompactAt, Percent};
use tongs_core::compaction::Kept;
use tongs_core::events::Wait;
use tongs_core::tools::{AllPermit, ApprovalMode, ModeSeat, Said};
use tongs_core::units::UnixMillis;

/// A rig whose engine entry names a window of `window` tokens and says `at`.
fn windowed(window: u64, at: CompactAt) -> Rig {
    let mut rig = Rig::new();
    rig.chat.context(Context::of(Some(window), at));
    rig
}

/// A turn that ends on its answer, the engine having counted `prompt` tokens for its request.
fn answered_with(rig: &mut Rig, text: &str, prompt: u64) {
    rig.send(text);
    rig.core(&delta("ok"));
    rig.core(&turn_ended(
        reported(prompt, 0),
        Verdict::NoFloor,
        answered(),
    ));
    rig.end(Stop::EndTurn);
}

/// The compactions the controller asked the runtime for since the last call: each one's token and its length limit. The
/// tree reads it asks for are answered with an empty tree.
fn compactions(rig: &mut Rig) -> Vec<(CancellationToken, Option<CoreTokens>)> {
    let mut out = Vec::new();
    for action in rig.asked_of_runtime() {
        match action {
            Action::Compact { cancel, limit } => out.push((cancel, limit)),
            Action::Prompt { .. }
            | Action::Resume { .. }
            | Action::Shell { .. }
            | Action::Connect { .. }
            | Action::Refresh { .. }
            | Action::Branch { .. }
            | Action::Switch { .. }
            | Action::RecordMode { .. }
            | Action::List { .. }
            | Action::Open { .. }
            | Action::New
            | Action::Edit { .. }
            | Action::Files
            | Action::Memory
            | Action::EditTodo { .. }
            | Action::ReadBranch
            | Action::ReadHistory
            | Action::Remember { .. }
            | Action::Tell(_)
            | Action::Bytes(_) => {}
        }
    }
    out
}

/// The core's events of a compaction that started, waits for the summary and wrote it, the turn it kept `kept`.
fn written_keeping(rig: &mut Rig, kept: Kept) {
    rig.core(&Event::RunStarted {
        how: RunStart::Compaction,
        engine: engine(),
    });
    rig.core(&Event::Waiting {
        wait: Wait::Summary,
        since: UnixMillis::new(1_000_000),
    });
    rig.core(&Event::Compacted {
        entry: EntryId::from_bytes([9; 16]),
        summarized: 3,
        kept,
        usage: reported(90, 0),
    });
    rig.core(&Event::RunEnded {
        stop: Stop::Compacted,
        turns: 0,
    });
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::Compacted))));
}

/// The core's events of a compaction that started, waits for the summary and wrote it, the kept turn answered.
fn written(rig: &mut Rig) {
    written_keeping(rig, Kept::Answered);
}

/// A compaction the core started and the engine failed.
fn failed(rig: &mut Rig) {
    failed_with(rig, RunError::SummaryEmpty);
}

/// A compaction the core started and that ended in `error`, after the run began.
fn failed_with(rig: &mut Rig, error: RunError) {
    rig.core(&Event::RunStarted {
        how: RunStart::Compaction,
        engine: engine(),
    });
    rig.core(&Event::RunFailed {
        refusal: tongs_core::events::Refusal::of(&error),
    });
    rig.chat.run_done(Finish::Returned(Err(error)));
}

/// A compaction the session refused before it began (no event says so): the runtime's task returns the error alone.
fn refused(rig: &mut Rig, error: RunError) {
    rig.chat.run_done(Finish::Returned(Err(error)));
}

/// `/compact` typed and sent.
fn slash_compact(rig: &mut Rig) {
    rig.typed("/compact");
    rig.key(Key::plain(KeyCode::Enter));
}

#[test]
fn compact_asks_the_runtime_for_a_summary_no_longer_than_an_eighth_of_the_window() {
    let mut rig = windowed(8_192, CompactAt::Off);
    slash_compact(&mut rig);
    let asked = compactions(&mut rig);
    assert_eq!(asked.len(), 1, "one compaction is asked for: {asked:?}");
    assert_eq!(
        asked[0].1,
        Some(CoreTokens::new(1_024)),
        "the summary's length limit is an eighth of the window the file names"
    );
    let text = rig.draw();
    assert!(
        text.contains("esc stop"),
        "the UI shows the compaction as a turn that runs, which Esc stops:\n{text}"
    );
    let mut bare = Rig::new();
    slash_compact(&mut bare);
    let asked = compactions(&mut bare);
    assert_eq!(
        asked.iter().map(|(_, limit)| *limit).collect::<Vec<_>>(),
        [None],
        "with no window named there is no bound but the session's own"
    );
}

#[test]
fn an_automatic_compaction_starts_between_turns_at_the_share_and_not_below_it() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    answered_with(&mut rig, "one", 749);
    assert!(
        compactions(&mut rig).is_empty(),
        "749 of 1000 is under the default 75 percent"
    );
    answered_with(&mut rig, "two", 750);
    let asked = compactions(&mut rig);
    assert_eq!(
        asked.iter().map(|(_, limit)| *limit).collect::<Vec<_>>(),
        [Some(CoreTokens::new(125))],
        "750 of 1000 is at the share: one compaction, its length limit an eighth of the window"
    );
    let text = rig.draw();
    assert!(
        text.contains("esc stop"),
        "it is drawn as a running turn, like `/compact`:\n{text}"
    );
    written(&mut rig);
    let text = rig.draw();
    assert!(
        text.contains("compacted 3 turns"),
        "and it ends in the same row as the manual one:\n{text}"
    );
}

#[test]
fn no_compaction_starts_on_its_own_without_a_window_or_with_it_off_whatever_the_size() {
    let mut unknown = Rig::new();
    answered_with(&mut unknown, "one", 10_000_000);
    assert!(
        compactions(&mut unknown).is_empty(),
        "the file names no window: nothing is a share of it"
    );
    let mut off = windowed(1_000, CompactAt::Off);
    answered_with(&mut off, "one", 10_000_000);
    assert!(compactions(&mut off).is_empty(), "off is off at any size");
}

#[test]
fn an_automatic_compaction_waits_for_a_model_turn_s_own_end() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    rig.send("one");
    // A request in a tool loop ends over the line: the run is not over, and nothing is asked of the session.
    rig.core(&turn_ended(reported(900, 0), Verdict::NoFloor, answered()));
    assert!(
        compactions(&mut rig).is_empty(),
        "never in a tool loop: the run is on"
    );
    rig.end(Stop::Length);
    assert!(
        compactions(&mut rig).is_empty(),
        "a run cut short by the length limit is not a turn's own end"
    );
    rig.send("two");
    rig.core(&turn_ended(reported(900, 0), Verdict::NoFloor, answered()));
    rig.key(Key::plain(KeyCode::Esc));
    rig.end(Stop::Cancelled);
    assert!(
        compactions(&mut rig).is_empty(),
        "a run the person stopped is not either"
    );
}

#[test]
fn a_queued_message_goes_before_an_automatic_compaction_and_the_next_end_decides() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    rig.send("one");
    rig.typed("two");
    rig.key(Key::plain(KeyCode::Enter));
    rig.core(&turn_ended(reported(900, 0), Verdict::NoFloor, answered()));
    rig.end(Stop::EndTurn);
    assert!(
        compactions(&mut rig).is_empty(),
        "the message the person queued is the next run, so the chat is not idle: nothing compacts under it"
    );
}

#[test]
fn an_automatic_compaction_that_did_not_work_is_not_tried_again_until_one_has() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    answered_with(&mut rig, "one", 800);
    assert_eq!(compactions(&mut rig).len(), 1, "the first one starts");
    failed(&mut rig);
    answered_with(&mut rig, "two", 800);
    assert!(
        compactions(&mut rig).is_empty(),
        "the same request would fail at the end of every turn: no second try on its own"
    );
    slash_compact(&mut rig);
    assert_eq!(
        compactions(&mut rig).len(),
        1,
        "`/compact` still asks, whatever the policy says"
    );
    written(&mut rig);
    answered_with(&mut rig, "three", 800);
    assert_eq!(
        compactions(&mut rig).len(),
        1,
        "one that worked puts the policy back"
    );
}

#[test]
fn a_stopped_automatic_compaction_is_stopped_for_good_too() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    answered_with(&mut rig, "one", 800);
    let asked = compactions(&mut rig);
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        asked[0].0.is_cancelled(),
        "Esc fires the compaction's token"
    );
    rig.core(&Event::RunEnded {
        stop: Stop::Cancelled,
        turns: 0,
    });
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::Cancelled))));
    answered_with(&mut rig, "two", 800);
    assert!(
        compactions(&mut rig).is_empty(),
        "the person stopped it: it is not asked again at the next turn's end"
    );
}

#[test]
fn esc_stops_a_manual_compaction_by_its_token_and_the_row_says_nothing_was_changed() {
    let mut rig = Rig::new();
    slash_compact(&mut rig);
    let asked = compactions(&mut rig);
    rig.core(&Event::RunStarted {
        how: RunStart::Compaction,
        engine: engine(),
    });
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        asked[0].0.is_cancelled(),
        "Esc fires the compaction's token"
    );
    rig.core(&Event::RunEnded {
        stop: Stop::Cancelled,
        turns: 0,
    });
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::Cancelled))));
    let text = rig.draw();
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains(
            "compaction_stopped: the summary request was stopped — nothing was changed; /compact asks again"
        ),
        "the row names what became of it:\n{text}"
    );
    assert!(
        !text.contains("compacted"),
        "and nothing says it was compacted:\n{text}"
    );
    slash_compact(&mut rig);
    assert_eq!(compactions(&mut rig).len(), 1, "and `/compact` asks again");
}

#[test]
fn a_message_typed_while_a_compaction_runs_waits_for_its_end_and_a_failed_one_gives_it_back() {
    let mut rig = Rig::new();
    slash_compact(&mut rig);
    assert_eq!(compactions(&mut rig).len(), 1);
    rig.typed("next");
    rig.key(Key::plain(KeyCode::Enter));
    assert!(
        rig.prompts().is_empty(),
        "queued, as behind a turn: nothing is sent while the summary is asked for"
    );
    written(&mut rig);
    let prompts = rig.prompts();
    assert_eq!(
        prompts
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<Vec<_>>(),
        ["next"],
        "when the compaction ends the message goes, on the compacted history"
    );

    let mut rig = Rig::new();
    slash_compact(&mut rig);
    assert_eq!(compactions(&mut rig).len(), 1);
    rig.typed("next");
    rig.key(Key::plain(KeyCode::Enter));
    failed(&mut rig);
    assert!(rig.prompts().is_empty(), "a refusal sends nothing into it");
    let text = rig.draw();
    assert!(
        text.contains("summary_empty") && text.contains("nothing was changed"),
        "the row names the failure and says nothing changed:\n{text}"
    );
    assert!(
        text.lines().any(|line| line.contains("next")),
        "the message is back in the composer, unsent:\n{text}"
    );
}

#[test]
fn a_compaction_asked_behind_a_run_whose_end_is_drawn_starts_when_it_returns() {
    let mut rig = Rig::new();
    rig.send("one");
    rig.core(&delta("ok"));
    rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
    // The run's last event came and the UI shows its end; its future has not returned.
    rig.core(&Event::RunEnded {
        stop: Stop::EndTurn,
        turns: 1,
    });
    slash_compact(&mut rig);
    assert!(
        compactions(&mut rig).is_empty(),
        "the session is still the run's: nothing starts under it"
    );
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
    let asked = compactions(&mut rig);
    assert_eq!(
        asked.len(),
        1,
        "the compaction goes when the run has returned, once"
    );
}

#[test]
fn the_meter_shows_the_prompt_with_its_window_and_share_where_the_file_names_one() {
    let mut named = windowed(131_072, CompactAt::Off);
    answered_with(&mut named, "one", 44_000);
    let text = named.draw();
    assert!(
        text.contains("44k/131k ctx (33%)"),
        "the count, the window and the share:\n{text}"
    );
    let mut bare = Rig::new();
    answered_with(&mut bare, "one", 44_000);
    let text = bare.draw();
    assert!(
        text.contains("44k ctx") && !text.contains("44k/"),
        "the count alone, no window made up:\n{text}"
    );
    assert!(
        !text.contains("(33%)"),
        "and no share without a window:\n{text}"
    );
}

#[test]
fn esc_before_a_waiting_compaction_has_started_drops_it_and_the_turn_ends_as_stopped() {
    let mut rig = Rig::new();
    rig.send("one");
    rig.core(&delta("ok"));
    rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
    // The run's last event came and the UI shows its end; its future has not returned.
    rig.core(&Event::RunEnded {
        stop: Stop::EndTurn,
        turns: 1,
    });
    slash_compact(&mut rig);
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        !rig.chat.ui.state().is_running(),
        "the stop is drawn at once, as for a message that waits to start, not when the run returns:\n{}",
        rig.draw()
    );
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
    assert!(
        compactions(&mut rig).is_empty(),
        "the person stopped it before it was sent: nothing is asked of the session"
    );
    slash_compact(&mut rig);
    assert_eq!(compactions(&mut rig).len(), 1, "`/compact` asks again");
}

#[test]
fn an_automatic_compaction_does_not_jump_a_request_the_person_asked_while_the_run_returned() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    rig.send("one");
    rig.core(&delta("ok"));
    rig.core(&turn_ended(reported(900, 0), Verdict::NoFloor, answered()));
    rig.core(&Event::RunEnded {
        stop: Stop::EndTurn,
        turns: 1,
    });
    // The person asks for a new session while the run's future has not returned: the request waits for the session.
    rig.typed("/new");
    rig.key(Key::plain(KeyCode::Enter));
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::EndTurn))));
    assert!(
        compactions(&mut rig).is_empty(),
        "what the person asked goes first; the next turn's end decides again"
    );
}

#[test]
fn a_tree_read_whose_path_has_no_count_takes_the_meter_off_and_one_with_a_count_puts_it_back() {
    let mut rig = windowed(131_072, CompactAt::Off);
    // A turn ends, and the read it asks for lands with `used`: the path on screen's own last count (the request's, or
    // none: a branch just reached, a compaction not yet answered).
    let read = |rig: &mut Rig, text: &str, used: Option<u64>| {
        answered_with(rig, text, 50_000);
        drop(rig.chat.actions());
        rig.chat.refreshed(Ok(Refreshed {
            used: used.map(Tokens),
            ..Refreshed::default()
        }));
        rig.draw()
    };
    let text = read(&mut rig, "one", Some(44_000));
    assert!(
        text.contains("44k/131k ctx (33%)"),
        "a path whose last request counted 44k:\n{text}"
    );
    let text = read(&mut rig, "two", None);
    assert!(
        !text.contains("ctx"),
        "a path no request counted shows none, not the count of the request before:\n{text}"
    );
    let text = read(&mut rig, "three", Some(3_000));
    assert!(
        text.contains("3.0k/131k ctx (2%)"),
        "and one that did shows its own:\n{text}"
    );
}

/// The policy the controller holds, when the file names a window.
fn policy(rig: &Rig) -> Option<Policy> {
    match rig.chat.context {
        Context::Unknown => None,
        Context::Known { policy, .. } => Some(policy),
    }
}

/// The one-line forms of the rows a screen shows, whitespace folded, for matching a row that may wrap.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn an_automatic_compaction_with_nothing_yet_to_summarize_is_not_yet_and_the_next_turn_runs_it() {
    // The review's scenario: one long first turn over the share. The history holds one turn, so the compaction has nothing
    // before the kept turn: it is refused before it begins. That is "not yet", not a failure, and the second turn's end is
    // when it runs. (FAIL-first: with the refusal read as a failure the policy stops and the second turn starts nothing.)
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    answered_with(&mut rig, "one", 900);
    assert_eq!(
        compactions(&mut rig).len(),
        1,
        "the first turn is over the share"
    );
    refused(
        &mut rig,
        RunError::NothingToCompact {
            session: session(1),
        },
    );
    let text = rig.draw();
    assert!(
        !text.contains("nothing_to_compact") && !text.contains("keep talking"),
        "the person asked for nothing: no row says it was refused:\n{text}"
    );
    assert!(
        !rig.chat.ui.state().is_running(),
        "and the turn the UI showed for it is over:\n{text}"
    );
    assert_eq!(
        policy(&rig),
        Some(Policy::Armed(Percent::DEFAULT)),
        "the policy stays armed"
    );
    answered_with(&mut rig, "two", 950);
    assert_eq!(
        compactions(&mut rig).len(),
        1,
        "the second turn's end finds a turn before the kept one, and the compaction runs"
    );
    written(&mut rig);
    let text = rig.draw();
    assert!(
        text.contains("compacted 3 turns"),
        "and it ends in the compaction row:\n{text}"
    );
}

#[test]
fn a_manual_compaction_with_nothing_to_summarize_keeps_its_row() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    slash_compact(&mut rig);
    assert_eq!(compactions(&mut rig).len(), 1);
    refused(
        &mut rig,
        RunError::NothingToCompact {
            session: session(1),
        },
    );
    let text = flat(&rig.draw());
    assert!(
        text.contains("nothing_to_compact: session")
            && text.contains("keep talking, or compact later"),
        "the person asked for it, so the row says it was refused and what to do:\n{text}"
    );
    refused_alone_row(&mut rig);
}

/// `/compact` on one turn that has no answer: the row names the ways out, and does not send the person back to `/compact`.
fn refused_alone_row(rig: &mut Rig) {
    slash_compact(rig);
    assert_eq!(compactions(rig).len(), 1);
    refused(
        rig,
        RunError::LastTurnAlone {
            session: session(1),
        },
    );
    let text = flat(&rig.draw());
    assert!(
        text.contains("nothing_to_compact: session")
            && text.contains(
                "branch from an earlier turn, start /new, or serve the model with a larger context"
            ),
        "one turn alone that does not fit: the ways out are named:\n{text}"
    );
}

#[test]
fn an_automatic_compaction_that_got_no_answer_asks_again_and_one_answered_unusably_waits_for_a_manual_one()
 {
    // Never answered: the engine could not be reached. The same request may be answered next time, so the next turn's end
    // asks again.
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    answered_with(&mut rig, "one", 800);
    assert_eq!(compactions(&mut rig).len(), 1);
    failed_with(
        &mut rig,
        RunError::SummaryFailed {
            said: "connection refused".to_owned(),
        },
    );
    let text = flat(&rig.draw());
    assert!(
        text.contains("summary_failed"),
        "a failure is a named row, as before:\n{text}"
    );
    answered_with(&mut rig, "two", 800);
    assert_eq!(
        compactions(&mut rig).len(),
        1,
        "no answer came, so the policy is still armed and asks again"
    );
    written(&mut rig);

    // Answered unusably: the same request would end the same way, so only a compaction that works arms it again.
    let unusable: [fn() -> RunError; 4] = [
        || RunError::SummaryEmpty,
        || RunError::SummaryCut,
        || RunError::SummaryCalled {
            tools: "read".to_owned(),
        },
        || RunError::SummaryTooLong {
            said: "9000 > 8192".to_owned(),
        },
    ];
    for error in unusable {
        let mut rig = windowed(1_000, CompactAt::DEFAULT);
        answered_with(&mut rig, "one", 800);
        assert_eq!(compactions(&mut rig).len(), 1);
        let name = error().to_string();
        failed_with(&mut rig, error());
        answered_with(&mut rig, "two", 800);
        assert!(
            compactions(&mut rig).is_empty(),
            "{name}: the model answered, unusably: no second try on its own"
        );
        assert_eq!(
            policy(&rig),
            Some(Policy::Stopped(Percent::DEFAULT)),
            "{name}: the policy is stopped"
        );
    }
}

#[test]
fn a_person_s_compaction_that_failed_leaves_the_policy_as_it_was_and_a_worked_one_arms_it() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    answered_with(&mut rig, "one", 100);
    slash_compact(&mut rig);
    assert_eq!(compactions(&mut rig).len(), 1);
    failed(&mut rig);
    assert_eq!(
        policy(&rig),
        Some(Policy::Armed(Percent::DEFAULT)),
        "the person's own failing says nothing of what the policy would do"
    );
    // A stopped policy, then a manual compaction that works.
    answered_with(&mut rig, "two", 800);
    assert_eq!(compactions(&mut rig).len(), 1);
    failed(&mut rig);
    assert_eq!(policy(&rig), Some(Policy::Stopped(Percent::DEFAULT)));
    slash_compact(&mut rig);
    assert_eq!(compactions(&mut rig).len(), 1);
    written(&mut rig);
    assert_eq!(
        policy(&rig),
        Some(Policy::Armed(Percent::DEFAULT)),
        "one that worked puts it back, whoever asked"
    );
}

#[test]
fn another_session_arms_a_stopped_policy_and_off_stays_off() {
    let mut rig = windowed(1_000, CompactAt::DEFAULT);
    answered_with(&mut rig, "one", 800);
    assert_eq!(compactions(&mut rig).len(), 1);
    failed(&mut rig);
    assert_eq!(policy(&rig), Some(Policy::Stopped(Percent::DEFAULT)));
    rig.chat.open(opening(Began::New));
    drop(rig.chat.actions());
    assert_eq!(
        policy(&rig),
        Some(Policy::Armed(Percent::DEFAULT)),
        "what stopped the policy in the session left says nothing of the new one"
    );
    let mut off = windowed(1_000, CompactAt::Off);
    off.chat.open(opening(Began::New));
    assert_eq!(
        policy(&off),
        Some(Policy::Off),
        "arming does not turn an off policy on"
    );
}

#[test]
fn a_compaction_clears_the_meter_through_the_one_path() {
    let mut rig = windowed(131_072, CompactAt::Off);
    answered_with(&mut rig, "one", 44_000);
    let text = rig.draw();
    assert!(
        text.contains("44k/131k ctx (33%)"),
        "before: the count, the window and the share:\n{text}"
    );
    assert_eq!(rig.chat.here.prompt, Some(CoreTokens::new(44_000)));
    written(&mut rig);
    assert_eq!(
        rig.chat.here.prompt, None,
        "the prompt the policy and the meter read has one writer, and it was told there is none"
    );
    let text = rig.draw();
    assert!(
        !text.contains("ctx"),
        "the UI's figures went with it, by `ContextUnknown`, not by the compaction row:\n{text}"
    );
    assert!(
        text.contains("compacted 3 turns"),
        "and the compaction row is there:\n{text}"
    );
}

#[test]
fn a_compaction_that_kept_an_unfinished_turn_says_how_to_go_on() {
    let mut rig = Rig::new();
    slash_compact(&mut rig);
    assert_eq!(compactions(&mut rig).len(), 1);
    written_keeping(&mut rig, Kept::Unfinished);
    let text = flat(&rig.draw());
    assert!(
        text.contains("compacted 3 turns"),
        "the rule and its row:\n{text}"
    );
    assert!(
        text.contains("the last turn has no answer yet · send a message to go on"),
        "and the kept turn has no answer yet, with the chat's own words for going on:\n{text}"
    );
    let mut answered = Rig::new();
    slash_compact(&mut answered);
    assert_eq!(compactions(&mut answered).len(), 1);
    written(&mut answered);
    let text = flat(&answered.draw());
    assert!(
        !text.contains("no answer yet"),
        "a kept turn with its answer says nothing of the sort:\n{text}"
    );
}

#[test]
fn a_compaction_stopped_after_its_start_event_was_lost_still_says_nothing_was_changed() {
    // The review's S7, Lagged: the events of the run's start were dropped, the controller still knows what it started.
    let mut rig = Rig::new();
    slash_compact(&mut rig);
    let asked = compactions(&mut rig);
    rig.core(&Event::Lagged { dropped: 2 });
    rig.key(Key::plain(KeyCode::Esc));
    assert!(
        asked[0].0.is_cancelled(),
        "Esc fires the compaction's token"
    );
    rig.core(&Event::RunEnded {
        stop: Stop::Cancelled,
        turns: 0,
    });
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::Cancelled))));
    let text = flat(&rig.draw());
    assert!(
        text.contains(
            "compaction_stopped: the summary request was stopped — nothing was changed; /compact asks again"
        ),
        "no `RunStarted` was ever seen, and the row is still the compaction's:\n{text}"
    );
}

/// Shift-Tab, which the seat's cycle answers.
fn shift_tab() -> Key {
    Key {
        code: KeyCode::Tab,
        mods: Mods {
            shift: true,
            ctrl: false,
            alt: false,
        },
    }
}

/// What the controller asked of the runtime since the last call, with every tree read answered by an empty tree until
/// none is out: the compactions asked, and the modes the journal was asked to record, in the order they were asked.
fn asked_of_the_runtime(rig: &mut Rig) -> (usize, Vec<ApprovalMode>) {
    let (mut compacting, mut recorded) = (0, Vec::new());
    loop {
        let mut refreshes = 0;
        for action in rig.chat.actions() {
            match action {
                Action::Compact { .. } => compacting += 1,
                Action::RecordMode { mode, .. } => recorded.push(mode),
                Action::Refresh { .. } => refreshes += 1,
                Action::Prompt { .. }
                | Action::Resume { .. }
                | Action::Shell { .. }
                | Action::Connect { .. }
                | Action::Branch { .. }
                | Action::Switch { .. }
                | Action::List { .. }
                | Action::Open { .. }
                | Action::New
                | Action::Files
                | Action::Memory
                | Action::EditTodo { .. }
                | Action::ReadBranch
                | Action::ReadHistory
                | Action::Remember { .. }
                | Action::Edit { .. }
                | Action::Tell(_)
                | Action::Bytes(_) => {}
            }
        }
        if refreshes == 0 {
            return (compacting, recorded);
        }
        for _ in 0..refreshes {
            rig.chat.refreshed(Ok(Refreshed::default()));
        }
    }
}

/// A rig that holds a seat of the permission mode, and the seat.
fn seated(window: u64) -> (Rig, Arc<ModeSeat>) {
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    let mut rig = windowed(window, CompactAt::DEFAULT);
    rig.chat.modes(Arc::clone(&seat));
    // The UI asks a chat for a mode only once it was told one, which the opening does.
    rig.chat.open(opening(Began::New));
    drop(rig.prompts());
    (rig, seat)
}

#[test]
fn a_mode_switched_while_a_compaction_runs_is_written_when_it_ends_and_never_beside_it() {
    let (mut rig, seat) = seated(8_192);
    slash_compact(&mut rig);
    let (compacting, recorded) = asked_of_the_runtime(&mut rig);
    assert_eq!(
        (compacting, recorded.len()),
        (1, 0),
        "the compaction is asked for, and no mode is yet to be written"
    );
    rig.key(shift_tab());
    assert_eq!(
        seat.get(),
        ApprovalMode::Edits,
        "the seat takes the key at once"
    );
    let (compacting, recorded) = asked_of_the_runtime(&mut rig);
    assert_eq!(
        (compacting, recorded.len()),
        (0, 0),
        "the compaction holds the session, so the record is owed and not asked beside it"
    );
    let text = rig.draw();
    assert!(
        text.contains("mode edits ─") && text.contains("esc stop"),
        "the screen shows the switch and the compaction that still runs:\n{text}"
    );
    written(&mut rig);
    let (compacting, recorded) = asked_of_the_runtime(&mut rig);
    assert_eq!(
        (compacting, recorded),
        (0, vec![ApprovalMode::Edits]),
        "when the compaction has returned the mode is written, once"
    );
}

#[test]
fn an_automatic_compaction_goes_before_a_mode_record_owed_to_the_turn_it_followed() {
    let (mut rig, seat) = seated(1_000);
    rig.send("two");
    rig.core(&delta("ok"));
    rig.key(shift_tab());
    assert_eq!(seat.get(), ApprovalMode::Edits);
    let (compacting, recorded) = asked_of_the_runtime(&mut rig);
    assert_eq!(
        (compacting, recorded.len()),
        (0, 0),
        "the turn holds the session: the record is owed to its end"
    );
    rig.core(&turn_ended(reported(750, 0), Verdict::NoFloor, answered()));
    rig.end(Stop::EndTurn);
    let (compacting, recorded) = asked_of_the_runtime(&mut rig);
    assert_eq!(
        (compacting, recorded.len()),
        (1, 0),
        "the turn ended at the share: the compaction takes the session first, and the record is still owed"
    );
    written(&mut rig);
    let (compacting, recorded) = asked_of_the_runtime(&mut rig);
    assert_eq!(
        (compacting, recorded),
        (0, vec![ApprovalMode::Edits]),
        "the compaction's end lets the record go, once"
    );
}

#[test]
fn a_move_to_another_engine_takes_that_engine_s_window_and_share_with_it() {
    use crate::chat::engines::{Connected, Moved};

    // `fast` names a window of 1000 tokens, which 44k overflows many times; `zai` names 131072, where 44k is a third.
    let mut rig = Rig::with_tree(Shown::default());
    rig.chat
        .context(Context::of(Some(1_000), CompactAt::DEFAULT));
    rig.chat.engines(
        vec!["fast".to_owned(), "zai".to_owned()],
        Some("fast".to_owned()),
    );
    rig.typed("/model zai");
    rig.key(Key::plain(KeyCode::Enter));
    drop(rig.prompts());
    rig.chat
        .connected(Finish::Returned(Connected::Moved(Box::new(Moved {
            effort: crate::effort::Settled::default(),
            name: "zai".to_owned(),
            engine: EngineId {
                backend: "llama-server".into(),
                served_model: ModelName::new("glm-4.6"),
                fingerprint: "unknown".into(),
            },
            served_by: "api.z.ai".to_owned(),
            context: Context::of(Some(131_072), CompactAt::DEFAULT),
            reasoning: tongs_core::wire::ReasoningRule::Send,
            info: Vec::new(),
            reach: None,
        }))));
    drop(rig.prompts());
    answered_with(&mut rig, "one", 44_000);
    // Drawn before the tree reads this asks for are answered (with a tree that holds no count, which takes the meter off).
    let text = rig.draw();
    assert!(
        text.contains("44k/131k ctx (33%)"),
        "the meter reads the window of the engine the chat is on:\n{text}"
    );
    assert!(
        compactions(&mut rig).is_empty(),
        "44k of zai's 131072 is under its share, as fast's window of 1000 is no longer the one that counts"
    );
    answered_with(&mut rig, "two", 98_304);
    assert_eq!(
        compactions(&mut rig)
            .iter()
            .map(|(_, limit)| *limit)
            .collect::<Vec<_>>(),
        [Some(CoreTokens::new(16_384))],
        "75 percent of zai's window is the line, and the summary may take an eighth of it"
    );
}

/// A call that finished returning `images` pictures, on top of the text the model reads.
fn returned_pictures(call: &str, images: usize) -> Event {
    use tongs_core::image::{BlobHash, ImageMedia, ImageRef};
    use tongs_core::units::{Bytes, Millis};

    use crate::chat::tests::fixtures::finished;

    let picture = ImageRef {
        sha256: BlobHash::of(b"picture"),
        media: ImageMedia::Png,
        bytes: Bytes::new(74),
        width: 8,
        height: 6,
    };
    finished(
        call,
        tongs_core::events::CallOutcome::Output {
            exit: None,
            bytes: Bytes::new(10),
            preview: Arc::from("shot.png"),
            took: Millis::new(3),
            images: vec![picture; images],
            said: Said::Nothing,
        },
    )
}

/// A run in which calls returned `images` pictures in all, and whose turn ended on a small count: far under the share.
fn after_pictures(rig: &mut Rig, images: usize) {
    rig.send("look at them");
    for call in 0..images {
        rig.core(&returned_pictures(&format!("c{call}"), 1));
    }
    rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
    rig.end(Stop::EndTurn);
}

#[test]
fn twenty_pictures_start_a_compaction_between_turns_though_the_prompt_is_far_under_the_share() {
    let mut nineteen = windowed(1_000_000, CompactAt::DEFAULT);
    after_pictures(&mut nineteen, 19);
    assert!(
        compactions(&mut nineteen).is_empty(),
        "nineteen pictures are a request that still fits, and 10 of 1 000 000 tokens is nowhere near the share"
    );
    let mut twenty = windowed(1_000_000, CompactAt::DEFAULT);
    after_pictures(&mut twenty, 20);
    assert_eq!(
        compactions(&mut twenty).len(),
        1,
        "twenty are the request bound: the same policy compacts, by a second input"
    );
    let mut off = windowed(1_000_000, CompactAt::Off);
    after_pictures(&mut off, 40);
    assert!(
        compactions(&mut off).is_empty(),
        "off is off for pictures too"
    );
    let mut unknown = Rig::new();
    after_pictures(&mut unknown, 40);
    assert!(
        compactions(&mut unknown).is_empty(),
        "an engine with no window named has no policy"
    );
}

#[test]
fn the_status_line_counts_the_pictures_no_count_holds_until_an_answer_reports_one() {
    let mut rig = windowed(1_000, CompactAt::Off);
    rig.send("look at them");
    rig.core(&turn_ended(reported(400, 0), Verdict::NoFloor, answered()));
    let text = rig.draw();
    assert!(
        !text.contains("image"),
        "nothing has been returned yet:\n{text}"
    );
    rig.core(&returned_pictures("c1", 2));
    let text = rig.draw();
    assert!(
        text.contains("+2 images (counted by the engine)"),
        "the figure is the last count and the two pictures it does not hold:\n{text}"
    );
    rig.core(&turn_ended(reported(900, 0), Verdict::NoFloor, answered()));
    let text = rig.draw();
    assert!(
        !text.contains("image"),
        "the next request's count holds them, so the words go:\n{text}"
    );
}
