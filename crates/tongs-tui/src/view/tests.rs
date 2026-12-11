//! What the ember and the status rule's left end say, tick by tick: whose turn it is, how long a finished turn took,
//! and the opening's Gleed. Each test reads frames of a `State` at named instants, so the plain
//! text and the style of a cell are what a person sees at that tick.

use super::*;
use crate::buffer::Cell;
use crate::esc::Keys;
use crate::event::{
    Ask, Held, Mono, NodeId, Price, Stop, Tokens, TreeNode, TreeSnapshot, UiEvent, WaitKind,
};
use crate::msg::{Key, KeyCode, Msg};
use crate::slash::{Name, Offer};
use crate::state::{Config, commit, reduce};
use crate::status::{Pulse, TICK_MS, ember as breathing_ember};
use crate::style::{Depth, Palette, Theme};

const COLS: u16 = 72;

fn palette() -> Palette {
    Palette::new(Theme::Dark, Depth::TrueColor)
}

fn state(cols: u16, motion: Motion) -> State {
    State::new(Config {
        cols,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion,
        keys: Keys::Disambiguated,
    })
}

fn event(s: &mut State, event: UiEvent) {
    reduce(s, Msg::Event(event));
}

/// The clock reads `ms`.
fn at(s: &mut State, ms: u64) {
    reduce(s, Msg::Tick { at: Mono(ms) });
}

/// The person sends a message: a turn begins on the clock as it reads.
fn send(s: &mut State) {
    reduce(s, Msg::Key(Key::char('q')));
    reduce(s, Msg::Key(Key::plain(KeyCode::Enter)));
}

fn ended(s: &mut State, stop: Stop) {
    event(s, UiEvent::TurnEnded { stop });
}

/// A turn that began at 0 and ended at 14 s with `stop`, the clock at the end's instant.
fn turn_of_14s(motion: Motion, stop: Stop) -> State {
    let mut s = state(COLS, motion);
    send(&mut s);
    at(&mut s, 14_000);
    ended(&mut s, stop);
    s
}

/// The status rule of the frame: its text and the style of each cell.
struct Rule {
    text: String,
    styles: Vec<Style>,
}

fn rule(s: &State) -> Rule {
    let mut buf = Buffer::new(1, 1);
    let frame = view(s, &mut buf);
    let rows: Vec<String> = (0..frame.rows).map(|y| buf.row_text(y)).collect();
    let y = (0..frame.rows)
        .rev()
        .find(|y| buf.row_text(*y).contains("───"))
        .unwrap_or_else(|| panic!("the frame has a status rule: {rows:?}"));
    Rule {
        text: buf.row_text(y),
        styles: buf.row(y).iter().map(Cell::style).collect(),
    }
}

/// A rule of `width` cells with `left` at its left end.
fn ruled(left: &str, width: u16) -> String {
    let fill = usize::from(width) - left.chars().count() - 1;
    format!("{left} {}", "─".repeat(fill))
}

fn approval() -> UiEvent {
    UiEvent::ApprovalRequested {
        id: 7,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "cargo test".to_owned(),
            folder: None,
        },
        always: None,
        guard: None,
    }
}

/// The ember's cell and the rule's first cell after the left text, at each of the ticks from `first`, one a tick.
fn frames(s: &mut State, first: u64, count: u64) -> Vec<(String, Style, Style)> {
    (first..first + count)
        .map(|tick| {
            at(s, tick * TICK_MS);
            let rule = rule(s);
            let glyph = rule.text.chars().next().unwrap_or(' ').to_string();
            let fill = rule
                .text
                .chars()
                .position(|c| c == '─')
                .expect("a rule has a rule cell");
            (glyph, rule.styles[0], rule.styles[fill])
        })
        .collect()
}

#[test]
fn the_ember_holds_still_while_the_person_decides_and_breathes_while_the_machine_waits() {
    let held = |s: &mut State| frames(s, 1, 8);
    let mut deciding = state(COLS, Motion::Full);
    send(&mut deciding);
    event(&mut deciding, approval());
    let still = held(&mut deciding);
    assert!(
        still.iter().all(|frame| frame == &still[0]),
        "the glyph, its style and the rule's glow are the same on 8 consecutive ticks while a decision waits: {still:?}"
    );
    assert_eq!(
        (still[0].0.as_str(), still[0].1, still[0].2),
        ("◉", palette().heat(5), palette().heat(5)),
        "the held ember is the ember glyph at heat 5, and the rule's glow stands at that heat"
    );
    let mut waiting = state(COLS, Motion::Full);
    send(&mut waiting);
    event(
        &mut waiting,
        UiEvent::Wait {
            kind: WaitKind::FirstToken,
            since: Mono(0),
        },
    );
    let breathing = held(&mut waiting);
    assert!(
        breathing.iter().any(|frame| frame != &breathing[0]),
        "a machine wait differs across the same ticks: {breathing:?}"
    );
    assert!(
        breathing
            .iter()
            .any(|(glyph, _, _)| glyph != &breathing[0].0),
        "the machine's ember changes its glyph as it breathes: {breathing:?}"
    );
    assert!(
        breathing.iter().any(|(_, _, glow)| glow != &breathing[0].2),
        "and so does the glow of the rule beside it: {breathing:?}"
    );
}

#[test]
fn a_decision_counts_its_time_while_the_ember_stands_still() {
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    event(&mut s, approval());
    for (ms, counter) in [(0, "(0s)"), (3_040, "(3s)"), (65_000, "(1m05s)")] {
        at(&mut s, ms);
        let rule = rule(&s);
        assert!(
            rule.text
                .starts_with(&format!("◉ waiting: approval {counter} ─")),
            "the elapsed counter is text and still counts at {ms} ms: {:?}",
            rule.text
        );
        assert_eq!(
            rule.styles[0],
            palette().heat(5),
            "and the ember is at heat 5 at {ms} ms"
        );
    }
}

#[test]
fn with_reduced_motion_the_held_ember_is_the_one_steady_ember() {
    let mut s = state(COLS, Motion::Reduced);
    send(&mut s);
    event(&mut s, approval());
    let (glyph, style) = breathing_ember(Mono(0), Motion::Reduced, palette());
    for tick in [0, 3, 9] {
        at(&mut s, tick * TICK_MS);
        let rule = rule(&s);
        assert_eq!(
            (rule.text.chars().next(), rule.styles[0]),
            (glyph.chars().next(), style),
            "reduced motion has one steady ember at every instant, a decision or not (tick {tick})"
        );
    }
}

#[test]
fn a_turn_that_ended_well_cools_its_ember_in_place_and_says_how_long_it_took() {
    let mut s = turn_of_14s(Motion::Full, Stop::Done);
    let mut seen = Vec::new();
    for (tick, glyph, heat) in [(0, "◉", 5), (1, "●", 4), (2, "•", 3), (3, "∙", 2)] {
        at(&mut s, 14_000 + tick * TICK_MS);
        assert_eq!(
            s.tick_interval(),
            Some(TICK_MS),
            "the clock runs while the ember cools (tick {tick})"
        );
        let rule = rule(&s);
        assert_eq!(
            rule.text,
            ruled(glyph, COLS),
            "tick {tick}: the ember's cell, then the rule"
        );
        assert_eq!(
            rule.styles[0],
            palette().heat(heat),
            "tick {tick}: the ember at heat {heat}"
        );
        seen.push(rule.text);
    }
    at(&mut s, 14_000 + 4 * TICK_MS);
    let settled = rule(&s);
    assert_eq!(
        settled.text,
        ruled("done in 14s", COLS),
        "after 4 ticks the words take the ember's place"
    );
    assert_eq!(
        settled.styles[0],
        palette().style(Role::Dim),
        "in the ash role"
    );
    assert_eq!(
        s.tick_interval(),
        None,
        "an idle UI needs no clock once the ember has cooled"
    );
    at(&mut s, 60_000);
    assert_eq!(
        rule(&s).text,
        settled.text,
        "and the words stay until something else ends them"
    );
    assert!(
        seen.iter().all(|text| !text.contains("done in")),
        "the words are not there while the ember cools: {seen:?}"
    );
}

/// A turn that began at 0 and ended well at `ms`, the clock at the end's instant.
fn turn_of(ms: u64, motion: Motion) -> State {
    let mut s = state(COLS, motion);
    send(&mut s);
    at(&mut s, ms);
    ended(&mut s, Stop::Done);
    s
}

#[test]
fn a_turn_of_under_a_second_says_nothing_and_one_of_a_second_says_it() {
    // The expectations come from the rule, before the run: 999 ms is under the second and says nothing; 1000 ms is a
    // second, and says `done in 1s`. The ember cools either way, then the cell is the rule's own.
    for (ms, words) in [
        (999, ruled_of_nothing()),
        (1_000, ruled("done in 1s", COLS)),
    ] {
        let mut s = turn_of(ms, Motion::Full);
        for (tick, glyph) in [(0, "◉"), (1, "●"), (2, "•"), (3, "∙")] {
            at(&mut s, ms + tick * TICK_MS);
            assert_eq!(
                rule(&s).text,
                ruled(glyph, COLS),
                "{ms} ms, tick {tick}: the ember cools whatever the turn took"
            );
        }
        at(&mut s, ms + 4 * TICK_MS);
        assert_eq!(rule(&s).text, words, "{ms} ms: after the cooling");
        assert_eq!(s.tick_interval(), None, "{ms} ms: and nothing moves");
    }
    for (ms, words) in [
        (999, ruled_of_nothing()),
        (1_000, ruled("done in 1s", COLS)),
    ] {
        let s = turn_of(ms, Motion::Reduced);
        assert_eq!(
            rule(&s).text,
            words,
            "{ms} ms with reduced motion: at once, no ember between"
        );
    }
}

#[test]
fn the_words_and_the_counter_never_disagree() {
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    at(&mut s, 14_000);
    let (glyph, _) = breathing_ember(Mono(14_000), Motion::Full, palette());
    assert!(
        rule(&s)
            .text
            .starts_with(&format!("{glyph} working (14s) ─")),
        "the counter before the end: {:?}",
        rule(&s).text
    );
    ended(&mut s, Stop::Done);
    at(&mut s, 14_000 + 4 * TICK_MS);
    assert!(
        rule(&s).text.starts_with("done in 14s ─"),
        "the counter's last reading is what the words say: {:?}",
        rule(&s).text
    );
}

#[test]
fn the_ember_cools_at_the_rules_left_end_when_it_was_at_the_answers_cursor() {
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    event(
        &mut s,
        UiEvent::TextDelta {
            text: "The parser fails on the empty input".to_owned(),
        },
    );
    at(&mut s, 5_000);
    assert!(
        rule(&s).text.starts_with("  5s ─"),
        "the cursor has the ember, the rule only the clock: {:?}",
        rule(&s).text
    );
    ended(&mut s, Stop::Done);
    assert_eq!(
        rule(&s).text,
        ruled("◉", COLS),
        "the cooling starts at the rule's left end whichever row had the ember"
    );
    at(&mut s, 5_000 + 4 * TICK_MS);
    assert_eq!(
        rule(&s).text,
        ruled("done in 5s", COLS),
        "and ends in the words"
    );
}

#[test]
fn with_reduced_motion_the_settled_words_show_at_once() {
    let mut s = turn_of_14s(Motion::Reduced, Stop::Done);
    assert_eq!(
        rule(&s).text,
        ruled("done in 14s", COLS),
        "no intermediate frame"
    );
    assert_eq!(
        s.tick_interval(),
        None,
        "and no clock to run for it: the ember did not move"
    );
    at(&mut s, 14_000 + TICK_MS);
    assert_eq!(
        rule(&s).text,
        ruled("done in 14s", COLS),
        "a tick changes nothing"
    );
}

#[test]
fn a_turn_that_did_not_end_well_says_nothing_of_how_long_it_took() {
    let plain_rule = ruled_of_nothing();
    for (what, stop) in [
        (
            "cut short",
            Stop::Cut {
                why: "length limit".to_owned(),
            },
        ),
        ("stopped", Stop::Cancelled),
    ] {
        for motion in [Motion::Full, Motion::Reduced] {
            let mut s = turn_of_14s(motion, stop.clone());
            for tick in 0..8 {
                at(&mut s, 14_000 + tick * TICK_MS);
                assert_eq!(
                    rule(&s).text,
                    plain_rule,
                    "{what} ({motion:?}), tick {tick}: no ember cools and no words are said"
                );
            }
            assert_eq!(
                s.tick_interval(),
                None,
                "{what} ({motion:?}): nothing moves"
            );
        }
    }
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    at(&mut s, 14_000);
    event(
        &mut s,
        UiEvent::Refusal {
            reason: "context_full".to_owned(),
            next_step: "branch from an earlier turn".to_owned(),
        },
    );
    for tick in 0..8 {
        at(&mut s, 14_000 + tick * TICK_MS);
        assert_eq!(
            rule(&s).text,
            plain_rule,
            "a refused turn, tick {tick}: no ember cools and no words are said"
        );
    }
}

/// The status rule of an idle UI that has nothing to say: a rule and nothing else.
fn ruled_of_nothing() -> String {
    "─".repeat(usize::from(COLS))
}

#[test]
fn a_turn_the_person_asked_to_stop_that_the_core_ended_done_is_done() {
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    at(&mut s, 3_000);
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
    ended(&mut s, Stop::Done);
    at(&mut s, 3_000 + 4 * TICK_MS);
    assert_eq!(
        rule(&s).text,
        ruled("done in 3s", COLS),
        "the stop crossed the end: the answer is whole and its time is a fact; a cancelled end is the stopped line's"
    );
}

#[test]
fn a_turn_drawn_again_from_the_journal_says_nothing_of_how_long_it_took() {
    let mut s = state(COLS, Motion::Full);
    event(&mut s, UiEvent::TurnRestored);
    event(
        &mut s,
        UiEvent::TextDelta {
            text: "An old answer.".to_owned(),
        },
    );
    at(&mut s, 9_000);
    ended(&mut s, Stop::Done);
    for tick in 0..6 {
        at(&mut s, 9_000 + tick * TICK_MS);
        assert_eq!(
            rule(&s).text,
            ruled_of_nothing(),
            "tick {tick}: the journal's clock is not a wait the person sat through"
        );
    }
}

/// What a turn that began at `began` says on its rule at `now`: the ember as it breathes then, and the counter.
fn working(began: u64, now: u64) -> String {
    let (glyph, _) = breathing_ember(Mono(now), Motion::Full, palette());
    ruled(
        &format!("{glyph} working ({}s)", (now - began) / 1000),
        COLS,
    )
}

#[test]
fn a_turn_that_starts_while_the_ember_cools_ends_the_cooling_in_either_order() {
    // The turn starts, then the clock reads.
    let mut start_then_tick = turn_of_14s(Motion::Full, Stop::Done);
    send(&mut start_then_tick);
    at(&mut start_then_tick, 14_000 + TICK_MS);
    // The clock reads, then the turn starts.
    let mut tick_then_start = turn_of_14s(Motion::Full, Stop::Done);
    at(&mut tick_then_start, 14_000 + TICK_MS);
    send(&mut tick_then_start);
    for (order, s) in [
        ("start, then tick", &start_then_tick),
        ("tick, then start", &tick_then_start),
    ] {
        assert_eq!(
            rule(s).text,
            working(14_000, 14_000 + TICK_MS),
            "{order}: the running turn's words, and no cooling ember or `done in`"
        );
        assert_eq!(
            s.tick_interval(),
            Some(TICK_MS),
            "{order}: a running turn animates"
        );
    }
    // The next turn's end is its own: it cools from there, and says its own time.
    for s in [&mut start_then_tick, &mut tick_then_start] {
        at(s, 20_000);
        ended(s, Stop::Done);
        let end = rule(s).text;
        assert_eq!(end, ruled("◉", COLS), "the new end cools afresh");
        at(s, 20_000 + 4 * TICK_MS);
        let said = rule(s).text;
        assert!(
            said.starts_with("done in ") && said != ruled("done in 14s", COLS),
            "and says the new turn's time: {said:?}"
        );
    }
}

fn tree_with_a_prompt() -> TreeSnapshot {
    let node = |id, parent: Option<u64>, label: &str, turn, prompt: Option<&str>| TreeNode {
        id: NodeId(id),
        parent: parent.map(NodeId),
        label: label.to_owned(),
        turn,
        tokens: Some(Tokens(u64::from(turn) * 1_000)),
        price: Price::default(),
        prompt: prompt.map(str::to_owned),
    };
    TreeSnapshot {
        nodes: vec![
            node(1, None, "start", 0, None),
            node(2, Some(1), "fix parser", 1, Some("fix the parser")),
        ],
        active: NodeId(2),
    }
}

#[test]
fn an_edit_that_starts_ends_the_words_whether_the_ember_cooled_or_not() {
    for cooled_first in [false, true] {
        let mut s = turn_of_14s(Motion::Full, Stop::Done);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_a_prompt(),
            },
        );
        if cooled_first {
            at(&mut s, 14_000 + 4 * TICK_MS);
            assert!(
                rule(&s).text.starts_with("done in 14s"),
                "the words stand before the edit"
            );
        }
        reduce(&mut s, Msg::Key(Key::ctrl('t')));
        reduce(&mut s, Msg::Key(Key::char('e')));
        at(&mut s, 14_000 + 6 * TICK_MS);
        let text = rule(&s).text;
        assert!(
            text.starts_with("editing turn 1"),
            "the edit's own words (cooled first: {cooled_first}): {text:?}"
        );
        assert!(
            !text.contains("done in") && !text.starts_with('◉'),
            "and neither the cooling nor the words (cooled first: {cooled_first}): {text:?}"
        );
        assert_eq!(
            s.tick_interval(),
            None,
            "nothing moves while the person edits (cooled first: {cooled_first})"
        );
        // Leaving the edit brings back nothing: what the rule said of the turn ended with the edit's start.
        reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
        let text = rule(&s).text;
        assert!(
            text.starts_with("──") && !text.contains("done in"),
            "the edit is cancelled: the rule says nothing at its left end, not the turn's old words (cooled first: {cooled_first}): {text:?}"
        );
    }
}

#[test]
fn another_session_that_opens_ends_the_words_whether_the_ember_cooled_or_not() {
    for cooled_first in [false, true] {
        let mut s = turn_of_14s(Motion::Full, Stop::Done);
        if cooled_first {
            at(&mut s, 14_000 + 4 * TICK_MS);
        }
        event(
            &mut s,
            UiEvent::Opened {
                model: "m".to_owned(),
                engine: "e".to_owned(),
                folder: "~/w".to_owned(),
                held: Held::Warm,
            },
        );
        at(&mut s, 14_000 + TICK_MS);
        assert_eq!(
            rule(&s).text,
            ruled_of_nothing(),
            "the opened session has said nothing yet (cooled first: {cooled_first})"
        );
        at(&mut s, 14_000 + 6 * TICK_MS);
        assert_eq!(
            s.tick_interval(),
            None,
            "and nothing moves (cooled first: {cooled_first})"
        );
    }
}

#[test]
fn an_overlay_open_while_the_ember_cools_holds_the_clock_and_the_words_follow() {
    let mut s = turn_of_14s(Motion::Full, Stop::Done);
    at(&mut s, 14_000 + TICK_MS);
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    assert_eq!(
        s.tick_interval(),
        None,
        "an overlay does not move: the clock is not asked for while it is up"
    );
    at(&mut s, 24_000);
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    assert_eq!(
        rule(&s).text,
        ruled("done in 14s", COLS),
        "the cooling ended on the clock's first reading after the overlay's long stay, and the words stand"
    );
    assert_eq!(s.tick_interval(), None, "and nothing moves");
}

#[test]
fn a_turn_that_ends_under_an_overlay_that_was_already_open_says_its_time_when_the_overlay_closes() {
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    at(&mut s, 14_000);
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    ended(&mut s, Stop::Done);
    assert_eq!(
        s.tick_interval(),
        None,
        "an overlay does not move, and the turn's end under it starts no clock"
    );
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    assert_eq!(
        s.tick_interval(),
        Some(TICK_MS),
        "the overlay closed: the ember that was to cool runs its clock"
    );
    at(&mut s, 14_000 + TICK_MS);
    assert_eq!(
        rule(&s).text,
        ruled("●", COLS),
        "it cools from the turn's end, one step a tick"
    );
    at(&mut s, 14_000 + 4 * TICK_MS);
    assert_eq!(
        rule(&s).text,
        ruled("done in 14s", COLS),
        "and the words end it"
    );
}

#[test]
fn the_words_and_the_breadcrumb_share_a_row_at_30_to_40_columns() {
    for width in 30..=40u16 {
        let mut s = state(width, Motion::Reduced);
        send(&mut s);
        event(
            &mut s,
            UiEvent::TreeChanged {
                tree: tree_with_a_prompt(),
            },
        );
        at(&mut s, 14_000);
        ended(&mut s, Stop::Done);
        let mut buf = Buffer::new(1, 1);
        let frame = view(&s, &mut buf);
        let text = (0..frame.rows)
            .map(|y| buf.row_text(y))
            .find(|row| row.contains('─'))
            .unwrap_or_default();
        assert!(
            display_width(&text) <= width,
            "width {width}: the rule fits: {text:?}"
        );
        assert!(
            text.starts_with("done in 14s"),
            "width {width}: the words come first, whole, and the breadcrumb takes what is left: {text:?}"
        );
    }
}

#[test]
fn the_words_fit_every_width_and_give_way_in_whole_forms() {
    for width in 1..=40u16 {
        let mut s = state(width, Motion::Reduced);
        send(&mut s);
        at(&mut s, 14_000);
        ended(&mut s, Stop::Done);
        let mut buf = Buffer::new(1, 1);
        let frame = view(&s, &mut buf);
        let text = (0..frame.rows)
            .map(|y| buf.row_text(y))
            .find(|row| row.contains('─'))
            .unwrap_or_default();
        assert!(
            display_width(&text) <= width,
            "width {width}: the rule fits: {text:?}"
        );
        let words = if width >= 16 {
            "done in 14s"
        } else if width >= 8 {
            "14s"
        } else {
            ""
        };
        assert!(
            text.starts_with(words) && (!words.is_empty() || !text.contains("14s")),
            "width {width}: `done in 14s` while the row holds it with a rule beside it, then `14s`, then nothing: {text:?}"
        );
    }
}

#[test]
fn every_state_of_the_rule_reads_differently_without_colour() {
    let mut deciding = state(COLS, Motion::Full);
    send(&mut deciding);
    event(&mut deciding, approval());
    let mut waiting = state(COLS, Motion::Full);
    send(&mut waiting);
    event(
        &mut waiting,
        UiEvent::Wait {
            kind: WaitKind::FirstToken,
            since: Mono(0),
        },
    );
    let mut stopping = state(COLS, Motion::Full);
    send(&mut stopping);
    reduce(&mut stopping, Msg::Key(Key::plain(KeyCode::Esc)));
    let mut running = state(COLS, Motion::Full);
    send(&mut running);
    let cooling = turn_of_14s(Motion::Full, Stop::Done);
    let mut done = turn_of_14s(Motion::Full, Stop::Done);
    at(&mut done, 14_000 + 4 * TICK_MS);
    let idle = state(COLS, Motion::Full);
    let texts: Vec<(&str, String)> = [
        ("a decision", &deciding),
        ("a machine wait", &waiting),
        ("a stop", &stopping),
        ("a turn working", &running),
        ("a turn that ended well, cooling", &cooling),
        ("a turn that ended well, settled", &done),
        ("idle", &idle),
    ]
    .into_iter()
    .map(|(what, s)| (what, rule(s).text))
    .collect();
    for (i, (a, text_a)) in texts.iter().enumerate() {
        for (b, text_b) in &texts[i + 1..] {
            assert!(
                text_a != text_b,
                "{a} and {b} must not look alike in plain text: {text_a:?}"
            );
        }
    }
}

#[test]
fn the_run_alone_says_whose_turn_it_is() {
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    assert_eq!(
        s.mode.run().map(Run::pulse),
        Some(Pulse::Breathing),
        "a running turn is the machine's"
    );
    event(&mut s, approval());
    assert_eq!(
        s.mode.run().map(Run::pulse),
        Some(Pulse::Held),
        "a card waiting is the person's"
    );
}

/// A new session's opening as the person sees it, one string per row.
fn opening(cols: u16, held: Held) -> Vec<String> {
    let mut s = state(cols, Motion::Full);
    event(
        &mut s,
        UiEvent::Opened {
            model: "qwen3.8-27b q4".to_owned(),
            engine: "bloomery".to_owned(),
            folder: "~/src/parser".to_owned(),
            held,
        },
    );
    commit(&mut s)
        .iter()
        .map(crate::text::Line::plain)
        .collect()
}

#[test]
fn the_opening_shows_gleed_in_the_pose_the_engines_state_names_at_72_columns() {
    // The rows are the design sheet's cells for each state, placed from column 1 with the wordmark from column 10
    // (see `cards::tests`, which derives them). Plain text tells the four poses apart without colour.
    // 2026-12-11 (the vision verdict on the header, tongs131): re-pinned to the sheet's new cells, as `cards::tests`.
    assert_eq!(
        opening(COLS, Held::Empty),
        [
            "",
            "     ▗▘",
            "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
            "  ▟ ▗▗▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
            "  ▜   ▛   qwen3.8-27b q4 ∙ bloomery ∙ ~/src/parser",
            "",
        ],
        "a new session: Gleed is idle"
    );
    assert_eq!(
        opening(COLS, Held::Warm),
        [
            "",
            "     ▗",
            "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
            "  ▟ ╺╺▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
            "  ▜   ▛   qwen3.8-27b q4 ∙ bloomery ∙ ~/src/parser",
            "",
        ],
        "a reopened session the engine can continue at once: Gleed is done, its eyes shut"
    );
    assert_eq!(
        opening(COLS, Held::Cold),
        [
            "",
            "     ▐",
            "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
            "  ▟ ▐▐▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
            "  ▜   ▛   qwen3.8-27b q4 ∙ bloomery ∙ ~/src/parser",
            "",
        ],
        "a reopened session the engine must read again: Gleed waits, its eyes narrowed"
    );
    assert_eq!(
        opening(COLS, Held::Unknown),
        [
            "",
            "   ▝▖",
            "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
            "  ▟ ╺╺▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
            "  ▜   ▛   qwen3.8-27b q4 ∙ bloomery ∙ ~/src/parser",
            "",
        ],
        "a reopened session of unknown heat: Gleed is failed, told from the done one by its tip without colour"
    );
}

#[test]
fn the_narrow_header_does_not_say_what_the_engine_holds() {
    for cols in [20, 39] {
        let rows = |held| opening(cols, held);
        assert_eq!(
            rows(Held::Empty),
            rows(Held::Warm),
            "below 40 columns the one-row header is the same ({cols} columns), with no Gleed"
        );
        assert_eq!(
            rows(Held::Warm),
            rows(Held::Cold),
            "whatever the engine holds ({cols} columns)"
        );
        assert_eq!(
            rows(Held::Cold),
            rows(Held::Unknown),
            "whatever the engine holds ({cols} columns)"
        );
    }
    assert_eq!(
        opening(39, Held::Warm),
        ["tongs  qwen3.8-27b q4 ∙ bloomery", ""],
        "one row of text and a blank: no Gleed below 40 columns"
    );
}

/// The hint row `state` draws at `width`: the completion row of `offer`, or without one the row of keys.
fn hint_row(state: &State, width: u16, offer: Option<&Offer>) -> String {
    let mut buf = Buffer::new(width, 1);
    match offer {
        Some(offer) => draw_completion(state, &mut buf, 0, offer),
        None => draw_hint(state, &mut buf, 0),
    }
    buf.row_text(0)
}

/// The status line `row` ends with: the longest form of `state`'s status line that is a suffix of it, empty when the row
/// shows none.
fn status_in(state: &State, row: &str) -> String {
    gauge_forms(state)
        .iter()
        .map(|(form, _)| form.plain())
        .filter(|text| row.trim_end().ends_with(text.as_str()))
        .max_by_key(String::len)
        .unwrap_or_default()
}

#[test]
fn the_completion_row_never_costs_the_status_line_any_of_its_text() {
    // 2026-12-11: the property the earlier pins of `slash::tests` (a width of 49, then 55, and a rule that let the status
    // line stand beside the whole list and the list less one name) did not hold: with the completion row on the screen,
    // the status line reads what it reads without it. On 80 columns, with eight commands, the model name had vanished from
    // the status line while the person typed `/`.
    let mut s = state(100, Motion::Full);
    s.model = Some("qwen3.8-27b q4".to_owned());
    s.context = Some((Tokens(44_000), Some(Tokens(131_072))));
    let full = gauge_forms(&s)[0].0.plain();
    assert_eq!(
        full, "qwen3.8-27b q4 · 44k/131k ctx (33%)",
        "the status line the test reads"
    );
    // The narrowest width the plain hint row draws the whole status line at.
    let narrowest = (1..=200)
        .find(|width| status_in(&s, &hint_row(&s, *width, None)) == full)
        .expect("a wide row shows the whole status line");
    assert!(
        narrowest <= 80,
        "the whole status line is drawn on an 80-column row: {narrowest}"
    );
    let lists: Vec<Offer> = (2..=Name::ALL.len())
        .map(|count| Offer::Names(Name::ALL[..count].to_vec()))
        .collect();
    for width in narrowest..=200 {
        for offer in &lists {
            let row = hint_row(&s, width, Some(offer));
            assert_eq!(
                status_in(&s, &row),
                full,
                "at {width} columns with {offer:?} the completion row costs the status line: {row:?}"
            );
        }
    }
    // Below that width the completion row may show more of the status line than the keys do, never less.
    for width in 1..narrowest {
        let without = status_in(&s, &hint_row(&s, width, None));
        for offer in &lists {
            let with = status_in(&s, &hint_row(&s, width, Some(offer)));
            assert!(
                with.len() >= without.len(),
                "at {width} columns the completion row shows {with:?}, the keys' row {without:?}"
            );
        }
    }
}

/// The status line's forms in text, longest first, for a state that names `window` and has had `used` counted and holds
/// no model, no warmth and no title: the meter's own forms.
fn meter_forms(used: u64, window: Option<u64>) -> Vec<String> {
    let mut s = state(100, Motion::Full);
    s.context = Some((Tokens(used), window.map(Tokens)));
    gauge_forms(&s)
        .iter()
        .map(|(form, _)| form.plain())
        .collect()
}

#[test]
fn the_meter_reads_the_count_the_window_and_the_share_at_four_sizes() {
    // The share is the integer floor of used over the window (never 100 while there is room), the count and the window
    // use the meter's own units.
    for (used, whole, share, count) in [
        (912, "912/131k ctx (0%)", "912 ctx (0%)", "912 ctx"),
        (4_100, "4.1k/131k ctx (3%)", "4.1k ctx (3%)", "4.1k ctx"),
        (44_000, "44k/131k ctx (33%)", "44k ctx (33%)", "44k ctx"),
        (131_071, "131k/131k ctx (99%)", "131k ctx (99%)", "131k ctx"),
    ] {
        assert_eq!(
            meter_forms(used, Some(131_072)),
            [whole, share, count],
            "{used} of 131072, the three forms longest first"
        );
    }
    assert_eq!(
        meter_forms(44_000, None),
        ["44k ctx"],
        "a window the config does not name is not made up: the count alone, no share"
    );
    assert_eq!(
        meter_forms(150_000, Some(131_072))[1],
        "150k ctx (114%)",
        "a count past its window says so"
    );
}

#[test]
fn the_meter_shows_nothing_until_a_request_reports_one() {
    let s = state(100, Motion::Full);
    assert!(
        gauge_forms(&s).is_empty(),
        "no model, no count, no warmth: no status line"
    );
    let mut s = state(100, Motion::Full);
    s.model = Some("qwen3.8-27b q4".to_owned());
    let forms: Vec<String> = gauge_forms(&s).iter().map(|(f, _)| f.plain()).collect();
    assert_eq!(
        forms,
        ["qwen3.8-27b q4"],
        "the model alone, no meter made up"
    );
}

#[test]
fn the_meter_never_costs_the_model_name() {
    // 2026-12-11, the lead's decision for the compaction round: the meter yields to the model name. The property, as the
    // completion row's: at every width, with the keys' row or with the completion row, a row that has room for the model
    // when the status line holds no meter has the model when it holds one.
    let mut with_meter = state(100, Motion::Full);
    with_meter.model = Some("qwen3.8-27b q4".to_owned());
    with_meter.context = Some((Tokens(44_000), Some(Tokens(131_072))));
    let mut without = state(100, Motion::Full);
    without.model = with_meter.model.clone();
    let lists: Vec<Option<Offer>> = std::iter::once(None)
        .chain((2..=Name::ALL.len()).map(|count| Some(Offer::Names(Name::ALL[..count].to_vec()))))
        .collect();
    let mut meter_beside_model = 0;
    let mut meter_alone = 0;
    for width in 1..=200 {
        for offer in &lists {
            let had = hint_row(&without, width, offer.as_ref());
            let has = hint_row(&with_meter, width, offer.as_ref());
            let model = "qwen3.8-27b q4";
            assert!(
                !had.contains(model) || has.contains(model),
                "at {width} columns with {offer:?} the meter costs the model name: {has:?} (without it {had:?})"
            );
            if has.contains("ctx") && has.contains(model) {
                meter_beside_model += 1;
            }
            if has.contains("ctx") && !has.contains(model) {
                meter_alone += 1;
            }
        }
    }
    assert!(
        meter_beside_model > 0,
        "the property is not vacuous: the meter is drawn beside the model on some widths"
    );
    assert!(
        meter_alone > 0,
        "and on some the model gives way before nothing is left but the meter (so the order is the test's, not luck)"
    );
}
