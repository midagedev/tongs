//! A recorded session replays to the same bytes every time, and the demo's log is such a session.

use super::scenes;
use super::snapshots::{play, play_with, style_plane};
use tongs_tui::{
    Config, Depth, Effect, Keys, Motion, Msg, Reason, Theme, Ui, UiEvent, decode, encode,
};

const DEMO: &str = include_str!("../../demo/session.jsonl");

/// The clock's last reading in a script.
fn last_tick(msgs: &[Msg]) -> u64 {
    msgs.iter()
        .rev()
        .find_map(|m| {
            if let Msg::Tick { at } = m {
                Some(at.0)
            } else {
                None
            }
        })
        .unwrap_or(0)
}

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

/// The reason of the first tool call a log closes, when it has one.
fn first_reason(msgs: &[Msg]) -> Option<Reason> {
    msgs.iter().find_map(|msg| {
        if let Msg::Event(UiEvent::ToolFinished { reason, .. }) = msg {
            Some(reason.clone())
        } else {
            None
        }
    })
}

#[test]
fn a_sandbox_reason_is_logged_with_both_of_its_forms_and_reads_with_one() {
    const SHORT: &str = "sandbox: commands can write only in the work folder and $TMPDIR";
    const SHORTER: &str = "sandbox: commands can write only in the work folder";
    let log = encode(&scenes::tool_sandbox_refusal()).expect("the scene encodes");
    let written = log
        .lines()
        .find(|line| line.contains("\"says\":\"sandbox\""))
        .unwrap_or_default();
    assert!(
        written.contains(&format!("\"short\":\"{SHORT}\""))
            && written.contains(&format!("\"shorter\":\"{SHORTER}\"")),
        "the line holds both forms: {written}"
    );
    assert_eq!(
        first_reason(&decode(&log).expect("it decodes")),
        Some(Reason::Sandbox {
            short: SHORT.to_owned(),
            shorter: SHORTER.to_owned()
        }),
        "and reads back with both"
    );
    // A log written before the shorter form existed holds the one form and no `shorter` field.
    let earlier = log.replace(&format!(",\"shorter\":\"{SHORTER}\""), "");
    assert!(
        earlier.len() < log.len() && earlier.contains("\"says\":\"sandbox\""),
        "the field is out and the reason is still there"
    );
    assert_eq!(
        first_reason(&decode(&earlier).expect("a log with the one form decodes")),
        Some(Reason::Sandbox {
            short: SHORT.to_owned(),
            shorter: String::new()
        }),
        "it reads: the row then has the one form, cut where it does not fit"
    );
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
        has(&|e| matches!(e, UiEvent::UserMessage { .. })),
        "a restored message"
    );
    assert!(
        has(&|e| matches!(e, UiEvent::WaitEnded)),
        "a wait the core ends"
    );
    assert!(
        has(&|e| matches!(e, UiEvent::Context { .. })),
        "the context fill"
    );
    assert!(
        has(&|e| matches!(e, UiEvent::SessionTitled { .. })),
        "the session's title"
    );
    assert!(
        has(&|e| matches!(
            e,
            UiEvent::TurnEnded {
                stop: tongs_tui::Stop::Done
            }
        )) && has(&|e| matches!(
            e,
            UiEvent::TurnEnded {
                stop: tongs_tui::Stop::Cancelled
            }
        )),
        "a turn that ends and one that is stopped"
    );
    assert!(has(&|e| matches!(e, UiEvent::Opened { .. })), "the header");
    assert!(
        has(&|e| matches!(e, UiEvent::SessionsListed { .. })),
        "the session list"
    );
    assert!(msgs.iter().any(|m| matches!(m, Msg::Key(_))), "keys");
}

#[test]
fn the_demo_takes_about_45_seconds() {
    let last = last_tick(&decode(DEMO).expect("the demo log is valid"));
    assert!(
        (40_000..=50_000).contains(&last),
        "the demo's clock ends at {last} ms"
    );
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "a person re-writes the bundled demo log on purpose; this test is the one place that asks"
)]
fn the_demo_log_is_the_demo_script() {
    let script = encode(&scenes::demo()).expect("the demo script encodes");
    if std::env::var_os("TONGS_BLESS_DEMO").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/demo/session.jsonl");
        std::fs::write(path, &script).expect("the demo log is writable");
        return;
    }
    assert!(
        DEMO == script,
        "demo/session.jsonl is written from scenes::demo(); re-write it with TONGS_BLESS_DEMO=1"
    );
}

/// A bundled log of the todo list in one state: its file's name under `demo/` (without `.jsonl`), its bytes, and the
/// scene whose script writes it.
type TodoDemo = (&'static str, &'static str, fn() -> Vec<Msg>);

/// The todo list in each of its states, as the demo's `--todo` plays it: a log a state, under `demo/`, each the script of
/// the snapshot scene of its name.
fn todo_demos() -> [TodoDemo; 6] {
    [
        (
            "todo-live",
            include_str!("../../demo/todo-live.jsonl"),
            scenes::todo_live,
        ),
        (
            "todo-stopped",
            include_str!("../../demo/todo-stopped.jsonl"),
            scenes::todo_stopped,
        ),
        (
            "todo-left",
            include_str!("../../demo/todo-left.jsonl"),
            scenes::todo_left,
        ),
        (
            "todo-carried",
            include_str!("../../demo/todo-carried.jsonl"),
            scenes::todo_carried,
        ),
        (
            "todo-all-done",
            include_str!("../../demo/todo-all-done.jsonl"),
            scenes::todo_all_done,
        ),
        (
            "todo-slash",
            include_str!("../../demo/todo-slash.jsonl"),
            scenes::todo_slash,
        ),
    ]
}

/// Each log of the todo list is the script of its scene, so the demo's `--todo` plays what the snapshots hold.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "a person re-writes the bundled todo logs on purpose; this test is the one place that asks"
)]
fn each_todo_log_is_the_script_of_its_scene() {
    for (name, log, script) in todo_demos() {
        let script = encode(&script()).expect("the todo script encodes");
        if std::env::var_os("TONGS_BLESS_DEMO").is_some() {
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/demo/");
            std::fs::write(format!("{path}{name}.jsonl"), &script)
                .expect("the todo log is writable");
            continue;
        }
        assert!(
            log == script,
            "demo/{name}.jsonl is written from its scene in tests/ui/scenes.rs; re-write it with TONGS_BLESS_DEMO=1"
        );
    }
}

#[test]
fn reduced_motion_shows_every_animation_in_its_end_state() {
    for (name, msgs) in [
        ("header", scenes::header()),
        ("meter_settling", scenes::meter_settling()),
    ] {
        let mut settled = msgs.clone();
        let last = last_tick(&msgs);
        settled.extend((1..=20).map(|i| Msg::Tick {
            at: tongs_tui::Mono(last + i * 80),
        }));
        let mut full = play_with(&settled, 80, 24, Motion::Full);
        let mut reduced = play_with(&msgs, 80, 24, Motion::Reduced);
        assert_eq!(
            full.term.all_lines(),
            reduced.term.all_lines(),
            "{name}: with reduced motion the screen is the animation's last frame at once"
        );
        let palette = tongs_tui::Palette::new(Theme::Dark, Depth::TrueColor);
        assert_eq!(
            style_plane(&full.term, palette, 80, 24),
            style_plane(&reduced.term, palette, 80, 24),
            "{name}: in colour too"
        );
    }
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
        keys: Keys::Disambiguated,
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
        effects.iter().any(|e| matches!(
            e,
            Effect::Decide {
                decision: tongs_tui::Decision::AllowOnce,
                ..
            }
        )),
        "the approval was answered"
    );
    for (what, found) in [
        (
            "the session list was asked for",
            effects.iter().any(|e| matches!(e, Effect::ListSessions)),
        ),
        (
            "a session was resumed",
            effects.iter().any(|e| matches!(e, Effect::Resume { .. })),
        ),
        (
            "an earlier turn was edited",
            effects.iter().any(|e| matches!(e, Effect::Edit { .. })),
        ),
        (
            "the conversation switched branch",
            effects.iter().any(|e| matches!(e, Effect::SwitchTo { .. })),
        ),
        (
            "a turn was stopped",
            effects.iter().any(|e| matches!(e, Effect::Interrupt)),
        ),
    ] {
        assert!(found, "{what}");
    }
}

#[test]
fn after_the_demo_control_c_quits() {
    let mut ui = Ui::new(Config {
        cols: 100,
        rows: 30,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
        keys: Keys::Disambiguated,
    });
    for msg in decode(DEMO).expect("the demo log is valid") {
        ui.apply(msg);
    }
    assert_eq!(
        ui.apply(Msg::Key(tongs_tui::Key::ctrl('c'))),
        [Effect::Quit],
        "the demo leaves the composer empty, so control-c leaves"
    );
}

/// The ticks of one second after a scene, counting the frames that wrote anything.
fn changed_frames(msgs: &[Msg], motion: Motion) -> usize {
    let mut ui = Ui::new(Config {
        cols: 80,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion,
        keys: Keys::Disambiguated,
    });
    for msg in msgs {
        ui.apply(msg.clone());
        ui.render();
    }
    let last = last_tick(msgs);
    // The first tick may commit what was waiting to be final; count from the next.
    ui.apply(Msg::Tick {
        at: tongs_tui::Mono(last + 80),
    });
    ui.render();
    (2..=13)
        .filter(|i| {
            ui.apply(Msg::Tick {
                at: tongs_tui::Mono(last + i * 80),
            });
            !ui.render().is_empty()
        })
        .count()
}

/// With reduced motion a tick moves nothing but a clock: over a second of ticks a screen changes at most once for
/// each elapsed counter it shows (working, thinking, waiting), never frame by frame. Full motion does animate, so
/// the bound means something.
#[test]
fn with_reduced_motion_a_second_of_ticks_moves_only_the_clocks() {
    let mut most_full = 0;
    for (name, msgs) in scenes::all() {
        let reduced = changed_frames(&msgs, Motion::Reduced);
        assert!(
            reduced <= 3,
            "{name}: {reduced} of 12 ticks changed the screen with reduced motion"
        );
        most_full = most_full.max(changed_frames(&msgs, Motion::Full));
    }
    assert!(
        most_full >= 6,
        "some scene animates with full motion ({most_full} of 12 ticks changed it)"
    );
}

#[test]
fn a_fold_log_renders_byte_identical_twice() {
    let log = encode(&scenes::fold()).expect("the fold scene encodes");
    let msgs = decode(&log).expect("the fold log decodes");
    for (cols, rows) in [(80, 24), (40, 12)] {
        assert_eq!(
            bytes_of(&msgs, cols, rows),
            bytes_of(&msgs, cols, rows),
            "{cols}x{rows}: replaying a fold log twice must produce identical bytes"
        );
    }
}

#[test]
fn an_old_log_without_tool_change_field_replays_as_today() {
    let old_log = concat!(
        "{\"msg\":\"event\",\"event\":\"tool_started\",\"id\":1,\"name\":\"edit\",\"command\":\"src/parse.rs\"}\n",
        "{\"msg\":\"event\",\"event\":\"tool_finished\",\"id\":1,\"outcome\":{\"outcome\":\"done\",\"exit\":null},\"took_ms\":11}\n",
        "{\"msg\":\"event\",\"event\":\"turn_ended\",\"stop\":{\"stop\":\"done\"}}\n",
    );
    let msgs = decode(old_log).expect("old log without change field decodes");
    assert!(
        msgs.iter().any(|m| matches!(
            m,
            Msg::Event(UiEvent::ToolFinished {
                change: None,
                read: None,
                ..
            })
        )),
        "missing change and read fields default to None: {msgs:?}"
    );
    let mut played = play(&msgs, 80, 24, Theme::Dark, Depth::TrueColor);
    let lines = played.term.all_lines().join("\n");
    assert!(
        lines.contains("✓ edit src/parse.rs  11 ms") && !lines.contains("@@"),
        "old log without change renders today's single row with no diff:\n{lines}"
    );
}
