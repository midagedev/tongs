use super::*;
use crate::event::Tokens;
use crate::permission::ApprovalMode;
use crate::style::{Attrs, Depth, Theme};
use crate::width::display_width;
use std::collections::BTreeSet;

const POSES: [Pose; 4] = [Pose::Idle, Pose::Waiting, Pose::Done, Pose::Failed];

fn palette() -> Palette {
    Palette::new(Theme::Dark, Depth::TrueColor)
}

fn facts() -> StartFacts {
    StartFacts {
        version: "1.2.3".to_owned(),
        address: "127.0.0.1:8080".to_owned(),
        window: Some(Tokens(262_144)),
        mode: Some(ApprovalMode::Ask),
        writes: CommandWrites::Confined { added: 0 },
    }
}

fn serves() -> Serves<'static> {
    Serves {
        model: "qwen3.8-27b",
        engine: "bloomery",
        folder: "~/src/parser",
        branch: Some("main"),
        project: Some("AGENTS.md"),
    }
}

fn shown(facts: &StartFacts, serves: &Serves<'_>, width: u16) -> Vec<String> {
    rows(facts, serves, Held::Empty, width, palette())
        .iter()
        .map(Line::plain)
        .collect()
}

fn has(rows: &[String], text: &str) -> bool {
    rows.iter().any(|row| row.ends_with(text))
}

#[test]
fn the_large_opening_says_the_version_the_model_the_server_the_folder_and_the_mode() {
    assert_eq!(
        shown(&facts(), &serves(), 80),
        [
            "",
            "            ▖    ▄██▄▄ ▄█▀▀█▄ ██▀▀█▄ ▄█▀▀▀▀ ▄█▀▀▀▀",
            "         ▗▄█      ██   ██  ██ ██  ██ ██ ▀██  ▀▀▀█▄",
            "       ▄▟███▙     ▀█▄▄ ▀█▄▄█▀ ██  ██ ▀█▄▄██ ▄▄▄▄█▀  1.2.3",
            "    ▗▟███████",
            "  ▗▟████▀█▀██▌   model   qwen3.8-27b ∙ 262k context",
            "  ██████ █ ███   server  bloomery ∙ 127.0.0.1:8080",
            "  ▜██████████▛   folder  ~/src/parser (main) ∙ AGENTS.md",
            "   ▀▜██████▛▀    mode    ask ∙ shell writes only here and in $TMPDIR",
            "",
        ]
        .map(str::to_owned)
    );
}

#[test]
fn where_commands_write_is_said_as_it_is() {
    for (writes, text) in [
        (
            CommandWrites::Confined { added: 2 },
            "ask ∙ shell writes only in 3 folders and $TMPDIR",
        ),
        (
            CommandWrites::Anywhere,
            "ask ∙ shell writes anywhere: no sandbox",
        ),
        (
            CommandWrites::Refused,
            "ask ∙ shell does not run: no sandbox here",
        ),
    ] {
        let facts = StartFacts { writes, ..facts() };
        let rows = shown(&facts, &serves(), 80);
        assert!(has(&rows, text), "{writes:?}: {rows:?}");
    }
    let bare = StartFacts {
        mode: None,
        writes: CommandWrites::NoTools,
        ..facts()
    };
    assert!(has(&shown(&bare, &serves(), COLS), "mode    no tools"));
}

#[test]
fn what_is_not_known_is_left_out_and_a_host_is_said_once() {
    let facts = StartFacts {
        address: "api.example.com".to_owned(),
        window: None,
        ..facts()
    };
    let serves = Serves {
        engine: "api.example.com",
        branch: None,
        project: None,
        ..serves()
    };
    let rows = shown(&facts, &serves, 80);
    for text in [
        "model   qwen3.8-27b",
        "server  api.example.com",
        "folder  ~/src/parser",
    ] {
        assert!(has(&rows, text), "{text}: {rows:?}");
    }
}

#[test]
fn every_row_fits_and_long_names_are_cut_in_their_own_row() {
    let long = "a/very/long/name/".repeat(12);
    let serves = Serves {
        model: &long,
        folder: &long,
        ..serves()
    };
    for writes in [
        CommandWrites::Confined { added: 0 },
        CommandWrites::Confined { added: 12 },
        CommandWrites::Anywhere,
        CommandWrites::Refused,
    ] {
        for mode in ApprovalMode::MODES {
            let facts = StartFacts {
                writes,
                mode: Some(mode),
                ..facts()
            };
            for width in COLS..140 {
                let rows = rows(&facts, &serves, Held::Warm, width, palette());
                assert_eq!(rows.len(), DRAWN + 2);
                assert!(rows.iter().all(|row| row.width() <= width), "{width}");
                let last = rows[DRAWN].plain();
                let (_, said) = last.rsplit_once(" ∙ ").expect("a mode and where");
                assert!(
                    said.starts_with("shell") && !said.ends_with('…'),
                    "{width} columns, {mode:?}: where a command may write is said whole: {last}"
                );
            }
        }
    }
}

#[test]
fn an_address_too_long_for_its_row_is_cut_with_a_mark() {
    let facts = StartFacts {
        address: "my-llama-server.internal.example.com:8080".to_owned(),
        ..facts()
    };
    let rows = shown(&facts, &serves(), COLS);
    assert!(
        has(&rows, "server  bloomery ∙ my-llama-server.internal.ex…"),
        "{rows:?}"
    );
}

#[test]
fn each_state_of_the_server_has_its_own_flame_of_one_size() {
    let mut seen = BTreeSet::new();
    for pose in POSES {
        for row in flame(pose) {
            assert_eq!(
                (row.chars().count(), display_width(row)),
                (12, 12),
                "{pose:?}: {row}"
            );
        }
        seen.insert(flame(pose));
    }
    assert_eq!(seen.len(), POSES.len());
    assert!(WORDMARK.iter().all(|row| row.chars().count() == 33));
}

#[test]
fn only_a_server_whose_state_is_not_known_is_drawn_without_the_ember() {
    for (held, lit) in [
        (Held::Empty, true),
        (Held::Warm, true),
        (Held::Cold, true),
        (Held::Unknown, false),
    ] {
        let rows = rows(&facts(), &serves(), held, 80, palette());
        let flame = rows[5]
            .spans()
            .iter()
            .find(|span| span.text().contains('▟'))
            .expect("the flame's fifth row");
        assert_eq!(
            flame.style() == Ink::Ember.style(palette()),
            lit,
            "{held:?}"
        );
        assert!(!flame.style().attrs.contains(Attrs::REVERSE));
    }
}
