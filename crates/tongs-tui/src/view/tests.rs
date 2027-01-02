use super::*;
use crate::buffer::Cell;
use crate::cards::{Opening, SPLASH_COLS, header, opening_form};
use crate::esc::Keys;
use crate::event::{
    Ask, DecodeRate, Figures, Held, JobLine, JobLineEnd, Mono, NodeId, Price, RateSource, Stop,
    Tokens, TreeNode, TreeSnapshot, UiEvent, WaitKind,
};
use crate::gleed::{EYES_COLS, Eyes, GLEED_COLS};
use crate::msg::{Key, KeyCode, Msg};
use crate::permission::{ApprovalMode, SandboxShown};
use crate::slash::{Name, Offer};
use crate::state::{Config, commit, reduce};
use crate::status::{COOL_TICKS, Pulse, TICK_MS};
use crate::style::{Depth, EMBER_HEAT, Palette, Role, Theme};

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

// WHY: seven rows have no hint row, so the mode is on the rule.
fn short_state(cols: u16) -> State {
    State::new(Config {
        cols,
        rows: 7,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
        keys: Keys::Disambiguated,
    })
}

fn event(s: &mut State, event: UiEvent) {
    reduce(s, Msg::Event(event));
}

fn at(s: &mut State, ms: u64) {
    reduce(s, Msg::Tick { at: Mono(ms) });
}

fn send(s: &mut State) {
    reduce(s, Msg::Key(Key::char('q')));
    reduce(s, Msg::Key(Key::plain(KeyCode::Enter)));
}

fn ended(s: &mut State, stop: Stop) {
    event(s, UiEvent::TurnEnded { stop });
}

fn turn_of_14s(motion: Motion, stop: Stop) -> State {
    let mut s = state(COLS, motion);
    send(&mut s);
    at(&mut s, 14_000);
    ended(&mut s, stop);
    s
}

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

fn frames(s: &mut State, first: u64, count: u64) -> Vec<(String, Style, Style)> {
    (first..first + count)
        .map(|tick| {
            at(s, tick * TICK_MS);
            let rule = rule(s);
            let glyph = rule.text.chars().take(2).collect();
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
fn the_eyes_hold_still_while_the_person_decides_and_flicker_while_the_machine_waits() {
    // RE-PIN(2026-12-12): from `the_ember_holds_still_while_the_person_decides_and_breathes_while_the_ machine_waits`:
    // Gleed's eyes stand where the ember did. What it pinned holds: on the person's turn the cells, their style and the
    // glow are the same on every tick; on the machine's they move.
    let held = |s: &mut State| frames(s, 1, 8);
    let mut deciding = state(COLS, Motion::Full);
    send(&mut deciding);
    event(&mut deciding, approval());
    let still = held(&mut deciding);
    assert!(
        still.iter().all(|frame| frame == &still[0]),
        "the cells, their style and the rule's glow are the same on 8 consecutive ticks while a decision waits: {still:?}"
    );
    assert_eq!(
        (still[0].0.as_str(), still[0].1, still[0].2),
        ("▐▐", palette().style(Role::Dim), palette().heat(5)),
        "the eyes are narrowed to slits, in ash, and the rule's glow stands at the held heat"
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
        "the machine's eyes change their cells as they flicker: {breathing:?}"
    );
    assert_eq!(
        breathing[0].1,
        palette().heat(EMBER_HEAT),
        "in the opening's flame colour while the machine works"
    );
    assert!(
        breathing.iter().any(|(_, _, glow)| glow != &breathing[0].2),
        "and so does the glow of the rule beside it: {breathing:?}"
    );
}

#[test]
fn a_decision_counts_its_time_while_the_eyes_stand_still() {
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    event(&mut s, approval());
    for (ms, counter) in [(0, "0s"), (3_040, "3s"), (65_000, "1m05s")] {
        at(&mut s, ms);
        let rule = rule(&s);
        assert!(
            rule.text
                .starts_with(&format!("▐▐ waiting for your answer {counter} ─")),
            "the elapsed counter is text and still counts at {ms} ms: {:?}",
            rule.text
        );
        assert_eq!(
            rule.styles[0],
            palette().style(Role::Dim),
            "and the eyes are still, narrowed to slits in ash, at {ms} ms"
        );
    }
}

#[test]
fn with_reduced_motion_the_eyes_are_the_same_still_cells_at_every_instant() {
    // RE-PIN(2026-12-12): from `with_reduced_motion_the_held_ember_is_the_one_steady_ember`: one steady state at every
    // instant is what it pinned, and the cells are now the eyes'.
    let mut deciding = state(COLS, Motion::Reduced);
    send(&mut deciding);
    event(&mut deciding, approval());
    let mut waiting = state(COLS, Motion::Reduced);
    send(&mut waiting);
    event(
        &mut waiting,
        UiEvent::Wait {
            kind: WaitKind::FirstToken,
            since: Mono(0),
        },
    );
    for tick in [0, 3, 4, 9] {
        at(&mut deciding, tick * TICK_MS);
        assert_eq!(
            eyes_of(&deciding),
            ("▐▐".to_owned(), palette().style(Role::Dim)),
            "reduced motion: the eyes narrowed to slits at every instant while the person decides (tick {tick})"
        );
        at(&mut waiting, tick * TICK_MS);
        assert_eq!(
            eyes_of(&waiting),
            ("▗╺".to_owned(), palette().heat(EMBER_HEAT)),
            "reduced motion: the wink's last frame at every instant while the machine works (tick {tick})"
        );
    }
}

#[test]
fn a_turn_that_ended_well_is_shown_done_in_place_and_then_says_how_long_it_took() {
    // RE-PIN(2026-12-12): from `a_turn_that_ended_well_cools_its_ember_in_place_and_says_how_long_it_took`. The four
    // cooling frames of the ember are gone with it: for the same four ticks Gleed's eyes are shut and still, and then
    // the words take the cells, as they took the ember's cell. What it pinned holds: the clock runs for those ticks and
    // stops, the words come after them and stay, and are not there before.
    let mut s = turn_of_14s(Motion::Full, Stop::Done);
    let mut seen = Vec::new();
    for tick in 0..COOL_TICKS {
        at(&mut s, 14_000 + tick * TICK_MS);
        assert_eq!(
            s.tick_interval(),
            Some(TICK_MS),
            "the clock runs while the rule waits out its ticks (tick {tick})"
        );
        let rule = rule(&s);
        assert_eq!(
            rule.text,
            ruled("╺╺", COLS),
            "tick {tick}: the eyes, shut, then the rule"
        );
        assert_eq!(
            rule.styles[0],
            palette().style(Role::Dim),
            "tick {tick}: in ash, no heat claimed for a turn that is over"
        );
        seen.push(rule.text);
    }
    at(&mut s, 14_000 + 4 * TICK_MS);
    let settled = rule(&s);
    assert_eq!(
        settled.text,
        ruled("done in 14s", COLS),
        "after 4 ticks the words take the eyes' cells"
    );
    assert_eq!(
        settled.styles[0],
        palette().style(Role::Dim),
        "in the ash role"
    );
    assert_eq!(
        s.tick_interval(),
        None,
        "an idle UI needs no clock once the ticks are over"
    );
    at(&mut s, 60_000);
    assert_eq!(
        rule(&s).text,
        settled.text,
        "and the words stay until something else ends them"
    );
    assert!(
        seen.iter().all(|text| !text.contains("done in")),
        "the words are not there while the eyes are shown: {seen:?}"
    );
}

fn turn_of(ms: u64, motion: Motion) -> State {
    let mut s = state(COLS, motion);
    send(&mut s);
    at(&mut s, ms);
    ended(&mut s, Stop::Done);
    s
}

#[test]
fn a_turn_of_under_a_second_says_nothing_and_one_of_a_second_says_it() {
    for (ms, words) in [
        (999, ruled_of_nothing()),
        (1_000, ruled("done in 1s", COLS)),
    ] {
        let mut s = turn_of(ms, Motion::Full);
        for tick in 0..COOL_TICKS {
            at(&mut s, ms + tick * TICK_MS);
            assert_eq!(
                rule(&s).text,
                ruled("╺╺", COLS),
                "{ms} ms, tick {tick}: the eyes show the turn done whatever the turn took"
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
            "{ms} ms with reduced motion: at once, no eyes before the words"
        );
    }
}

#[test]
fn the_words_and_the_counter_never_disagree() {
    let mut s = state(COLS, Motion::Full);
    send(&mut s);
    at(&mut s, 14_000);
    assert_eq!(
        eyes_of(&s).0,
        "▗╺",
        "the frame of the wink the derivation names"
    );
    assert!(
        rule(&s)
            .text
            .starts_with(&format!("{} working (14s) ─", eyes_of(&s).0)),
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
    assert_eq!(
        rule(&s).text,
        ruled("▗▗ 5s", COLS),
        "the cursor has the ember; the rule has Gleed's eyes, open and still, and the clock: {:?}",
        rule(&s).text
    );
    assert_eq!(
        rule(&s).styles.first(),
        Some(&palette().style(Role::Dim)),
        "in ash: nothing moves here"
    );
    ended(&mut s, Stop::Done);
    assert_eq!(
        rule(&s).text,
        ruled("╺╺", COLS),
        "the eyes show the turn done at the rule's left end whichever row had the ember"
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
        "and no clock to run for it: nothing moved"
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
                    "{what} ({motion:?}), tick {tick}: no eyes show and no words are said"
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
            "a refused turn, tick {tick}: no eyes show and no words are said"
        );
    }
}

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

fn working(began: u64, now: u64) -> String {
    ruled(
        &format!(
            "{} working ({}s)",
            Eyes::Working.text(Mono(now), Motion::Full),
            (now - began) / 1000
        ),
        COLS,
    )
}

#[test]
fn a_turn_that_starts_while_the_ember_cools_ends_the_cooling_in_either_order() {
    let mut start_then_tick = turn_of_14s(Motion::Full, Stop::Done);
    send(&mut start_then_tick);
    at(&mut start_then_tick, 14_000 + TICK_MS);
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
            "{order}: the running turn's words, and no eyes or `done in`"
        );
        assert_eq!(
            s.tick_interval(),
            Some(TICK_MS),
            "{order}: a running turn animates"
        );
    }
    for s in [&mut start_then_tick, &mut tick_then_start] {
        at(s, 20_000);
        ended(s, Stop::Done);
        let end = rule(s).text;
        assert_eq!(end, ruled("╺╺", COLS), "the new end shows it done afresh");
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
            !text.contains("done in") && !text.starts_with("╺╺"),
            "and neither the ticks before the words nor the words (cooled first: {cooled_first}): {text:?}"
        );
        assert_eq!(
            s.tick_interval(),
            None,
            "nothing moves while the person edits (cooled first: {cooled_first})"
        );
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
        "the overlay closed: the ticks before the words run their clock"
    );
    at(&mut s, 14_000 + TICK_MS);
    assert_eq!(
        rule(&s).text,
        ruled("╺╺", COLS),
        "the eyes show it done from the turn's end, still"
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

fn hint_row(state: &State, width: u16, offer: Option<&Offer>) -> String {
    let mut buf = Buffer::new(width, 1);
    let row = match offer {
        Some(offer) => row_of_forms(
            state,
            width,
            completion_forms(offer, state.composer.text(), state.palette),
        ),
        None => hint_of(state, width, false),
    };
    row.draw(&mut buf, 0);
    buf.row_text(0)
}

fn status_in(state: &State, row: &str) -> String {
    gauge_forms(state)
        .iter()
        .map(Line::plain)
        .filter(|text| row.trim_end().ends_with(text.as_str()))
        .max_by_key(String::len)
        .unwrap_or_default()
}

#[test]
fn the_completion_row_never_costs_the_status_line_any_of_its_text() {
    let mut s = state(100, Motion::Full);
    s.model = Some("qwen3.8-27b q4".to_owned());
    s.context = Some((Tokens(44_000), Some(Tokens(131_072))));
    let full = gauge_forms(&s)[0].plain();
    assert_eq!(
        full, "qwen3.8-27b q4 · 44k/131k ctx (33%)",
        "the status line the test reads"
    );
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

fn meter_forms(used: u64, window: Option<u64>) -> Vec<String> {
    let mut s = state(100, Motion::Full);
    s.context = Some((Tokens(used), window.map(Tokens)));
    gauge_forms(&s).iter().map(Line::plain).collect()
}

#[test]
fn the_meter_reads_the_count_the_window_and_the_share_at_four_sizes() {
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
    let forms: Vec<String> = gauge_forms(&s).iter().map(Line::plain).collect();
    assert_eq!(
        forms,
        ["qwen3.8-27b q4"],
        "the model alone, no meter made up"
    );
}

#[test]
fn the_meter_never_costs_the_model_name() {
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

fn eyes_of(s: &State) -> (String, Style) {
    let rule = rule(s);
    (
        rule.text.chars().take(2).collect(),
        rule.styles.first().copied().unwrap_or_default(),
    )
}

fn status_row(s: &State) -> String {
    let mut buf = Buffer::new(1, 1);
    let frame = view(s, &mut buf);
    let rows: Vec<String> = (0..frame.rows).map(|y| buf.row_text(y)).collect();
    let composer = rows
        .iter()
        .position(|row| row.starts_with('›'))
        .unwrap_or_else(|| panic!("the frame has a composer: {rows:?}"));
    rows.get(composer.saturating_sub(1))
        .cloned()
        .unwrap_or_default()
}

fn working_at(ms: u64, motion: Motion) -> State {
    let mut s = state(COLS, motion);
    send(&mut s);
    at(&mut s, ms);
    s
}

fn bare(width: u16) -> String {
    "─".repeat(usize::from(width))
}

fn row_of(head: &str, dashes: usize, tail: &str) -> String {
    format!("{head}{}{tail}", "─".repeat(dashes))
}

#[test]
fn while_the_machine_works_or_waits_on_something_named_the_eyes_wink_and_the_words_follow_a_space()
{
    let ember = palette().heat(EMBER_HEAT);
    let ash = palette().style(Role::Dim);
    let open = "▗▗".to_owned();

    for (tick, cells) in [
        (0, "▗▗"),
        (3, "▗▗"),
        (4, "╺▗"),
        (7, "╺▗"),
        (8, "▗▗"),
        (12, "▗╺"),
        (16, "▗▗"),
    ] {
        let s = working_at(tick * TICK_MS, Motion::Full);
        assert_eq!(
            eyes_of(&s),
            (cells.to_owned(), ember),
            "tick {tick}: the flicker's frame, in the flame colour"
        );
        assert_eq!(
            rule(&s).text,
            ruled(
                &format!("{cells} working ({}s)", tick * TICK_MS / 1000),
                COLS
            ),
            "tick {tick}: the eyes, a space, then the words"
        );
    }
    for (what, alive) in [
        (
            "the answer streams",
            UiEvent::TextDelta {
                text: "The parser fails on the empty input case.".to_owned(),
            },
        ),
        (
            "the model thinks",
            UiEvent::ReasoningDelta {
                text: "Look at the failing test first.".to_owned(),
            },
        ),
        (
            "a tool runs",
            UiEvent::ToolStarted {
                id: 1,
                name: "shell".to_owned(),
                command: Some("cargo test parser".to_owned()),
            },
        ),
    ] {
        let mut s = working_at(0, Motion::Full);
        event(&mut s, alive);
        assert_eq!(
            eyes_of(&s),
            (open.clone(), ash),
            "{what}: the eyes are open, still, in ash"
        );
        assert_eq!(
            rule(&s).text,
            ruled("▗▗ 0s", COLS),
            "{what}: a quiet clock in its column, no word and no second ember: {:?}",
            rule(&s).text
        );
    }
    let mut waiting = working_at(0, Motion::Full);
    event(
        &mut waiting,
        UiEvent::Wait {
            kind: WaitKind::FirstToken,
            since: Mono(0),
        },
    );
    assert_eq!(
        eyes_of(&waiting),
        (open, ember),
        "a machine wait: the eyes wink, in the flame colour"
    );
    assert!(
        rule(&waiting)
            .text
            .starts_with("▗▗ waiting: first token (0s) ─"),
        "the wait's words after the eyes and a space: {:?}",
        rule(&waiting).text
    );
    at(&mut waiting, 4 * TICK_MS);
    assert_eq!(
        eyes_of(&waiting).0,
        "╺▗",
        "a machine wait: the next frame four ticks on"
    );
}

#[test]
fn the_composers_bang_and_command_chips_keep_their_colour_and_weight_and_have_no_background() {
    let pal = palette();
    let row = |text: &str| {
        composer_row_line(
            text,
            VisualRow {
                start: 0,
                end: text.len(),
                ends_line: true,
            },
            pal,
        )
    };
    let bang = row("!ls -la");
    let chip = &bang.spans()[0];
    assert_eq!(chip.text(), "!", "the bang is its own span");
    assert_eq!(
        chip.style(),
        pal.style(Role::Warn).bold(),
        "the bang keeps its warm colour and weight"
    );
    let command = row("/inspect now");
    let chip = &command.spans()[0];
    assert_eq!(chip.text(), "/inspect", "the command word is its own span");
    assert_eq!(
        chip.style(),
        pal.style(Role::Accent).bold(),
        "the command keeps its accent colour and weight"
    );
    for line in [&bang, &command] {
        assert!(
            line.spans()
                .iter()
                .all(|span| span.style().bg == Color::Default),
            "no cell of the typed line has a background: {line:?}"
        );
    }
}

#[test]
fn the_eyes_and_the_clock_beside_them_stand_one_space_apart_and_neither_has_a_tint() {
    let thinks = UiEvent::ReasoningDelta {
        text: "Look at the failing test first.".to_owned(),
    };
    let waits = UiEvent::Wait {
        kind: WaitKind::FirstToken,
        since: Mono(0),
    };
    let mut cases = Vec::new();
    for (what, alive) in [
        ("working, the word shown", None),
        ("working, another row has the ember", Some(thinks)),
        ("a machine wait", Some(waits)),
        ("a decision", Some(approval())),
    ] {
        let mut s = working_at(6_400, Motion::Full);
        if let Some(alive) = alive {
            event(&mut s, alive);
        }
        cases.push((what, s));
    }
    for (what, s) in &cases {
        let rule = rule(s);
        let cells: Vec<char> = rule.text.chars().collect();
        assert!(
            cells.first().is_some_and(|c| !c.is_whitespace())
                && cells.get(1).is_some_and(|c| !c.is_whitespace()),
            "{what}: the eyes are the first two cells: {:?}",
            rule.text
        );
        assert_eq!(
            cells.get(2),
            Some(&' '),
            "{what}: one space after the eyes: {:?}",
            rule.text
        );
        assert!(
            cells.get(3).is_some_and(|c| !c.is_whitespace()),
            "{what}: and only one: the clock or the words start at the fourth cell: {:?}",
            rule.text
        );
        let left_end = cells.iter().position(|c| *c == '─').unwrap_or(0);
        for (x, style) in rule.styles.iter().take(left_end).enumerate() {
            assert_eq!(
                style.bg,
                Color::Default,
                "{what}: cell {x} of the left end (`{}`) has no background",
                cells.get(x).copied().unwrap_or(' ')
            );
        }
    }
}

#[test]
fn a_card_a_stop_and_a_finished_turn_hold_the_eyes_and_a_bare_rule_has_none() {
    let ash = palette().style(Role::Dim);
    let slits = "▐▐".to_owned();
    let shut = "╺╺".to_owned();

    let mut deciding = working_at(0, Motion::Full);
    event(&mut deciding, approval());
    assert_eq!(
        eyes_of(&deciding),
        (slits, ash),
        "a card waits for the person: the eyes are narrowed to slits, still, in ash"
    );
    assert!(
        rule(&deciding)
            .text
            .starts_with("▐▐ waiting for your answer 0s ─"),
        "the decision's words after the eyes and a space: {:?}",
        rule(&deciding).text
    );
    let mut stopping = working_at(0, Motion::Full);
    reduce(&mut stopping, Msg::Key(Key::plain(KeyCode::Esc)));
    assert_eq!(
        eyes_of(&stopping),
        (shut.clone(), ash),
        "a stop on its way: the eyes are shut, still, in ash"
    );
    assert_eq!(
        rule(&stopping).text,
        ruled("╺╺ stopping… (0s)", COLS),
        "the stop's word after the eyes and a space: {:?}",
        rule(&stopping).text
    );
    let cooling = turn_of_14s(Motion::Full, Stop::Done);
    assert_eq!(
        eyes_of(&cooling),
        (shut, ash),
        "a turn that ended well: the eyes are shut, still, in ash"
    );
    let mut done = cooling;
    at(&mut done, 14_000 + 4 * TICK_MS);
    assert_eq!(
        eyes_of(&done).0,
        "do",
        "its words take the cells: {:?}",
        rule(&done).text
    );
    let idle = state(COLS, Motion::Full);
    assert_eq!(rule(&idle).text, ruled_of_nothing(), "idle: the rule alone");
    let mut refused = working_at(0, Motion::Full);
    event(
        &mut refused,
        UiEvent::Refusal {
            reason: "context_full".to_owned(),
            next_step: "compact".to_owned(),
        },
    );
    assert_eq!(
        rule(&refused).text,
        ruled_of_nothing(),
        "a turn that was refused: the refusal is in the transcript, and the rule is bare again"
    );
}

#[test]
fn from_forty_one_columns_the_rule_has_the_eyes_and_below_it_the_words_take_their_cells() {
    fn pair(build: impl Fn(&mut State)) -> (String, String) {
        let mut wide = state(EYES_COLS, Motion::Full);
        build(&mut wide);
        let mut narrow = state(EYES_COLS - 1, Motion::Full);
        build(&mut narrow);
        (status_row(&wide), status_row(&narrow))
    }
    let strip = |wide: &str| {
        let mut row: String = wide.chars().skip(3).collect();
        row.push_str("──");
        row
    };
    let (wide, narrow) = pair(|s| {
        send(s);
    });
    assert_eq!(wide, row_of("▗▗ working (0s) ", 25, ""), "41 columns");
    assert_eq!(
        narrow,
        strip(&wide),
        "working: the words start at the first cell"
    );
    let (wide, narrow) = pair(|s| {
        send(s);
        event(
            s,
            UiEvent::Wait {
                kind: WaitKind::FirstToken,
                since: Mono(0),
            },
        );
    });
    assert!(
        wide.starts_with("▗▗ waiting: first token (0s) ─"),
        "{wide:?}"
    );
    assert_eq!(narrow, strip(&wide), "a wait");
    let (wide, narrow) = pair(|s| {
        send(s);
        event(s, approval());
    });
    assert!(
        wide.starts_with("▐▐ waiting for your answer 0s ─"),
        "{wide:?}"
    );
    assert_eq!(narrow, strip(&wide), "a decision");
    let (wide, narrow) = pair(|s| {
        send(s);
        reduce(s, Msg::Key(Key::plain(KeyCode::Esc)));
    });
    assert!(wide.starts_with("╺╺ stopping… (0s) ─"), "{wide:?}");
    assert_eq!(narrow, strip(&wide), "a stop");
    let (wide, narrow) = pair(|s| {
        send(s);
        event(
            s,
            UiEvent::TextDelta {
                text: "Streaming.".to_owned(),
            },
        );
    });
    assert!(wide.starts_with("▗▗ 0s ─"), "{wide:?}");
    assert_eq!(narrow, strip(&wide), "a quiet clock");
    let done = |cols: u16| {
        let mut s = state(cols, Motion::Full);
        send(&mut s);
        at(&mut s, 14_000);
        ended(&mut s, Stop::Done);
        s
    };
    assert_eq!(
        status_row(&done(EYES_COLS)),
        row_of("╺╺ ", 38, ""),
        "the ticks before the words show the turn done"
    );
    assert_eq!(
        status_row(&done(EYES_COLS - 1)),
        bare(EYES_COLS - 1),
        "and below 41 columns are a bare rule"
    );
    let mut wide = done(EYES_COLS);
    let mut narrow = done(EYES_COLS - 1);
    at(&mut wide, 14_000 + 4 * TICK_MS);
    at(&mut narrow, 14_000 + 4 * TICK_MS);
    assert_eq!(
        (status_row(&wide), status_row(&narrow)),
        (
            ruled("done in 14s", EYES_COLS),
            ruled("done in 14s", EYES_COLS - 1)
        ),
        "the eyes never moved the words: the same at both widths once they come"
    );
    for width in 1..EYES_COLS {
        for (what, stopping) in [("working", false), ("stopping", true)] {
            let mut s = state(width, Motion::Full);
            send(&mut s);
            if stopping {
                reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
            }
            let row = status_row(&s);
            assert!(
                !row.starts_with('▗') && !row.starts_with('▐') && !row.starts_with('╺'),
                "width {width}, {what}: no eyes below 41 columns: {row:?}"
            );
        }
    }
}

#[test]
fn a_turn_that_measured_its_speed_shows_the_eyes_for_the_cooling_and_then_the_words_the_rule_gives_it()
 {
    let figures = Figures {
        decode: Some(DecodeRate {
            milli: 142_300,
            source: RateSource::Clock,
            sample: false,
        }),
        prompt_milli: Some(2_113_000),
        prompt_sample: false,
        first_token_ms: Some(412),
    };
    let turn = |cols: u16, motion: Motion| {
        let mut s = state(cols, motion);
        send(&mut s);
        event(&mut s, UiEvent::Speed { figures });
        at(&mut s, 17_000);
        ended(&mut s, Stop::Done);
        s
    };
    for cols in [EYES_COLS, 60, 80, 100] {
        let mut cooling = turn(cols, Motion::Full);
        at(&mut cooling, 17_000 + (COOL_TICKS - 1) * TICK_MS);
        assert_eq!(
            status_row(&cooling),
            row_of("╺╺ ", usize::from(cols) - 3, ""),
            "{cols} columns: the eyes, and the speed not yet said"
        );
    }
    let mut says = Vec::new();
    for cols in [GLEED_COLS, EYES_COLS, 59, 60, 80, 100] {
        let mut cooled = turn(cols, Motion::Full);
        at(&mut cooled, 17_000 + COOL_TICKS * TICK_MS);
        let row = status_row(&cooled);
        assert_eq!(
            row,
            status_row(&turn(cols, Motion::Reduced)),
            "{cols} columns: the words are the same once the cooling is over"
        );
        says.push((cols, row));
    }
    let full = "done in 17s · ~142 tok/s · pp 2.1k tok/s";
    for (cols, wanted) in [
        (GLEED_COLS, "done in 17s"),
        (EYES_COLS, "done in 17s"),
        (59, "done in 17s"),
        (60, "done in 17s · ~142 tok/s · pp 2.1k tok/s"),
        (80, full),
        (100, full),
    ] {
        let row = says
            .iter()
            .find(|(at, _)| *at == cols)
            .map_or("", |(_, row)| row.as_str());
        assert!(
            row.starts_with(wanted) && row[wanted.len()..].chars().all(|c| c == ' ' || c == '─'),
            "{cols} columns: {row:?}"
        );
    }
}

fn on_a_tree(cols: u16, mode: Option<ApprovalMode>) -> State {
    let mut s = short_state(cols);
    let mut tree = tree_with_a_prompt();
    let mut aside = tree.nodes[1].clone();
    aside.id = NodeId(3);
    tree.nodes.push(aside);
    if let Some(mode) = mode {
        event(
            &mut s,
            UiEvent::ModeIs {
                mode,
                all_allowed: true,
            },
        );
    }
    event(&mut s, UiEvent::TreeChanged { tree });
    send(&mut s);
    s
}

#[test]
fn a_narrow_row_drops_its_parts_in_order_by_its_width_alone() {
    fn with_mode(cols: u16) -> State {
        let mut s = short_state(cols);
        event(
            &mut s,
            UiEvent::ModeIs {
                mode: ApprovalMode::Edits,
                all_allowed: true,
            },
        );
        send(&mut s);
        s
    }
    for (cols, room) in [
        (u16::MAX, Room::Whole),
        (41, Room::Whole),
        (40, Room::Words),
        (30, Room::Words),
        (29, Room::State),
        (0, Room::State),
    ] {
        assert_eq!(Room::at(cols), room, "{cols} columns");
    }
    assert!(Room::Whole.crumb(), "room for the breadcrumb from 41");
    assert!(Room::Words.crumb(), "and to 30");
    assert!(!Room::State.crumb(), "and none below 30");
    assert_eq!(
        status_row(&with_mode(41)),
        row_of("▗▗ working (0s) ", 12, " mode edits ─"),
        "41 columns"
    );
    assert_eq!(
        status_row(&with_mode(80)),
        row_of("▗▗ working (0s) ", 51, " mode edits ─"),
        "80 columns"
    );
    assert_eq!(
        status_row(&with_mode(40)),
        row_of("working (0s) ", 14, " mode edits ─"),
        "40 columns"
    );
    assert_eq!(
        status_row(&with_mode(39)),
        row_of("working (0s) ", 18, " edits ─"),
        "39 columns"
    );
    assert_eq!(
        status_row(&with_mode(22)),
        "working (0s) ─ edits ─",
        "22 columns: the last width where the words are whole beside the mode's word"
    );
    for (cols, cut) in [
        (21, "working (0…"),
        (20, "working (…"),
        (19, "working …"),
        (18, "working…"),
        (12, "w…"),
        (11, "…"),
    ] {
        assert_eq!(
            status_row(&with_mode(cols)),
            format!("{cut} ─ edits ─"),
            "{cols} columns: the words cut, the mode's word whole"
        );
    }
    assert_eq!(status_row(&with_mode(10)), "── edits ─", "10 columns");
    assert_eq!(status_row(&with_mode(9)), "─ edits ─", "9 columns");
    assert_eq!(status_row(&with_mode(8)), bare(8), "8 columns");
    assert_eq!(status_row(&with_mode(1)), bare(1), "one column");
}

#[test]
fn the_breadcrumb_comes_and_goes_by_width_beside_the_eyes_and_the_modes_word() {
    assert_eq!(
        status_row(&on_a_tree(41, None)),
        "▗▗ working (0s) ──── start › fix parser ─",
        "41 columns, no mode: the eyes, and the whole path in the 20 cells the rule leaves (at most half the row)"
    );
    assert_eq!(
        status_row(&on_a_tree(40, None)),
        "working (0s) ────── start › fix parser ─",
        "40 columns, no mode"
    );
    assert_eq!(
        status_row(&on_a_tree(39, None)),
        "working (0s) ───── start › fix parser ─",
        "39 columns, no mode"
    );
    assert_eq!(
        status_row(&on_a_tree(30, None)),
        "working (0s) ──── fix parser ─",
        "30 columns, no mode: half the row is 15 cells, and the 13 the rule leaves hold the active turn alone"
    );
    assert_eq!(
        status_row(&on_a_tree(29, None)),
        row_of("working (0s) ", 16, ""),
        "29 columns, no mode: no breadcrumb below 30, though the room would hold the active turn"
    );
    assert_eq!(
        status_row(&on_a_tree(80, Some(ApprovalMode::Edits))),
        row_of("▗▗ working (0s) ", 30, " start › fix parser · mode edits ─",),
        "80 columns: everything"
    );
    assert_eq!(
        status_row(&on_a_tree(41, Some(ApprovalMode::Edits))),
        "▗▗ working (0s) ───── fix… · mode edits ─",
        "41 columns: the eyes, and eight cells for the path cut at a word boundary"
    );
    assert_eq!(
        status_row(&on_a_tree(40, Some(ApprovalMode::Edits))),
        "working (0s) ─ fix parser · mode edits ─",
        "40 columns: no eyes, and ten cells for the path"
    );
    assert_eq!(
        status_row(&on_a_tree(39, Some(ApprovalMode::Edits))),
        "working (0s) ─ … › fix parser · edits ─",
        "39 columns: no eyes, and fourteen cells hold the path from an elision"
    );
    assert_eq!(
        status_row(&on_a_tree(30, Some(ApprovalMode::Edits))),
        row_of("working (0s) ", 9, " edits ─"),
        "30 columns: no room for the path beside the mode's word"
    );
}

#[test]
fn on_a_row_that_draws_the_eyes_they_are_whole_at_every_width() {
    let sandboxes = [
        None,
        Some(SandboxShown::Unconfined {
            reason: "sandbox_kernel_too_old".to_owned(),
        }),
        Some(SandboxShown::Refused {
            reason: "sandbox_nested".to_owned(),
        }),
    ];
    let mut checked = 0;
    for cols in EYES_COLS..=100 {
        for mode in ApprovalMode::MODES {
            for sandbox in &sandboxes {
                for waiting in [false, true] {
                    let mut s = state(cols, Motion::Full);
                    event(
                        &mut s,
                        UiEvent::ModeIs {
                            mode,
                            all_allowed: true,
                        },
                    );
                    if let Some(shown) = sandbox {
                        event(
                            &mut s,
                            UiEvent::SandboxIs {
                                shown: shown.clone(),
                            },
                        );
                    }
                    event(
                        &mut s,
                        UiEvent::TreeChanged {
                            tree: tree_with_a_prompt(),
                        },
                    );
                    send(&mut s);
                    if waiting {
                        event(
                            &mut s,
                            UiEvent::Wait {
                                kind: WaitKind::Engine {
                                    reread: Tokens(14_000),
                                },
                                since: Mono(0),
                            },
                        );
                    }
                    let row = status_row(&s);
                    assert!(
                        row.starts_with("▗▗ "),
                        "{cols} columns, {mode:?}, sandbox {}, waiting {waiting}: the eyes and their space are whole at the rule's left: {row:?}",
                        sandbox.is_some()
                    );
                    assert!(
                        row.chars().count() <= usize::from(cols),
                        "{cols} columns, {mode:?}, waiting {waiting}: the rule fits: {row:?}"
                    );
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(
        checked,
        60 * 4 * 3 * 2,
        "every width, mode, sandbox state and wait was read"
    );
}

#[test]
fn the_opening_s_rule_by_width_is_one_for_gleed_and_the_served_pieces_go_from_the_right() {
    for (cols, form) in [
        (0, Opening::Header),
        (39, Opening::Header),
        (40, Opening::Drawing),
        (u16::MAX, Opening::Drawing),
    ] {
        assert_eq!(opening_form(cols), form, "{cols} columns");
    }
    assert_eq!(
        (GLEED_COLS, SPLASH_COLS, EYES_COLS),
        (40, 40, 41),
        "the opening's drawing from 40 columns, the status rule's eyes from 41: at 40 their three cells would leave the breadcrumb's path seven"
    );
    let served = |held: Held, cols: u16| -> String {
        let rows = opening(cols, held);
        match rows.len() {
            n if n == crate::gleed::ROWS + 2 => rows
                .get(4)
                .map_or_else(String::new, |row| row.chars().skip(10).collect()),
            2 => rows
                .first()
                .and_then(|row| row.strip_prefix("tongs  "))
                .unwrap_or_default()
                .to_owned(),
            n => panic!(
                "{held:?}, {cols} columns: the opening has six rows or two, not {n}: {rows:?}"
            ),
        }
    };
    for held in [Held::Empty, Held::Warm, Held::Cold, Held::Unknown] {
        for cols in 1..=120u16 {
            let rows = opening(cols, held);
            let drawn = rows.len() == crate::gleed::ROWS + 2;
            assert_eq!(
                drawn,
                cols >= GLEED_COLS,
                "{held:?}, {cols} columns: the drawing from 40 and the one-row header below"
            );
            if let Some(last) = rows.last() {
                assert_eq!(
                    last, "",
                    "{held:?}, {cols} columns: a blank row ends the opening"
                );
            }
            for row in &rows {
                assert!(
                    display_width(row) <= cols,
                    "{held:?}, {cols} columns: every row fits: {rows:?}"
                );
            }
        }
        assert_eq!(
            (served(held, 40), served(held, 39)),
            (
                "qwen3.8-27b q4 ∙ bloomery".to_owned(),
                "qwen3.8-27b q4 ∙ bloomery".to_owned()
            ),
            "{held:?}: the drawing goes at 40 columns and no text with it: the header says what the drawing did"
        );
    }
    let all = "qwen3.8-27b q4 ∙ bloomery ∙ ~/src/parser";
    let two = "qwen3.8-27b q4 ∙ bloomery";
    let one = "qwen3.8-27b q4";
    assert_eq!(
        served(Held::Warm, 50),
        all,
        "50 columns: 10 + 14 + 3 + 8 + 3 + 12"
    );
    assert_eq!(served(Held::Warm, 49), two, "49 columns: the folder goes");
    assert_eq!(served(Held::Warm, 40), two);
    assert_eq!(
        served(Held::Warm, 39),
        two,
        "39 columns: the drawing goes, the text as it was"
    );
    assert_eq!(served(Held::Warm, 32), two, "32 columns: 7 + 14 + 3 + 8");
    assert_eq!(served(Held::Warm, 31), one, "31 columns: the engine goes");
    assert_eq!(served(Held::Warm, 21), one, "21 columns: 7 + 14");
    assert_eq!(served(Held::Warm, 20), "", "20 columns: the model goes");
    assert_eq!(
        opening(20, Held::Warm).first().map(String::as_str),
        Some("tongs"),
        "and the wordmark stays"
    );
    assert_eq!(served(Held::Warm, 47), two, "47 columns");
    assert_eq!(
        header("qwen3.8-27b q4", "bloomery", "~/src/parser", 47, palette()).plain(),
        format!("tongs  {all}"),
        "a 47-column header would say all three: 7 + 14 + 3 + 8 + 3 + 12"
    );
}

struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap_or(0) % n.max(1)
    }
}

#[test]
fn whatever_the_rows_and_the_content_the_region_fits_and_draws_the_caret_row_and_the_selected_row()
{
    let mut dice = Dice(41);
    for round in 0..800 {
        let rows = u16::try_from(1 + dice.below(40)).unwrap_or(1);
        let cols = u16::try_from(20 + dice.below(70)).unwrap_or(20);
        let mut s = State::new(Config {
            cols,
            rows,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Full,
            keys: Keys::Disambiguated,
        });
        let mode = ApprovalMode::MODES[dice.below(4)];
        event(
            &mut s,
            UiEvent::ModeIs {
                mode,
                all_allowed: true,
            },
        );
        let menu = dice.below(2) == 1;
        if menu {
            for c in "/mode".chars() {
                reduce(&mut s, Msg::Key(Key::char(c)));
            }
            reduce(&mut s, Msg::Key(Key::plain(KeyCode::Enter)));
        }
        let lines = 1 + dice.below(12);
        let text: String = (1..lines)
            .map(|n| format!("input line {n}\n"))
            .chain(["the last line Z".to_owned()])
            .collect();
        reduce(&mut s, Msg::Paste { text });
        drop(commit(&mut s));
        let mut buf = Buffer::new(cols, rows);
        let frame = view(&s, &mut buf);
        let what = format!("round {round}: {cols}x{rows}, {lines} input lines, menu {menu}");
        assert!(frame.rows <= rows, "{what}: {} rows drawn", frame.rows);
        let (_, caret) = frame
            .cursor
            .unwrap_or_else(|| panic!("{what}: an idle composer has a caret"));
        assert!(caret < frame.rows, "{what}: the caret is inside the region");
        assert!(
            buf.row_text(caret)
                .split("  [")
                .next()
                .is_some_and(|row| row.trim_end().ends_with('Z')),
            "{what}: the caret's row is drawn, its `[N/M]` after it when the input is taller than its rows: {:?}",
            buf.row_text(caret)
        );
        if menu && rows >= 3 {
            let marked = (0..rows).any(|y| buf.row_text(y).contains("▸ "));
            assert!(marked, "{what}: the selected option is drawn");
        }
        if rows >= 3 {
            let rules = (0..frame.rows)
                .filter(|y| buf.row_text(*y).contains("──"))
                .count();
            assert_eq!(rules, 1, "{what}: one status rule");
        }
    }
}

#[test]
fn every_key_of_the_idle_hint_row_has_a_row_in_the_key_card() {
    for keys in [Keys::Legacy, Keys::Disambiguated] {
        let s = State::new(Config {
            cols: COLS,
            rows: 24,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Full,
            keys,
        });
        let card = crate::slash::rows::key_card(keys);
        for (key, word) in hint_pairs(&s).iter() {
            assert!(
                card.iter().any(|(named, _)| named == key),
                "{keys:?}: `{key} {word}` of the idle row has no row in the key card {card:?}"
            );
        }
    }
}

fn job(number: u64, command: &str, end: Option<&str>) -> JobLine {
    JobLine {
        number,
        command: command.to_owned(),
        pid: 41_000 + u32::try_from(number).unwrap_or(0),
        log: format!("logs/shell-{number}.log"),
        kept: false,
        ran_ms: 5_000,
        last: String::new(),
        end: end.map(|words| JobLineEnd {
            words: words.to_owned(),
            failed: false,
        }),
    }
}

fn jobs(s: &mut State, jobs: Vec<JobLine>) {
    event(s, UiEvent::Jobs { jobs });
}

#[test]
fn the_status_rule_counts_the_running_jobs_and_says_nothing_when_none_runs() {
    let mut s = state(COLS, Motion::Full);
    assert!(!rule(&s).text.contains("job"), "no jobs, no count");
    jobs(
        &mut s,
        vec![
            job(2, "make", Some("done · exit 0")),
            job(3, "npm run dev", None),
            job(4, "cargo test", None),
        ],
    );
    let text = rule(&s).text;
    assert!(
        text.trim_end().ends_with("2 jobs ─"),
        "an ended job is not counted: {text}"
    );
    jobs(&mut s, vec![job(3, "npm run dev", None)]);
    assert!(rule(&s).text.trim_end().ends_with("1 job ─"));
    jobs(&mut s, vec![job(3, "npm run dev", Some("stopped"))]);
    assert!(
        !rule(&s).text.contains("job"),
        "the count leaves with the last running job: {}",
        rule(&s).text
    );
    let mut narrow = state(16, Motion::Full);
    jobs(&mut narrow, vec![job(3, "npm run dev", None)]);
    assert!(
        rule(&narrow).text.contains("1 job"),
        "a narrow rule still counts: {}",
        rule(&narrow).text
    );
    let mut tiny = state(8, Motion::Full);
    jobs(&mut tiny, vec![job(3, "npm run dev", None)]);
    assert!(
        !rule(&tiny).text.contains("job"),
        "a rule with no room drops the count whole: {}",
        rule(&tiny).text
    );
}

fn frame_rows(s: &State) -> Vec<String> {
    let mut buf = Buffer::new(1, 1);
    let frame = view(s, &mut buf);
    (0..frame.rows).map(|y| buf.row_text(y)).collect()
}

fn job_rows(s: &State) -> Vec<String> {
    frame_rows(s)
        .into_iter()
        .filter(|row| row.starts_with("  ● [") || row.trim_start().starts_with("… "))
        .map(|row| row.trim_end().to_owned())
        .collect()
}

fn listening(number: u64, command: &str) -> JobLine {
    JobLine {
        last: "Listening on http://localhost:5173".to_owned(),
        ..job(number, command, None)
    }
}

#[test]
fn a_running_job_is_a_row_above_the_rule_with_its_command_clock_and_last_line() {
    let mut s = state(COLS, Motion::Full);
    at(&mut s, 60_000);
    jobs(
        &mut s,
        vec![
            listening(3, "npm run dev\nsecond line"),
            job(2, "make", Some("done · exit 0")),
        ],
    );
    assert_eq!(
        job_rows(&s),
        ["  ● [3] npm run dev · 5s · Listening on http://localhost:5173"],
        "one row a running job, its command's first line, its time and the last line it printed; an ended job has none"
    );
    let rows = frame_rows(&s);
    let at_row = rows.iter().position(|row| row.starts_with("  ● [3]"));
    let rule = rows.iter().rposition(|row| row.contains("───"));
    assert_eq!(
        at_row.map(|row| row + 1),
        rule,
        "the row stands right above the rule: {rows:?}"
    );
    at(&mut s, 125_000);
    assert_eq!(
        job_rows(&s),
        ["  ● [3] npm run dev · 1m10s · Listening on http://localhost:5173"],
        "its clock runs on the screen's own time"
    );
}

#[test]
fn job_rows_give_up_the_last_line_then_the_command_as_the_width_shrinks_and_leave_a_short_screen() {
    let rows_at = |cols: u16, rows: u16| {
        let mut s = State::new(Config {
            cols,
            rows,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Full,
            keys: Keys::Disambiguated,
        });
        at(&mut s, 60_000);
        jobs(&mut s, vec![listening(3, "npm run dev")]);
        job_rows(&s)
    };
    assert_eq!(rows_at(31, 24), ["  ● [3] npm run dev · 5s · Lis…"]);
    assert_eq!(rows_at(30, 24), ["  ● [3] npm run dev · 5s"]);
    assert_eq!(rows_at(20, 24), ["  ● [3] npm… · 5s"], "cut at a word");
    assert_eq!(rows_at(14, 24), ["  ● [3] 5s"], "the number and the clock");
    assert_eq!(rows_at(9, 24), ["  ● [3] …"], "and what fits of them");
    assert!(
        rows_at(COLS, 6).is_empty(),
        "a short screen keeps its rows for the conversation"
    );
}

#[test]
fn past_three_running_jobs_the_last_row_counts_the_rest_and_show_jobs_false_hides_the_rows_not_the_count()
 {
    let mut s = state(COLS, Motion::Full);
    at(&mut s, 60_000);
    jobs(
        &mut s,
        (1..=5)
            .map(|n| job(n, &format!("server {n}"), None))
            .collect(),
    );
    assert_eq!(
        job_rows(&s),
        [
            "  ● [1] server 1 · 5s",
            "  ● [2] server 2 · 5s",
            "  … 3 more · /jobs"
        ]
    );
    let hidden = crate::show::Show::default()
        .set(crate::show::ShowKey::Jobs, "false")
        .unwrap_or_default();
    event(&mut s, UiEvent::ShowIs { show: hidden });
    assert!(job_rows(&s).is_empty(), "show.jobs = false draws no rows");
    assert!(
        rule(&s).text.contains("5 jobs"),
        "and the rule still counts them: {}",
        rule(&s).text
    );
}

#[test]
fn an_idle_chat_with_a_running_job_wakes_on_the_second_and_its_mark_moves_only_with_a_turn() {
    for motion in [Motion::Full, Motion::Reduced] {
        let mut s = state(COLS, motion);
        at(&mut s, 60_000);
        assert_eq!(
            s.tick_interval(),
            None,
            "{motion:?}: nothing runs, no clock"
        );
        jobs(&mut s, vec![job(3, "npm run dev", None)]);
        at(&mut s, 60_400);
        assert_eq!(
            s.tick_interval(),
            Some(600),
            "{motion:?}: an idle chat wakes when the job's clock turns its second, not at the ember's pace"
        );
        assert!(job_rows(&s).iter().all(|row| row.starts_with("  ● [3]")));
    }
    let mut s = state(COLS, Motion::Full);
    at(&mut s, 60_000);
    jobs(&mut s, vec![job(3, "npm run dev", None)]);
    send(&mut s);
    let marks: Vec<String> = (0..6)
        .map(|tick| {
            at(&mut s, 60_000 + tick * TICK_MS);
            frame_rows(&s)
                .into_iter()
                .find(|row| row.contains("[3] npm run dev"))
                .unwrap_or_default()
        })
        .collect();
    assert!(
        marks.windows(2).any(|pair| pair[0] != pair[1]),
        "while a turn runs the mark is the ember and moves: {marks:?}"
    );
}

#[test]
fn a_job_row_without_colour_says_the_same_words_in_the_terminals_own_style() {
    let mut s = State::new(Config {
        cols: COLS,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::NoColor,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    });
    at(&mut s, 60_000);
    jobs(&mut s, vec![listening(3, "npm run dev")]);
    assert_eq!(
        job_rows(&s),
        ["  ● [3] npm run dev · 5s · Listening on http://localhost:5173"]
    );
    let mut buf = Buffer::new(1, 1);
    let frame = view(&s, &mut buf);
    let y = (0..frame.rows)
        .find(|y| buf.row_text(*y).starts_with("  ● [3]"))
        .unwrap_or_default();
    assert!(
        buf.row(y)
            .iter()
            .all(|cell| cell.style().fg == crate::style::Color::Default),
        "no colour reaches the row"
    );
}

fn keys(s: &mut State, typed: &str) -> Vec<crate::msg::Effect> {
    typed
        .chars()
        .flat_map(|c| reduce(s, Msg::Key(Key::char(c))))
        .collect()
}

fn press(s: &mut State, code: KeyCode) -> Vec<crate::msg::Effect> {
    reduce(s, Msg::Key(Key::plain(code)))
}

fn open_jobs(s: &mut State) {
    keys(s, "/jobs");
    press(s, KeyCode::Enter);
}

fn two_jobs(cols: u16, rows: u16) -> State {
    let mut s = State::new(Config {
        cols,
        rows,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
        keys: Keys::Disambiguated,
    });
    at(&mut s, 100_000);
    let mut kept = job(5, "vite --port 5173", None);
    kept.kept = true;
    jobs(
        &mut s,
        vec![
            JobLine {
                ran_ms: 4_000,
                end: Some(JobLineEnd {
                    words: "failed · exit 1".to_owned(),
                    failed: true,
                }),
                ..job(2, "cargo test", None)
            },
            JobLine {
                ran_ms: 72_000,
                ..job(3, "npm run dev", None)
            },
            kept,
        ],
    );
    s
}

#[test]
fn slash_jobs_opens_a_list_of_every_job_that_arrows_move_in_and_esc_q_and_ctrl_c_close() {
    let mut s = two_jobs(COLS, 24);
    open_jobs(&mut s);
    let rows = frame_rows(&s);
    assert!(
        rows.first()
            .is_some_and(|row| row.starts_with("tongs · jobs")
                && row
                    .trim_end()
                    .ends_with("↑↓ move  enter follow  x stop  esc close")),
        "a title and the keys, as the session list has them: {rows:?}"
    );
    let listed: Vec<&str> = rows
        .iter()
        .skip(2)
        .take(3)
        .map(|row| row.trim_end())
        .collect();
    assert_eq!(
        listed,
        [
            "› [2] failed · exit 1 after 4s · cargo test · logs/shell-2.log",
            "  [3] running 1m12s · npm run dev · logs/shell-3.log",
            "  [5] running 5s · stays · vite --port 5173 · logs/shell-5.log",
        ]
    );
    press(&mut s, KeyCode::Down);
    keys(&mut s, "j");
    keys(&mut s, "j");
    assert!(
        frame_rows(&s).iter().any(|row| row.starts_with("› [5]")),
        "down and j move, and stop at the last"
    );
    keys(&mut s, "k");
    assert!(frame_rows(&s).iter().any(|row| row.starts_with("› [3]")));
    for close in [Key::plain(KeyCode::Esc), Key::char('q'), Key::ctrl('c')] {
        let mut s = two_jobs(COLS, 24);
        open_jobs(&mut s);
        reduce(&mut s, Msg::Key(close));
        assert!(
            !frame_rows(&s)
                .iter()
                .any(|row| row.starts_with("tongs · jobs")),
            "{close:?} closes the list"
        );
    }
}

#[test]
fn x_stops_the_selected_job_only_when_pressed_again_within_the_quit_window_and_says_why_it_cannot()
{
    let mut s = two_jobs(COLS, 24);
    open_jobs(&mut s);
    press(&mut s, KeyCode::Down);
    assert!(keys(&mut s, "x").is_empty(), "the first x stops nothing");
    assert!(
        frame_rows(&s)
            .iter()
            .any(|row| row.trim_end() == "x again to stop [3]"),
        "and says what the second does: {:?}",
        frame_rows(&s)
    );
    at(&mut s, 100_500);
    assert_eq!(
        keys(&mut s, "x"),
        [crate::msg::Effect::Jobs {
            words: "kill 3".to_owned()
        }],
        "the second, within the window, stops it as /jobs kill 3 does"
    );
    keys(&mut s, "x");
    at(&mut s, 102_000);
    assert!(
        keys(&mut s, "x").is_empty(),
        "a second x after the window arms again"
    );
    press(&mut s, KeyCode::Down);
    assert!(
        keys(&mut s, "x").is_empty() && keys(&mut s, "x").is_empty(),
        "a kept job is never stopped from here"
    );
    assert!(
        frame_rows(&s)
            .iter()
            .any(|row| row.trim_end() == "[5] stays after tongs: tongs does not stop it"),
        "and the list says why: {:?}",
        frame_rows(&s)
    );
    press(&mut s, KeyCode::Up);
    press(&mut s, KeyCode::Up);
    assert!(keys(&mut s, "xx").is_empty());
    assert!(
        frame_rows(&s)
            .iter()
            .any(|row| row.trim_end() == "[2] has ended")
    );
}

#[test]
fn enter_follows_the_selected_jobs_log_reading_it_again_each_second_and_esc_goes_back_to_the_list()
{
    let mut s = two_jobs(COLS, 24);
    open_jobs(&mut s);
    press(&mut s, KeyCode::Down);
    assert_eq!(
        press(&mut s, KeyCode::Enter),
        [crate::msg::Effect::JobTail { number: 3 }],
        "Enter asks for the log's end"
    );
    event(
        &mut s,
        UiEvent::JobTail {
            number: 3,
            lines: vec!["ready in 312 ms".to_owned(), "GET / 200".to_owned()],
        },
    );
    let rows = frame_rows(&s);
    assert!(
        rows.first()
            .is_some_and(|row| row.starts_with("tongs · [3] npm run dev")),
        "{rows:?}"
    );
    assert_eq!(
        rows.get(1).map(|row| row.trim_end()),
        Some("ready in 312 ms")
    );
    assert_eq!(rows.get(2).map(|row| row.trim_end()), Some("GET / 200"));
    assert!(
        rows.last()
            .is_some_and(|row| row.trim_end() == "running 1m12s · logs/shell-3.log"),
        "{rows:?}"
    );
    event(
        &mut s,
        UiEvent::JobTail {
            number: 2,
            lines: vec!["not this one".to_owned()],
        },
    );
    assert!(
        !frame_rows(&s)
            .iter()
            .any(|row| row.contains("not this one"))
    );
    assert_eq!(s.tick_interval(), Some(1_000));
    assert!(
        reduce(&mut s, Msg::Tick { at: Mono(100_500) })
            .iter()
            .all(|effect| *effect != crate::msg::Effect::JobTail { number: 3 }),
        "not before the second"
    );
    assert!(
        reduce(&mut s, Msg::Tick { at: Mono(101_000) })
            .contains(&crate::msg::Effect::JobTail { number: 3 }),
        "and again at it"
    );
    press(&mut s, KeyCode::Esc);
    assert!(
        frame_rows(&s)
            .iter()
            .any(|row| row.starts_with("tongs · jobs"))
    );
    press(&mut s, KeyCode::Esc);
    assert!(!frame_rows(&s).iter().any(|row| row.starts_with("tongs ·")));
}

#[test]
fn at_forty_columns_the_job_list_keeps_its_keys_under_the_title_and_a_followed_log_keeps_esc_back()
{
    let mut s = two_jobs(40, 16);
    open_jobs(&mut s);
    let rows = frame_rows(&s);
    assert_eq!(
        rows.first().map(|row| row.trim_end()),
        Some("tongs · jobs"),
        "{rows:?}"
    );
    assert_eq!(
        rows.get(1).map(|row| row.trim_end()),
        Some("  enter follow  x stop  esc close"),
        "the keys that do not fit beside the title take the row under it, and one too many goes whole: {rows:?}"
    );
    assert!(
        rows.get(2)
            .is_some_and(|row| row.starts_with("› [2] failed")),
        "and the list follows them: {rows:?}"
    );
    let followed = |cols| {
        let mut s = State::new(Config {
            cols,
            rows: 16,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Full,
            keys: Keys::Disambiguated,
        });
        at(&mut s, 100_000);
        jobs(
            &mut s,
            vec![job(
                1,
                "for i in $(seq 1 900); do echo build step $i; sleep 2; done",
                None,
            )],
        );
        open_jobs(&mut s);
        press(&mut s, KeyCode::Enter);
        frame_rows(&s)
            .first()
            .map(|row| row.trim_end().to_owned())
            .unwrap_or_default()
    };
    let title = followed(40);
    assert!(
        title.starts_with("tongs · [1] for i in")
            && title.contains('…')
            && title.ends_with("esc back"),
        "a long command gives up its end to the way back: {title:?}"
    );
    assert!(display_width(&title) <= 40, "{title:?}");
    let title = followed(20);
    assert_eq!(
        (title.as_str(), display_width(&title)),
        ("tongs · [1] for i i…", 20),
        "a screen too narrow for the key gives the title the whole row"
    );
}

#[test]
fn the_job_list_fits_a_narrow_short_screen_and_slash_jobs_with_none_asks_the_chat() {
    for (cols, rows) in [(20, 24), (72, 4), (12, 3), (1, 1)] {
        let mut s = two_jobs(cols, rows);
        open_jobs(&mut s);
        let drawn = frame_rows(&s);
        assert!(
            drawn
                .iter()
                .all(|row| display_width(row.trim_end()) <= cols),
            "{cols}x{rows}: {drawn:?}"
        );
        press(&mut s, KeyCode::Enter);
        let drawn = frame_rows(&s);
        assert!(
            drawn
                .iter()
                .all(|row| display_width(row.trim_end()) <= cols),
            "{cols}x{rows} following: {drawn:?}"
        );
    }
    let mut s = state(COLS, Motion::Full);
    keys(&mut s, "/jobs");
    assert_eq!(
        press(&mut s, KeyCode::Enter),
        [crate::msg::Effect::Jobs {
            words: String::new()
        }],
        "with no job to list the chat answers"
    );
}

#[test]
fn while_the_models_shell_call_runs_ctrl_b_asks_to_move_it_and_the_hint_row_says_so() {
    let ctrl_b = |s: &mut State| reduce(s, Msg::Key(Key::ctrl('b')));
    let mut s = working_at(0, Motion::Full);
    assert!(
        ctrl_b(&mut s).is_empty(),
        "no call runs: the key does nothing"
    );
    event(
        &mut s,
        UiEvent::ToolStarted {
            id: 1,
            name: "read".to_owned(),
            command: None,
        },
    );
    assert!(
        ctrl_b(&mut s).is_empty(),
        "a call that is not a command is not moved"
    );
    assert!(
        hint_row(&s, COLS, None)
            .trim_start()
            .starts_with("esc stop  ctrl+t tree"),
        "{:?}",
        hint_row(&s, COLS, None)
    );
    event(
        &mut s,
        UiEvent::ToolStarted {
            id: 2,
            name: "shell".to_owned(),
            command: Some("cargo test".to_owned()),
        },
    );
    assert!(
        hint_row(&s, COLS, None)
            .trim_start()
            .starts_with("esc stop  ctrl+b background"),
        "{:?}",
        hint_row(&s, COLS, None)
    );
    reduce(&mut s, Msg::Key(Key::char('w')));
    assert!(
        ctrl_b(&mut s).is_empty(),
        "with text in the composer the key moves nothing"
    );
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Backspace)));
    assert_eq!(ctrl_b(&mut s), [crate::msg::Effect::Background]);
    event(
        &mut s,
        UiEvent::ToolFinished {
            id: 2,
            outcome: crate::event::ToolOutcome::Done { exit: None },
            took_ms: None,
            images: Vec::new(),
            reason: crate::event::Reason::Unsaid,
            change: None,
            read: None,
        },
    );
    assert!(ctrl_b(&mut s).is_empty(), "the call has returned");
    assert!(
        hint_row(&s, COLS, None)
            .trim_start()
            .starts_with("esc stop  ctrl+t tree"),
        "{:?}",
        hint_row(&s, COLS, None)
    );
    event(
        &mut s,
        UiEvent::ToolStarted {
            id: 3,
            name: "shell".to_owned(),
            command: Some("sleep 9".to_owned()),
        },
    );
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Esc)));
    assert!(
        ctrl_b(&mut s).is_empty(),
        "a run being stopped moves nothing"
    );
}

#[test]
fn an_x_whose_window_passed_is_taken_back_on_the_tick_and_wakes_the_loop_no_more() {
    let mut s = two_jobs(COLS, 24);
    open_jobs(&mut s);
    press(&mut s, KeyCode::Down);
    keys(&mut s, "x");
    let armed = |s: &State| {
        frame_rows(s)
            .iter()
            .any(|row| row.trim_end() == "x again to stop [3]")
    };
    assert!(armed(&s));
    assert_eq!(
        s.tick_interval(),
        Some(1_000),
        "the clock's next second and the window's end are both a second away"
    );
    at(&mut s, 100_999);
    assert!(armed(&s), "within the window it still asks");
    at(&mut s, 101_000);
    assert!(
        !armed(&s),
        "the tick at the window's end takes the question back"
    );
    let wait = s.tick_interval();
    assert!(
        wait.is_some_and(|wait| wait >= 100),
        "nothing left to wait for but the clock's next second: {wait:?}"
    );
    at(&mut s, 101_500);
    assert_eq!(
        keys(&mut s, "x"),
        Vec::<crate::msg::Effect>::new(),
        "an x after it arms again and stops nothing"
    );
}

#[test]
fn a_follow_view_two_rows_high_gives_its_second_row_to_the_logs_last_line() {
    let mut seen = crate::jobs::JobsSeen::default();
    seen.told(vec![job(3, "npm run dev", None)], Mono(60_000));
    let mut view = crate::jobs::JobsView::default();
    let _ = view.key(Key::plain(KeyCode::Enter), &seen, Mono(60_000));
    view.tail(3, vec!["older".to_owned(), "GET / 200".to_owned()]);
    let mut buf = Buffer::new(40, 2);
    view.draw(&seen, Mono(60_000), &mut buf, palette());
    assert!(buf.row_text(0).starts_with("tongs · [3] npm run dev"));
    assert_eq!(
        buf.row_text(1).trim_end(),
        "GET / 200",
        "with no room for the foot the row holds the log"
    );
}

fn tree_with_jobs(width: u16, count: u64) -> State {
    let mut s = on_a_tree(width, Some(ApprovalMode::Edits));
    jobs(
        &mut s,
        (0..count)
            .map(|n| job(3 + n, "npm run dev", None))
            .collect(),
    );
    s
}

#[test]
fn the_jobs_badge_survives_a_narrow_rule_by_shortening_the_right_part() {
    for (width, row) in [
        (40, "working (0s) ─ 2 jobs · fix parser · … ─"),
        (42, "▗▗ working (0s) ─ 2 jobs · fix… · mode … ─"),
        (44, "▗▗ working (0s) ─ 2 jobs · fix parser · m… ─"),
    ] {
        assert_eq!(status_row(&tree_with_jobs(width, 2)), row, "width {width}");
    }
    assert_eq!(
        status_row(&tree_with_jobs(80, 2)),
        "▗▗ working (0s) ───────────────────── 2 jobs · start › fix parser · mode edits ─",
        "everything fits: the bytes are what they were"
    );
}

const LONG_PROMPT: &str = "Start ./ci with the shell tool in the background (run_in_background). It takes about 40 s. \
While it runs, write README.md (about ten lines) on what ./serve and ./ci in this folder do. Then end your turn: do \
not wait, sleep or poll for ./ci. You will be told when it ends; then report its result in one line.";

#[test]
fn a_wrapped_composer_draws_every_character_of_each_row_up_to_the_last_column_but_one() {
    for (cols, rows) in [(100, 30), (40, 14)] {
        let mut s = State::new(Config {
            cols,
            rows,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Full,
            keys: Keys::Disambiguated,
        });
        keys(&mut s, LONG_PROMPT);
        let wrapped: Vec<&str> = s
            .composer
            .rows(cols)
            .iter()
            .map(|row| s.composer.row_text(row).trim_end())
            .collect();
        let drawn = frame_rows(&s);
        let shown: Vec<&str> = drawn
            .iter()
            .filter_map(|row| row.strip_prefix("› ").or_else(|| row.strip_prefix("  ")))
            .map(|row| row.split("  [").next().unwrap_or_default().trim_end())
            .filter(|row| !row.is_empty() && wrapped.iter().any(|text| text.starts_with(row)))
            .collect();
        assert!(
            shown.len() >= 3,
            "{cols}x{rows}: the composer's rows: {drawn:?}"
        );
        for row in shown {
            assert!(
                wrapped.contains(&row),
                "{cols}x{rows}: a row keeps its last character: `{row}` of {wrapped:?}"
            );
        }
    }
}

#[test]
fn a_call_that_runs_never_drops_its_arguments_without_a_mark() {
    for width in 4..=60 {
        let s = state(width, Motion::Reduced);
        let row = live_row(
            &s,
            "mcp__github__create_issue",
            Some(r#"{"title":"error recovery"}"#),
            None,
        );
        let text = row.plain();
        assert!(row.width() <= width, "{width} columns: {text:?}");
        assert!(
            text.contains("error recovery") || text.contains('…'),
            "{width} columns: nothing says the arguments were left out: {text:?}"
        );
    }
}
