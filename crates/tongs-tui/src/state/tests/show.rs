use super::super::*;
use super::{at, committed, delta, ended, enter, event, screen, state, type_text};
use crate::esc::Keys;
use crate::event::{DecodeRate, Figures, Held, MoveKind, RateSource, RetryWhy, WaitKind};
use crate::show::{Form, Part, ShowKey, SpeedParts};
use crate::style::{Depth, Theme};

fn settled() -> State {
    State::new(Config {
        cols: 100,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    })
}

fn with(show: Show, key: ShowKey, text: &str) -> Show {
    show.set(key, text).unwrap_or_else(|why| {
        panic!(
            "`{text}` is a value of {}: {} {why}",
            key.word(),
            key.word()
        )
    })
}

fn measured() -> Figures {
    Figures {
        decode: Some(DecodeRate {
            milli: 142_300,
            source: RateSource::Clock,
            sample: false,
        }),
        prompt_milli: Some(2_113_000),
        prompt_sample: false,
        first_token_ms: Some(412),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    transcript: Vec<String>,
    rule: Option<String>,
}

const THOUGHT_LINE: &str = "Look at the failing test first.\n";

fn thinking_turn(cols: u16, rows: u16, show: Show) -> State {
    let mut s = state(cols, rows);
    event(&mut s, UiEvent::ShowIs { show });
    type_text(&mut s, "q");
    enter(&mut s);
    committed(&mut s);
    s
}

fn row_starting(s: &State, start: &str) -> String {
    screen(s)
        .0
        .into_iter()
        .find(|row| row.starts_with(start))
        .unwrap_or_default()
}

fn thought(s: &mut State, text: &str) {
    event(
        s,
        UiEvent::ReasoningDelta {
            text: text.to_owned(),
        },
    );
    committed(s);
}

#[test]
fn the_default_live_thinking_row_counts_seconds_and_estimated_tokens_as_the_thought_grows() {
    let mut s = thinking_turn(100, 30, Show::default());
    thought(&mut s, THOUGHT_LINE);
    assert_eq!(
        row_starting(&s, "· thinking"),
        "",
        "a short thought opens no live row in its first half second"
    );
    at(&mut s, 600);
    assert_eq!(
        row_starting(&s, "· thinking"),
        "· thinking · ~8 tokens",
        "under a second no clock is drawn; the tokens are an estimate and say so"
    );
    at(&mut s, 12_000);
    assert_eq!(
        row_starting(&s, "· thinking"),
        "· thinking 12s · ~8 tokens",
        "twelve seconds in, the same estimate"
    );
    thought(&mut s, &THOUGHT_LINE.repeat(33));
    at(&mut s, 75_000);
    assert_eq!(
        row_starting(&s, "· thinking"),
        "· thinking 1m15s · ~272 tokens  ^E all",
        "the clock is the one every live row reads, the estimate grows with the text, and the key that opens it all is named"
    );
    event(&mut s, delta("Answer."));
    assert_eq!(
        committed(&mut s)[0],
        "· thought for 1m15s · ~272 tokens: Look at the failing test first. (+33 more)",
        "the finished row keeps the figure the live row last showed"
    );
    ended(&mut s, Stop::Done);
    assert!(
        committed(&mut s)
            .iter()
            .all(|row| !row.contains("thinking")),
        "nothing of the live row is left behind"
    );
}

#[test]
fn the_live_thinking_row_gives_the_estimate_way_before_the_clock_and_the_clock_before_the_word() {
    let line_mode = Show::default().thinking_cycled().thinking_cycled();
    for (what, show, start, widths) in [
        (
            "whole",
            Show::default(),
            "· thinking",
            [
                (100, "thinking 12s · ~8 tokens"),
                (26, "thinking 12s · ~8 tokens"),
                (25, "thinking 12s"),
                (13, "thinking"),
            ],
        ),
        (
            "one row",
            line_mode,
            " thinking",
            [
                (
                    100,
                    "thinking (12s) · ~8 tokens · Look at the failing test first.",
                ),
                (28, "thinking (12s) · ~8 tokens"),
                (27, "thinking (12s)"),
                (16, "thinking (12s)"),
            ],
        ),
    ] {
        for (cols, wanted) in widths {
            let mut s = thinking_turn(cols, 30, show);
            thought(&mut s, THOUGHT_LINE.trim_end());
            at(&mut s, 12_000);
            let row = screen(&s)
                .0
                .into_iter()
                .find(|row| row.contains(start))
                .unwrap_or_default();
            let row: String = row.chars().skip(2).collect();
            assert_eq!(row, wanted, "{what}, {cols} columns");
        }
    }
}

#[test]
fn a_thought_with_no_text_yet_shows_the_clock_alone() {
    let mut s = thinking_turn(100, 30, Show::default());
    thought(&mut s, "");
    at(&mut s, 12_000);
    assert_eq!(
        row_starting(&s, "· thinking"),
        "· thinking 12s",
        "no text, no token figure: never a number nothing measured"
    );
}

#[test]
fn every_finished_form_of_a_thought_carries_the_same_estimate_and_the_colon_comes_once() {
    let long = THOUGHT_LINE.repeat(34);
    for (what, show, took, text, wanted) in [
        (
            "whole, folded to the summary row",
            Show::default(),
            12_000,
            "Look at the failing test first.\nIt calls parse with an empty string.",
            "· thought for 12s · ~17 tokens: Look at the failing test first. (+1 more)",
        ),
        (
            "whole, folded, under a second",
            Show::default(),
            400,
            "Look at the failing test first.\nIt calls parse with an empty string.",
            "· thought · ~17 tokens: Look at the failing test first. (+1 more)",
        ),
        (
            "whole, a long thought, folded",
            Show::default(),
            12_000,
            long.as_str(),
            "· thought for 12s · ~272 tokens: Look at the failing test first. (+33 more)",
        ),
        (
            "one row, a preview and what is folded",
            Show::default().thinking_cycled().thinking_cycled(),
            12_000,
            "Look at the failing test first.\nIt calls parse with an empty string.",
            "· thought for 12s · ~17 tokens: Look at the failing test first. (+1 more)",
        ),
        (
            "one row, a preview, under a second",
            Show::default().thinking_cycled().thinking_cycled(),
            400,
            "Look at the failing test first.\nIt calls parse with an empty string.",
            "· thought · ~17 tokens: Look at the failing test first. (+1 more)",
        ),
        (
            "one row, a one-line thought, under a second",
            Show::default().thinking_cycled().thinking_cycled(),
            400,
            "Look at it.",
            "· thought · ~3 tokens: Look at it.",
        ),
    ] {
        let mut s = thinking_turn(100, 30, show);
        thought(&mut s, text);
        at(&mut s, took);
        event(&mut s, delta("Answer."));
        assert_eq!(committed(&mut s)[0], wanted, "{what}");
    }
}

#[test]
fn a_finished_thought_gives_the_estimate_way_before_the_time_and_never_cuts_a_figure() {
    let long = THOUGHT_LINE.repeat(34);
    for (cols, wanted) in [
        (
            100,
            "· thought for 12s · ~272 tokens: Look at the failing test first. (+33 more)",
        ),
        (40, "· thought for 12s · ~272 tokens: Look a…"),
        (34, "· thought for 12s · ~272 tokens: …"),
        (32, "· thought for 12s · ~272 tokens…"),
        (31, "· thought for 12s: Look at the…"),
        (17, "· thought for 12…"),
    ] {
        let mut s = thinking_turn(cols, 30, Show::default());
        thought(&mut s, &long);
        at(&mut s, 12_000);
        event(&mut s, delta("Answer."));
        assert_eq!(committed(&mut s)[0], wanted, "{cols} columns");
    }
}

#[test]
fn a_reopened_session_estimates_a_thought_from_its_text_as_the_live_chat_did() {
    let text = THOUGHT_LINE.repeat(34);
    let mut live = thinking_turn(100, 30, Show::default());
    for piece in text.split_inclusive('\n') {
        thought(&mut live, piece);
    }
    at(&mut live, 12_000);
    event(&mut live, delta("Answer."));
    let live = committed(&mut live)[0].clone();
    let mut reopened = state(100, 30);
    event(&mut reopened, UiEvent::TurnRestored);
    event(&mut reopened, UiEvent::ReasoningDelta { text });
    event(&mut reopened, delta("Answer."));
    let reopened = committed(&mut reopened)[0].clone();
    assert_eq!(
        live, "· thought for 12s · ~272 tokens: Look at the failing test first. (+33 more)",
        "the live row"
    );
    assert_eq!(
        reopened, "· thought · ~272 tokens: Look at the failing test first. (+33 more)",
        "the journal keeps no clock, as before; the estimate is the live one's"
    );
}

fn scenario(show: Option<Show>, verdict: Option<UiVerdict>, took_ms: u64) -> Seen {
    let mut s = settled();
    if let Some(show) = show {
        event(&mut s, UiEvent::ShowIs { show });
    }
    event(
        &mut s,
        UiEvent::Opened {
            model: "qwen".to_owned(),
            engine: "local".to_owned(),
            folder: "work".to_owned(),
            held: Held::Empty,
        },
    );
    let mut transcript = committed(&mut s);
    event(
        &mut s,
        UiEvent::Noted {
            text: "the work folder is work".to_owned(),
        },
    );
    type_text(&mut s, "why is the sky blue");
    enter(&mut s);
    event(
        &mut s,
        UiEvent::ReasoningDelta {
            text: "weigh the scattering".to_owned(),
        },
    );
    at(&mut s, 2_000);
    event(&mut s, delta("Rayleigh scattering."));
    event(
        &mut s,
        UiEvent::Usage {
            reused: Some(Tokens(8_800)),
            reread: Some(Tokens(1_200)),
            verdict,
        },
    );
    event(
        &mut s,
        UiEvent::Speed {
            figures: measured(),
        },
    );
    at(&mut s, took_ms);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    transcript.extend(committed(&mut s));
    transcript.extend(committed(&mut s));
    let (rows, _) = screen(&s);
    let rule = rows.into_iter().find(|row| row.starts_with("done in"));
    Seen { transcript, rule }
}

fn words(rows: &[String]) -> Vec<&str> {
    rows.iter()
        .map(|row| row.trim_end())
        .filter(|row| !row.is_empty())
        .collect()
}

fn no_double_blank(rows: &[String]) -> bool {
    rows.windows(2)
        .all(|pair| !(pair[0].trim().is_empty() && pair[1].trim().is_empty()))
}

fn minus(seen: &Seen, drop: impl Fn(&str) -> bool) -> Vec<String> {
    words(&seen.transcript)
        .into_iter()
        .filter(|row| !drop(row))
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_ui_told_nothing_and_a_ui_told_the_defaults_draw_the_same_rows_and_all_of_them() {
    let untold = scenario(None, Some(UiVerdict::Met), 17_000);
    let told = scenario(Some(Show::default()), Some(UiVerdict::Met), 17_000);
    assert_eq!(
        untold, told,
        "the defaults are what a log made before the choices drew"
    );
    let all = untold.transcript.join("\n");
    for (what, needle) in [
        ("the splash's header or drawing", "qwen"),
        ("the context note", "note: the work folder is work"),
        ("the thought row", "thought for"),
        ("the meter row", "warm"),
    ] {
        assert!(all.contains(needle), "the default draws {what}: {all}");
    }
    let rule = untold.rule.unwrap_or_default();
    assert!(
        rule.starts_with("done in 17s · ~142 tok/s · pp 2.1k tok/s · first token 0.4s"),
        "the default says every part of the speed: {rule:?}"
    );
}

#[test]
fn speed_off_leaves_the_time_and_takes_every_part_after_it() {
    let shown = scenario(None, Some(UiVerdict::Met), 17_000);
    let off = scenario(
        Some(with(Show::default(), ShowKey::Speed, "off")),
        Some(UiVerdict::Met),
        17_000,
    );
    assert_eq!(
        shown.transcript, off.transcript,
        "the speed is on the status rule alone: no committed row differs"
    );
    let rule = off.rule.unwrap_or_default();
    assert!(
        rule.starts_with("done in 17s") && !rule.contains("tok/s") && !rule.contains("first token"),
        "the time stays and no rate and no wait stands after it: {rule:?}"
    );
}

#[test]
fn a_list_keeps_the_parts_it_names_in_the_order_the_line_says_them() {
    let off = scenario(
        Some(with(Show::default(), ShowKey::Speed, "first_token,decode")),
        None,
        17_000,
    );
    let rule = off.rule.unwrap_or_default();
    assert!(
        rule.starts_with("done in 17s · ~142 tok/s · first token 0.4s") && !rule.contains("pp "),
        "decode and the wait stay, the prompt rate goes: {rule:?}"
    );
}

#[test]
fn a_turn_under_a_second_that_measured_a_rate_says_its_time_alone_when_the_speed_is_off() {
    // PIN(2026-12-12): a quicker turn is said for the speed it measured; the choice removes the parts and not the
    // time, so it says `done in 0.4s` and never goes silent or says `0s`.
    let rule_of = |speed: &str| {
        let mut s = settled();
        event(
            &mut s,
            UiEvent::ShowIs {
                show: with(Show::default(), ShowKey::Speed, speed),
            },
        );
        type_text(&mut s, "q");
        enter(&mut s);
        event(&mut s, delta("Hi."));
        event(
            &mut s,
            UiEvent::Speed {
                figures: measured(),
            },
        );
        at(&mut s, 400);
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        let (rows, _) = screen(&s);
        rows.into_iter()
            .find(|row| row.starts_with("done in"))
            .unwrap_or_default()
    };
    let all = rule_of("all");
    assert!(
        all.starts_with("done in 0.4s · ~142 tok/s"),
        "the control: a quick turn says its rate: {all:?}"
    );
    let off = rule_of("off");
    assert!(
        off.starts_with("done in 0.4s") && !off.contains("tok/s"),
        "the time in tenths and nothing after it: {off:?}"
    );
}

#[test]
fn the_meter_hidden_removes_its_row_and_nothing_else() {
    let shown = scenario(None, Some(UiVerdict::Met), 17_000);
    let hidden = scenario(
        Some(with(Show::default(), ShowKey::Meter, "false")),
        Some(UiVerdict::Met),
        17_000,
    );
    assert_eq!(
        words(&hidden.transcript),
        minus(&shown, |row| row.contains("warm")),
        "the same rows, less the meter's"
    );
    assert!(
        words(&shown.transcript)
            .iter()
            .any(|row| row.contains("warm")),
        "the control: the default draws a meter row"
    );
    assert!(
        no_double_blank(&hidden.transcript),
        "the rows around it close up: {:?}",
        hidden.transcript
    );
    assert_eq!(shown.rule, hidden.rule, "the status rule is the same");
}

#[test]
fn a_verdict_of_missed_is_drawn_when_the_meter_is_hidden_and_a_named_cause_is_not() {
    let hide = Some(with(Show::default(), ShowKey::Meter, "false"));
    let missed = scenario(hide, Some(UiVerdict::Missed), 17_000)
        .transcript
        .join("\n");
    assert!(
        missed.contains("below floor"),
        "reuse that fell below the floor is a failure and is drawn: {missed}"
    );
    let displaced = scenario(
        hide,
        Some(UiVerdict::Displaced {
            why: "branch switch".to_owned(),
        }),
        17_000,
    )
    .transcript
    .join("\n");
    assert!(
        !displaced.contains("branch switch") && !displaced.contains("warm"),
        "a cost the engine explained is the meter's own row, hidden with it: {displaced}"
    );
}

#[test]
fn thinking_hidden_removes_the_thought_row_and_nothing_else() {
    let shown = scenario(
        Some(with(Show::default(), ShowKey::Thinking, "line")),
        Some(UiVerdict::Met),
        17_000,
    );
    let hidden = scenario(
        Some(with(Show::default(), ShowKey::Thinking, "false")),
        Some(UiVerdict::Met),
        17_000,
    );
    assert_eq!(
        words(&hidden.transcript),
        minus(&shown, |row| row.contains("thought for")),
        "the same rows, less the thought's"
    );
    assert!(
        no_double_blank(&hidden.transcript),
        "{:?}",
        hidden.transcript
    );
    assert_eq!(shown.rule, hidden.rule, "the status rule is the same");
}

#[test]
fn notes_hidden_removes_the_note_row_and_nothing_else() {
    let shown = scenario(None, Some(UiVerdict::Met), 17_000);
    let hidden = scenario(
        Some(with(Show::default(), ShowKey::Notes, "false")),
        Some(UiVerdict::Met),
        17_000,
    );
    assert_eq!(
        words(&hidden.transcript),
        minus(&shown, |row| row.contains("note: ")),
        "the same rows, less the note's"
    );
    assert!(
        no_double_blank(&hidden.transcript),
        "{:?}",
        hidden.transcript
    );
}

#[test]
fn the_splash_hidden_opens_the_chat_with_the_one_row_header() {
    let shown = scenario(None, Some(UiVerdict::Met), 17_000);
    let hidden = scenario(
        Some(with(Show::default(), ShowKey::Splash, "false")),
        Some(UiVerdict::Met),
        17_000,
    );
    let header = crate::cards::header(
        "qwen",
        "local",
        "work",
        100,
        crate::style::Palette::new(Theme::Dark, Depth::TrueColor),
    )
    .plain();
    assert_eq!(
        hidden.transcript.first().map(|row| row.trim_end()),
        Some(header.trim_end()),
        "the header is the first row: {:?}",
        hidden.transcript
    );
    assert!(
        shown.transcript.len() > hidden.transcript.len(),
        "the drawing is more rows than the header"
    );
    assert_eq!(
        words(&shown.transcript)
            .into_iter()
            .skip_while(|row| !row.contains("note: "))
            .collect::<Vec<_>>(),
        words(&hidden.transcript)
            .into_iter()
            .skip_while(|row| !row.contains("note: "))
            .collect::<Vec<_>>(),
        "everything after the opening is the same"
    );
}

#[test]
fn everything_chosen_away_still_leaves_a_refusal_a_host_note_and_the_rest_of_the_turn() {
    let nothing = ShowKey::ALL.into_iter().fold(Show::default(), |show, key| {
        let away = match key.form() {
            Form::Parts => "off",
            Form::Row | Form::Thinking => {
                if key.form() == Form::Row {
                    "false"
                } else {
                    "off"
                }
            }
        };
        show.set(key, away).unwrap_or_default()
    });
    let mut s = settled();
    event(&mut s, UiEvent::ShowIs { show: nothing });
    type_text(&mut s, "q");
    enter(&mut s);
    event(
        &mut s,
        UiEvent::Refusal {
            reason: "context_full".to_owned(),
            next_step: "start a new session".to_owned(),
        },
    );
    event(
        &mut s,
        UiEvent::Note {
            id: Some("history_not_saved".to_owned()),
            reason: "the prompt history was not saved".to_owned(),
            next_step: "check the state directory".to_owned(),
        },
    );
    let (rows, _) = screen(&s);
    let all = format!("{}\n{}", committed(&mut s).join("\n"), rows.join("\n"));
    for needle in ["context_full", "start a new session", "history_not_saved"] {
        assert!(
            all.contains(needle),
            "a refusal and a host note are never a choice: missing `{needle}` in {all}"
        );
    }
}

#[test]
fn a_choice_told_in_the_middle_of_a_chat_changes_the_status_rule_at_once_and_what_came_before_stays()
 {
    let mut s = settled();
    type_text(&mut s, "q");
    enter(&mut s);
    event(&mut s, delta("Hi."));
    event(
        &mut s,
        UiEvent::Speed {
            figures: measured(),
        },
    );
    at(&mut s, 17_000);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let before = committed(&mut s);
    let (rows, _) = screen(&s);
    assert!(
        rows.iter()
            .any(|row| row.starts_with("done in 17s · ~142 tok/s")),
        "the rule says the speed before the choice: {rows:?}"
    );
    event(
        &mut s,
        UiEvent::ShowIs {
            show: with(Show::default(), ShowKey::Speed, "off"),
        },
    );
    let (rows, _) = screen(&s);
    assert!(
        rows.iter()
            .any(|row| row.starts_with("done in 17s") && !row.contains("tok/s")),
        "the same rule, redrawn without the speed: {rows:?}"
    );
    assert_eq!(
        committed(&mut s),
        Vec::<String>::new(),
        "a choice commits nothing and rewrites nothing in the scrollback (it held {before:?})"
    );
}

#[test]
fn set_asks_the_host_with_the_words_typed_and_refuses_a_line_that_is_not_two_words() {
    let mut s = super::state(80, 24);
    type_text(&mut s, "/set speed off");
    assert_eq!(
        enter(&mut s),
        [Effect::Set {
            key: "speed".to_owned(),
            value: "off".to_owned()
        }],
        "the host knows every setting: the command asks"
    );
    let mut one = super::state(80, 24);
    type_text(&mut one, "/set speed");
    assert_eq!(
        enter(&mut one),
        Vec::<Effect>::new(),
        "one word is not a key and a value"
    );
    let shown = committed(&mut one).join("\n");
    assert!(
        shown.contains("/set takes a KEY and a VALUE") && shown.contains("usage: /set KEY VALUE"),
        "the refusal names the command and its usage: {shown}"
    );
    let mut bare = super::state(80, 24);
    type_text(&mut bare, "/set");
    assert_eq!(enter(&mut bare), Vec::<Effect>::new());
    let shown = committed(&mut bare)
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        shown.contains("/set takes a KEY and a VALUE")
            && shown.contains(&format!(
                "the keys are {}",
                ShowKey::ALL.map(ShowKey::word).join(", ")
            )),
        "bare /set names the keys it takes: {shown}"
    );
}

#[test]
fn config_asks_the_host_and_draws_what_it_answers() {
    let mut s = super::state(80, 24);
    type_text(&mut s, "/config");
    assert_eq!(enter(&mut s), [Effect::ListConfig]);
    event(
        &mut s,
        UiEvent::ConfigListed {
            text: "show.speed off (file)\nshow.meter true (default)".to_owned(),
        },
    );
    let shown = committed(&mut s).join("\n");
    assert!(
        shown.contains("show.speed off (file)") && shown.contains("show.meter true (default)"),
        "{shown}"
    );
}

#[test]
fn thinking_hidden_shows_the_turn_as_working_with_the_elapsed_time_still_counting() {
    let live = |show: Show, millis: u64| {
        let mut s = settled();
        event(&mut s, UiEvent::ShowIs { show });
        type_text(&mut s, "q");
        enter(&mut s);
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: "weigh".to_owned(),
            },
        );
        at(&mut s, millis);
        screen(&s).0.join("\n")
    };
    let hidden = with(Show::default(), ShowKey::Thinking, "false");
    let shown = live(with(Show::default(), ShowKey::Thinking, "line"), 5_000);
    assert!(
        shown.contains("thinking (5s) · ~2 tokens · weigh"),
        "the control: the default draws the reasoning live: {shown}"
    );
    for (millis, said) in [(5_000, "working (5s)"), (9_000, "working (9s)")] {
        let seen = live(hidden, millis);
        assert!(
            seen.contains(said) && !seen.contains("weigh") && !seen.contains("thinking"),
            "the reasoning is not drawn, and the turn still says it is working and for how long: {seen}"
        );
    }
}

#[test]
fn the_meter_hidden_leaves_the_row_that_reads_a_move_of_the_conversation() {
    let run = |show: Option<Show>| -> Vec<String> {
        let mut s = settled();
        if let Some(show) = show {
            event(&mut s, UiEvent::ShowIs { show });
        }
        type_text(&mut s, "q");
        enter(&mut s);
        committed(&mut s);
        let usage = |reused: u64, reread: u64| UiEvent::Usage {
            reused: Some(Tokens(reused)),
            reread: Some(Tokens(reread)),
            verdict: Some(UiVerdict::Met),
        };
        event(&mut s, usage(3_163, 21));
        event(
            &mut s,
            UiEvent::MoveRead {
                what: MoveKind::Switch,
                reread: Tokens(21),
                quoted: Some(Tokens(874)),
            },
        );
        event(&mut s, usage(3_900, 128));
        event(&mut s, delta("Done.\n\n"));
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        committed(&mut s)
    };
    let shown = run(None);
    let hidden = run(Some(with(Show::default(), ShowKey::Meter, "false")));
    let move_row = "↪ the switch re-read 21 · quoted up to 874";
    assert!(
        words(&shown).contains(&move_row),
        "the control: the default draws the move's row: {shown:?}"
    );
    assert!(
        words(&shown)
            .iter()
            .any(|row| row.contains("last of 2 requests")),
        "and the meter: {shown:?}"
    );
    assert_eq!(
        words(&hidden),
        words(&shown)
            .into_iter()
            .filter(|row| !row.contains("last of 2 requests"))
            .collect::<Vec<_>>(),
        "the same rows, less the meter's: the move's row stays"
    );
    assert!(no_double_blank(&hidden), "{hidden:?}");
}

#[test]
fn masked_figures_keep_the_parts_named_each_as_the_end_line_says_it_and_stats_never_masks() {
    let all = measured();
    assert_eq!(
        all.parts(),
        ["~142 tok/s", "pp 2.1k tok/s", "first token 0.4s"],
        "the control: every part, in the order a person reads them"
    );
    for (parts, want) in [
        (SpeedParts::NONE, Vec::<&str>::new()),
        (SpeedParts::of(&[Part::Decode]), vec!["~142 tok/s"]),
        (SpeedParts::of(&[Part::Prompt]), vec!["pp 2.1k tok/s"]),
        (
            SpeedParts::of(&[Part::FirstToken]),
            vec!["first token 0.4s"],
        ),
        (
            SpeedParts::of(&[Part::FirstToken, Part::Decode]),
            vec!["~142 tok/s", "first token 0.4s"],
        ),
    ] {
        assert_eq!(all.masked(parts).parts(), want, "{parts:?}");
    }
    assert_eq!(all.masked(SpeedParts::ALL), all, "all masks nothing");
    assert_eq!(
        all.parts_with("first token"),
        all.masked(SpeedParts::ALL).parts_with("first token"),
        "`/stats` reads the figures as measured"
    );
}

fn retry_wait(cols: u16, show: Show) -> Vec<String> {
    let mut s = super::state(cols, 12);
    event(&mut s, UiEvent::ShowIs { show });
    type_text(&mut s, "go");
    enter(&mut s);
    at(&mut s, 2_400);
    event(
        &mut s,
        UiEvent::Wait {
            kind: WaitKind::Retry {
                attempt: 2,
                of: 5,
                after_ms: 4_000,
                why: RetryWhy::RateLimited,
            },
            since: Mono(0),
        },
    );
    screen(&s).0
}

fn waiting_row(rows: &[String]) -> &str {
    rows.iter()
        .find(|row| row.contains("waiting: "))
        .map_or("", String::as_str)
}

#[test]
fn the_eyes_hidden_draw_the_status_rule_as_a_narrow_terminal_does_at_every_width() {
    let narrow = retry_wait(40, Show::default());
    assert!(
        waiting_row(&narrow).starts_with("waiting: "),
        "under the eyes' width the words stand from the first cell: {narrow:?}"
    );
    for cols in [41, 60, 80, 120] {
        let shown = retry_wait(cols, Show::default());
        assert!(
            waiting_row(&shown).starts_with("▗╺ waiting: "),
            "{cols} columns, the default: the eyes, a space, then the words: {shown:?}"
        );
        let hidden = retry_wait(cols, with(Show::default(), ShowKey::Eyes, "false"));
        assert!(
            waiting_row(&hidden).starts_with("waiting: "),
            "{cols} columns, eyes false: the words from the first cell, as at 40: {hidden:?}"
        );
        assert_eq!(
            hidden
                .iter()
                .filter(|row| row.contains('▗') || row.contains('╺'))
                .count(),
            0,
            "{cols} columns, eyes false: no cell of the eyes is drawn anywhere: {hidden:?}"
        );
    }
    let wide = retry_wait(80, with(Show::default(), ShowKey::Eyes, "false"));
    assert!(
        waiting_row(&wide).starts_with("waiting: rate limited · retry 2 of 5 in 4s (2s) ───"),
        "the room the eyes left is the words': {wide:?}"
    );
}

#[test]
fn the_eyes_hidden_leave_the_rule_alone_while_a_turn_cools_and_say_the_time_all_the_same() {
    let cooling = |show: Show| {
        let mut s = super::state(80, 12);
        event(&mut s, UiEvent::ShowIs { show });
        type_text(&mut s, "q");
        enter(&mut s);
        event(&mut s, delta("Hi."));
        at(&mut s, 17_000);
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        let cooling = screen(&s).0;
        at(&mut s, 17_000 + 4 * 80 + 80);
        (cooling, screen(&s).0)
    };
    let (shut, said) = cooling(Show::default());
    assert!(
        shut.iter().any(|row| row.starts_with("╺╺")),
        "the default: the eyes, shut, stand in the first cells while the rule cools: {shut:?}"
    );
    assert!(
        said.iter().any(|row| row.starts_with("done in 17s")),
        "then the time is said from the first cell: {said:?}"
    );
    let (bare, said) = cooling(with(Show::default(), ShowKey::Eyes, "false"));
    assert!(
        bare.iter().all(|row| !row.contains('╺')),
        "eyes false: no eyes while it cools: {bare:?}"
    );
    assert!(
        said.iter().any(|row| row.starts_with("done in 17s")),
        "and the time is said all the same: {said:?}"
    );
}
