//! A recorded session replays to the same bytes every time, and the demo's log is such a session.

use super::scenes;
use super::snapshots::play;
use tongs_tui::{Config, Depth, Effect, Motion, Msg, Theme, Ui, UiEvent, decode, encode};

const DEMO: &str = include_str!("../../demo/session.jsonl");

fn bytes_of(msgs: &[Msg], cols: u16, rows: u16) -> Vec<u8> {
    play(msgs, cols, rows, Theme::Dark, Depth::TrueColor).bytes
}

#[test]
fn a_recorded_log_renders_byte_identical_twice() {
    let msgs = decode(DEMO).expect("the demo log is valid");
    for (cols, rows) in [(100, 30), (40, 12)] {
        assert_eq!(
            bytes_of(&msgs, cols, rows),
            bytes_of(&msgs, cols, rows),
            "{cols}x{rows}: two replays of the demo log must write the same bytes"
        );
    }
    let again = decode(&encode(&msgs).expect("encodes")).expect("decodes");
    assert_eq!(
        bytes_of(&msgs, 80, 24),
        bytes_of(&again, 80, 24),
        "a log written out and read back replays the same"
    );
}

#[test]
fn the_scripted_scenes_render_byte_identical_twice() {
    for (name, msgs) in scenes::all() {
        assert_eq!(
            bytes_of(&msgs, 80, 24),
            bytes_of(&msgs, 80, 24),
            "{name}: replay must be deterministic"
        );
    }
}

#[test]
fn the_demo_log_uses_every_kind_of_event() {
    let msgs = decode(DEMO).expect("the demo log is valid");
    let has =
        |f: &dyn Fn(&UiEvent) -> bool| msgs.iter().any(|m| matches!(m, Msg::Event(e) if f(e)));
    assert!(
        has(&|e| matches!(e, UiEvent::TextDelta { .. })),
        "text deltas"
    );
    assert!(
        has(&|e| matches!(e, UiEvent::ReasoningDelta { .. })),
        "reasoning deltas"
    );
    assert!(
        has(&|e| matches!(e, UiEvent::ToolStarted { .. }))
            && has(&|e| matches!(e, UiEvent::ToolFinished { .. })),
        "a tool call"
    );
    assert!(
        has(&|e| matches!(e, UiEvent::ApprovalRequested { .. })),
        "an approval"
    );
    assert!(has(&|e| matches!(e, UiEvent::Wait { .. })), "a wait");
    assert!(
        has(&|e| matches!(e, UiEvent::Usage { .. })),
        "the reuse meter"
    );
    assert!(
        has(&|e| matches!(e, UiEvent::Forked { .. }))
            && has(&|e| matches!(e, UiEvent::TreeChanged { .. })),
        "a fork and the tree"
    );
    assert!(has(&|e| matches!(e, UiEvent::Resumed { .. })), "a resume");
    assert!(
        has(&|e| matches!(e, UiEvent::TurnEnded)),
        "the end of a turn"
    );
    assert!(msgs.iter().any(|m| matches!(m, Msg::Key(_))), "keys");
}

#[test]
fn the_demo_log_ends_idle_and_every_decision_gets_an_answer() {
    let msgs = decode(DEMO).expect("the demo log is valid");
    let mut ui = Ui::new(Config {
        cols: 80,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
    });
    let mut effects = Vec::new();
    for msg in msgs {
        effects.extend(ui.apply(msg));
    }
    assert!(!ui.state().is_running(), "the demo ends with the turn over");
    assert!(
        effects.iter().any(|e| matches!(e, Effect::Submit { .. })),
        "the typed prompt was sent"
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Decide { allow: true, .. })),
        "the approval was answered"
    );
}

#[test]
fn after_the_demo_control_c_clears_the_draft_and_the_next_one_quits() {
    let mut ui = Ui::new(Config {
        cols: 100,
        rows: 30,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
    });
    for msg in decode(DEMO).expect("the demo log is valid") {
        ui.apply(msg);
    }
    let ctrl_c = Msg::Key(tongs_tui::Key::ctrl('c'));
    assert_eq!(
        ui.apply(ctrl_c.clone()),
        Vec::<Effect>::new(),
        "the first control-c clears the draft the demo leaves in the composer"
    );
    assert_eq!(
        ui.apply(ctrl_c),
        [Effect::Quit],
        "the second control-c leaves"
    );
}
