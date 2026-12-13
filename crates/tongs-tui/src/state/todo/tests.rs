use super::*;
use crate::event::{Ask, Mono, Stop, UiEvent};
use crate::show::Show;
use crate::state::tests::{committed, enter, event, screen, state, type_text};
use crate::todo::{Mark, TodoItem};

fn list(items: &[(&str, Mark)]) -> TodoList {
    TodoList::try_from(
        items
            .iter()
            .map(|(text, state)| TodoItem {
                text: (*text).to_owned(),
                state: *state,
            })
            .collect::<Vec<_>>(),
    )
    .expect("one doing item at most")
}

fn four() -> TodoList {
    list(&[
        ("read the parser", Mark::Done),
        ("fix the bound", Mark::Doing),
        ("run the tests", Mark::Pending),
        ("write the docs", Mark::Pending),
    ])
}

fn all_done() -> TodoList {
    list(&[
        ("read the parser", Mark::Done),
        ("fix the bound", Mark::Done),
    ])
}

/// A chat whose session has the tool, `cols` × `rows`.
fn chat(cols: u16, rows: u16) -> State {
    let mut s = state(cols, rows);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Is {
                switch: TodoSwitch::On,
            },
        },
    );
    s
}

/// The person sends a message and the run's first model turn starts.
fn run(s: &mut State) {
    type_text(s, "go");
    enter(s);
    event(s, UiEvent::TurnStarted);
}

/// A run going whose model wrote `list`.
fn live(cols: u16, rows: u16, list: TodoList) -> State {
    let mut s = chat(cols, rows);
    run(&mut s);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Written { list },
        },
    );
    s
}

/// Every way a run can end, as the screen is told of it: what the chat maps the core's `Stop` to (the model's
/// `EndTurn` and a finished `Compacted` are `Done`; `Cancelled` is the person's; `Length` and `TurnLimit` are cuts), and
/// a run that failed or lost its events, a refusal row (the `SlipLimit` and `RepeatLimit` stops, `RunFailed`, `Lagged`).
fn ends() -> [(&'static str, UiEvent); 8] {
    let refusal = |reason: &str| UiEvent::Refusal {
        reason: reason.to_owned(),
        next_step: "send a message to go on".to_owned(),
    };
    [
        ("done", UiEvent::TurnEnded { stop: Stop::Done }),
        (
            "cancelled",
            UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            },
        ),
        (
            "cut by the length limit",
            UiEvent::TurnEnded {
                stop: Stop::Cut {
                    why: "length limit".to_owned(),
                },
            },
        ),
        (
            "cut by the turn limit",
            UiEvent::TurnEnded {
                stop: Stop::Cut {
                    why: "turn limit, 100 model turns".to_owned(),
                },
            },
        ),
        (
            "the slip limit",
            refusal("slip_limit: twice in a row the model's calls could not be used"),
        ),
        (
            "the repeat limit",
            refusal("repeat_limit: the model repeated a call whose result it already had"),
        ),
        (
            "a failed run",
            refusal("stream_error: the server closed the connection"),
        ),
        (
            "lost events",
            refusal("lagged: 4 events came faster than the screen"),
        ),
    ]
}

const STOPPED: &str = "todo: stopped at \"fix the bound\" · 3 left";

/// A run that wrote the list ends by `end`: the checklist is gone in the frame of the end, no run is going, and the one
/// todo row the end writes is `wanted`.
fn ends_saying(end: UiEvent, wanted: &str) {
    let mut s = live(80, 24, four());
    assert!(
        region(&s).iter().any(|row| row.contains("fix the bound")),
        "the checklist is up while the run goes"
    );
    committed(&mut s);
    event(&mut s, end);
    assert!(s.mode.run().is_none(), "no run is going");
    assert!(
        s.live_todo().is_none() && s.doing_row() == DoingRow::NotDrawn,
        "no live checklist and no doing row"
    );
    assert!(
        !region(&s).iter().any(|row| row.contains("fix the bound")),
        "the checklist left the screen in the frame of the end: {:#?}",
        region(&s)
    );
    let rows = committed(&mut s);
    assert!(rows.iter().any(|row| row == wanted), "{rows:#?}");
    assert_eq!(
        rows.iter()
            .filter(|row| row.starts_with("todo:") || row.starts_with("✓ todo"))
            .count(),
        1,
        "at most one todo row for the end: {rows:#?}"
    );
}

/// The rows above the status rule: the live region without the rule, the composer and the hint row.
fn region(s: &State) -> Vec<String> {
    let (rows, _) = screen(s);
    let rule = rows
        .iter()
        .rposition(|row| row.contains('─'))
        .unwrap_or(rows.len());
    rows.into_iter().take(rule).collect()
}

#[test]
fn a_run_whose_model_wrote_the_list_draws_it_live_above_the_status_rule() {
    let mut s = live(80, 24, four());
    assert!(
        s.live_todo().is_some(),
        "the run wrote the list: it is live"
    );
    assert_eq!(s.doing_row(), DoingRow::Drawn);
    let rows = region(&s);
    let at = |needle: &str| rows.iter().position(|row| row.contains(needle));
    let (done, doing, pending, docs) = (
        at("✓ 1 done"),
        at("fix the bound"),
        at("· run the tests"),
        at("· write the docs"),
    );
    assert!(
        done.is_some() && done < doing && doing < pending && pending < docs,
        "done count, doing, then the pending items in order: {rows:#?}"
    );
    let committed = committed(&mut s);
    assert!(
        committed
            .iter()
            .any(|row| row.contains("✓ todo  1/4 done · doing: fix the bound")),
        "the call's row is in the transcript: {committed:#?}"
    );
}

#[test]
fn the_same_list_again_writes_no_row_but_makes_the_list_live() {
    let mut s = chat(80, 24);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Now { list: four() },
        },
    );
    run(&mut s);
    assert!(
        s.live_todo().is_none(),
        "a carried list rests until the model calls todo"
    );
    committed(&mut s);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Written { list: four() },
        },
    );
    assert!(
        s.live_todo().is_some(),
        "the model confirmed the list: live"
    );
    assert!(
        !committed(&mut s).iter().any(|row| row.contains("✓ todo")),
        "an unchanged call writes no row"
    );
}

#[test]
fn every_run_end_takes_the_checklist_and_the_moving_mark_away_in_the_same_frame() {
    for (name, end) in ends() {
        let mut s = live(80, 24, four());
        assert!(
            region(&s).iter().any(|row| row.contains("fix the bound")),
            "{name}: the checklist is up while the run goes"
        );
        event(&mut s, end);
        assert!(s.mode.run().is_none(), "{name}: no run is going");
        assert!(s.live_todo().is_none(), "{name}: no live checklist");
        assert_eq!(s.doing_row(), DoingRow::NotDrawn, "{name}: no doing row");
        assert!(
            !region(&s).iter().any(|row| row.contains("fix the bound")),
            "{name}: the checklist left the screen in the frame of the end: {:#?}",
            region(&s)
        );
        // A turn that ended well goes on ticking for a moment for its own sake (the meter settles, Gleed's eyes shut);
        // none of those ticks brings the checklist back, and once they are over nothing moves.
        let mut ticks = 0;
        while let Some(ms) = s.tick_interval() {
            ticks += 1;
            assert!(ticks <= 40, "{name}: the end's animations end");
            // Whether the tick asked for a frame is the rows' to say below.
            let _ticked = s.tick(Mono(s.now.0 + ms));
            assert!(
                !region(&s).iter().any(|row| row.contains("fix the bound")),
                "{name}: no tick after the end brings the checklist back: {:#?}",
                region(&s)
            );
        }
        assert_eq!(s.tick_interval(), None, "{name}: nothing moves at the end");
    }
}

#[test]
fn a_run_the_model_ends_with_items_left_writes_how_many() {
    let mut s = live(80, 24, four());
    committed(&mut s);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let rows = committed(&mut s);
    assert!(rows.iter().any(|row| row == "todo: 3 left"), "{rows:#?}");
}

#[test]
fn a_run_cut_off_says_where_it_stopped_and_how_many_are_left() {
    for (name, end) in ends().into_iter().skip(1) {
        let mut s = live(80, 24, four());
        committed(&mut s);
        event(&mut s, end);
        let rows = committed(&mut s);
        assert!(
            rows.iter()
                .any(|row| row == "todo: stopped at \"fix the bound\" · 3 left"),
            "{name}: {rows:#?}"
        );
    }
    // With no doing item, it says only that it stopped.
    let mut s = live(80, 24, list(&[("a", Mark::Done), ("b", Mark::Pending)]));
    committed(&mut s);
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row == "todo: stopped · 1 left"),
        "no doing item"
    );
}

#[test]
fn a_run_that_ends_all_done_says_it_once() {
    // The call's own row already says 2/2 done: the end writes nothing more.
    let mut s = live(80, 24, all_done());
    let first = committed(&mut s);
    assert!(
        first.iter().any(|row| row == "✓ todo  2/2 done"),
        "{first:#?}"
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert!(
        !committed(&mut s).iter().any(|row| row.contains("todo")),
        "said once"
    );
    // A run that confirmed an all-done list it found wrote no row: its end says it.
    let mut s = chat(80, 24);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Now { list: all_done() },
        },
    );
    run(&mut s);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Written { list: all_done() },
        },
    );
    committed(&mut s);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row == "✓ todo  2/2 done"),
        "the end says it"
    );
}

#[test]
fn a_run_that_did_not_touch_a_carried_list_says_one_row_at_its_start_and_nothing_at_its_end() {
    let mut s = chat(80, 24);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Now { list: four() },
        },
    );
    run(&mut s);
    let started = committed(&mut s);
    assert_eq!(
        started
            .iter()
            .filter(|row| row.starts_with("todo from before"))
            .count(),
        1,
        "one row: {started:#?}"
    );
    assert!(
        started
            .iter()
            .any(|row| row == "todo from before: 3 left · /todo shows · /todo clear drops"),
        "{started:#?}"
    );
    assert!(s.live_todo().is_none(), "the carried list rests");
    assert!(
        !region(&s).iter().any(|row| row.contains("fix the bound")),
        "no checklist for a resting list"
    );
    event(&mut s, UiEvent::TurnStarted);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert!(
        !committed(&mut s).iter().any(|row| row.contains("todo")),
        "a later turn and the end say nothing of it"
    );
}

#[test]
fn show_todo_hides_the_checklist_and_the_from_before_row_and_keeps_the_committed_rows() {
    let mut s = chat(80, 24);
    let hidden = Show::default()
        .set(ShowKey::Todo, "false")
        .expect("a show choice");
    event(&mut s, UiEvent::ShowIs { show: hidden });
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Now { list: four() },
        },
    );
    run(&mut s);
    assert!(
        !committed(&mut s)
            .iter()
            .any(|row| row.starts_with("todo from before")),
        "hidden"
    );
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Written { list: all_done() },
        },
    );
    assert!(s.live_todo().is_none(), "no checklist");
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row == "✓ todo  2/2 done"),
        "the call's row stays"
    );
}

#[test]
fn with_the_tool_off_nothing_is_drawn_and_todo_says_it_is_off() {
    let mut s = state(80, 24);
    run(&mut s);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Written { list: four() },
        },
    );
    assert!(s.live_todo().is_none(), "off: no checklist");
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert!(
        !committed(&mut s).iter().any(|row| row.contains("todo")),
        "off: no row"
    );
    type_text(&mut s, "/todo");
    enter(&mut s);
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row.starts_with("todo: off")),
        "/todo says it is off"
    );
}

#[test]
fn todo_lists_the_numbers_and_a_resting_doing_item_is_drawn_paused() {
    let mut s = chat(80, 24);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Now { list: four() },
        },
    );
    type_text(&mut s, "/todo");
    enter(&mut s);
    let rows = committed(&mut s);
    for row in [
        "1 ✓ read the parser",
        "2 ● fix the bound (stopped)",
        "3 · run the tests",
        "4 · write the docs",
    ] {
        assert!(rows.iter().any(|drawn| drawn == row), "{row}: {rows:#?}");
    }
    let mut empty = chat(80, 24);
    type_text(&mut empty, "/todo");
    enter(&mut empty);
    assert!(
        committed(&mut empty)
            .iter()
            .any(|row| row == "todo: the list is empty"),
        "an empty list is one row"
    );
}

#[test]
fn a_change_is_asked_of_the_host_between_runs_and_refused_while_one_runs() {
    let mut s = chat(80, 24);
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Now { list: four() },
        },
    );
    type_text(&mut s, "/todo done 2");
    let effects = enter(&mut s);
    assert!(
        effects.contains(&Effect::EditTodo {
            edit: TodoEdit::Done { number: 2 }
        }),
        "{effects:?}"
    );
    event(
        &mut s,
        UiEvent::Todo {
            change: TodoChange::Edited {
                edit: TodoEdit::Done { number: 2 },
                list: list(&[
                    ("read the parser", Mark::Done),
                    ("fix the bound", Mark::Done),
                    ("run the tests", Mark::Pending),
                    ("write the docs", Mark::Pending),
                ]),
            },
        },
    );
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row == "todo: done \"fix the bound\""),
        "one dim row names the item"
    );
    run(&mut s);
    type_text(&mut s, "/todo clear");
    let effects = enter(&mut s);
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::EditTodo { .. })),
        "no change while a run goes"
    );
}

#[test]
fn the_words_after_todo_are_read_or_refused_by_name() {
    assert_eq!(ask_of(None), Ok(TodoAsk::Show));
    assert_eq!(ask_of(Some("  ")), Ok(TodoAsk::Show));
    assert_eq!(
        ask_of(Some("add  write the docs ")),
        Ok(TodoAsk::Edit(TodoEdit::Add {
            text: "write the docs".to_owned()
        }))
    );
    assert_eq!(
        ask_of(Some("drop 3")),
        Ok(TodoAsk::Edit(TodoEdit::Drop { number: 3 }))
    );
    assert_eq!(ask_of(Some("clear")), Ok(TodoAsk::Edit(TodoEdit::Clear)));
    for bad in ["done 0", "done x", "add", "clear all", "finish 2"] {
        assert!(ask_of(Some(bad)).is_err(), "{bad}: refused");
    }
}

#[test]
fn a_terminal_too_short_draws_the_doing_row_only_and_a_tiny_one_none() {
    let s = live(80, 12, four());
    let rows = region(&s);
    assert!(
        rows.iter().any(|row| row.contains("fix the bound")),
        "{rows:#?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains("run the tests")),
        "only the doing row at 12 rows: {rows:#?}"
    );
    let tiny = live(80, 6, four());
    assert!(
        !screen(&tiny)
            .0
            .iter()
            .any(|row| row.contains("fix the bound")),
        "nothing at 6 rows"
    );
}

/// A card waits while the run works on the list: the card is whole with its choices in their row, the rule says it
/// waits, and the checklist is not drawn beside it (the card is the one thing to read; the doing mark would be still,
/// since nothing works while the person decides). Answered, the run goes on and the checklist is back.
#[test]
fn a_waiting_card_is_drawn_alone_and_the_checklist_comes_back_with_the_run() {
    let card = UiEvent::ApprovalRequested {
        id: 2,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "cargo test".to_owned(),
            folder: Some("~/src/parser".to_owned()),
        },
        always: Some("this command in ~/src/parser".to_owned()),
        guard: None,
    };
    for (cols, rows) in [(80, 24), (40, 12)] {
        let mut s = live(cols, rows, four());
        committed(&mut s);
        event(&mut s, card.clone());
        assert!(
            s.live_todo().is_none(),
            "{cols}x{rows}: no checklist beside a card"
        );
        let screen_rows = screen(&s).0;
        let at = |needle: &str| screen_rows.iter().position(|row| row.contains(needle));
        let (top, choices) = (at("wants to run"), at("y allow once"));
        assert!(
            top.is_some(),
            "{cols}x{rows}: the card is on screen: {screen_rows:#?}"
        );
        assert_eq!(
            choices,
            top.map(|top| top + 4),
            "{cols}x{rows}: the card's rows are whole, its choices in their row: {screen_rows:#?}"
        );
        assert!(
            !screen_rows.iter().any(|row| row.contains("fix the bound")),
            "{cols}x{rows}: no row of the checklist under the card: {screen_rows:#?}"
        );
        assert!(
            screen_rows
                .iter()
                .any(|row| row.contains("waiting: approval")),
            "{cols}x{rows}: the rule says the run waits: {screen_rows:#?}"
        );
        // The card takes its keys once armed (400 ms); `y` allows once, and the run goes on.
        let _ticked = s.tick(Mono(crate::approval::ARM_MS));
        type_text(&mut s, "y");
        assert!(
            s.mode.run().is_some_and(|run| run.card().is_none()),
            "{cols}x{rows}: answered"
        );
        assert!(
            s.live_todo().is_some(),
            "{cols}x{rows}: the checklist is back"
        );
    }
}

// One test for each way a run can end: the live checklist is gone and the right row is written. A mutant that keeps the
// checklist after a run ended (the list drawn as live with no run going) turns every one of them red.

#[test]
fn a_run_the_model_ended_writes_how_many_items_are_left() {
    ends_saying(UiEvent::TurnEnded { stop: Stop::Done }, "todo: 3 left");
}

#[test]
fn a_run_the_model_ended_by_a_finished_compaction_is_the_model_s_end() {
    // The chat maps the core's `Compacted` stop to `Done`: it is no model turn, and ends as one that ended well.
    ends_saying(UiEvent::TurnEnded { stop: Stop::Done }, "todo: 3 left");
}

#[test]
fn a_run_the_person_stopped_names_the_item_and_the_count() {
    ends_saying(
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
        STOPPED,
    );
}

#[test]
fn a_run_cut_by_the_length_limit_says_stopped() {
    ends_saying(
        UiEvent::TurnEnded {
            stop: Stop::Cut {
                why: "length limit".to_owned(),
            },
        },
        STOPPED,
    );
}

#[test]
fn a_run_cut_by_the_turn_limit_says_stopped() {
    ends_saying(
        UiEvent::TurnEnded {
            stop: Stop::Cut {
                why: "turn limit, 100 model turns".to_owned(),
            },
        },
        STOPPED,
    );
}

#[test]
fn a_run_that_reached_the_slip_limit_says_stopped() {
    ends_saying(
        UiEvent::Refusal {
            reason: "slip_limit: twice in a row the model's calls could not be used".to_owned(),
            next_step: "say what to do differently, or try another model".to_owned(),
        },
        STOPPED,
    );
}

#[test]
fn a_run_that_reached_the_repeat_limit_says_stopped() {
    ends_saying(
        UiEvent::Refusal {
            reason: "repeat_limit: the model repeated a call whose result it already had"
                .to_owned(),
            next_step: "say what to do differently".to_owned(),
        },
        STOPPED,
    );
}

#[test]
fn a_run_that_failed_says_stopped_with_no_mark_of_activity() {
    let mut s = live(80, 24, four());
    committed(&mut s);
    event(
        &mut s,
        UiEvent::Refusal {
            reason: "stream_error: the server closed the connection".to_owned(),
            next_step: "send a message to go on".to_owned(),
        },
    );
    let lines = crate::commit(&mut s);
    let row = lines
        .iter()
        .find(|row| row.plain().starts_with("todo: stopped"))
        .expect("the stopped row is written");
    let dim = s.palette.style(crate::style::Role::Dim);
    assert!(
        row.spans().iter().all(|span| span.style() == dim),
        "the row is dim, with no mark in a tone that reads as activity: {row:?}"
    );
    ends_saying(
        UiEvent::Refusal {
            reason: "stream_error: the server closed the connection".to_owned(),
            next_step: "send a message to go on".to_owned(),
        },
        STOPPED,
    );
}

#[test]
fn a_run_whose_events_were_lost_says_stopped() {
    ends_saying(
        UiEvent::Refusal {
            reason: "lagged: 4 events came faster than the screen".to_owned(),
            next_step: "reopen the session with --session ID to read it whole".to_owned(),
        },
        STOPPED,
    );
}
