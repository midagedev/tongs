//! `/compact` and the compaction the chat starts on its own, through the controller alone: when each starts, what it asks
//! the runtime, how the screen and the queue behave while it runs, and what a failed one leaves.

use super::*;
use crate::chat::context::Context;
use crate::config::CompactAt;
use tongs_core::events::Wait;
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
    loop {
        let mut refreshes = 0;
        for action in rig.chat.actions() {
            match action {
                Action::Compact { cancel, limit } => out.push((cancel, limit)),
                Action::Refresh { .. } => refreshes += 1,
                Action::Prompt { .. }
                | Action::Resume { .. }
                | Action::Branch { .. }
                | Action::Switch { .. }
                | Action::List { .. }
                | Action::Open { .. }
                | Action::New
                | Action::Edit { .. }
                | Action::Tell(_)
                | Action::Bytes(_) => {}
            }
        }
        if refreshes == 0 {
            return out;
        }
        for _ in 0..refreshes {
            rig.chat.refreshed(Ok(Refreshed::default()));
        }
    }
}

/// The core's events of a compaction that started, waits for the summary and wrote it.
fn written(rig: &mut Rig) {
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
        usage: reported(90, 0),
    });
    rig.core(&Event::RunEnded {
        stop: Stop::Compacted,
        turns: 0,
    });
    rig.chat
        .run_done(Finish::Returned(Ok(run_end(Stop::Compacted))));
}

/// A compaction the core started and the engine failed.
fn failed(rig: &mut Rig) {
    rig.core(&Event::RunStarted {
        how: RunStart::Compaction,
        engine: engine(),
    });
    let error = RunError::SummaryEmpty;
    rig.core(&Event::RunFailed {
        refusal: tongs_core::events::Refusal::of(&error),
    });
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
