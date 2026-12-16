use super::super::*;
use super::{committed, enter, event, state, type_text};

const LISTING: &str = "notes for every folder: /state/memory/user.md\n- 2026-12-01 answer in Korean\n\nnotes for this folder: /state/memory/projects/ab12.md\nno notes\n";

fn answered(cols: u16, text: &str) -> Vec<String> {
    let mut s = state(cols, 24);
    type_text(&mut s, "/memory");
    let effects = enter(&mut s);
    assert_eq!(
        effects,
        [Effect::ListMemory],
        "the files are the host's to read, now: the command only asks"
    );
    assert!(
        s.composer.is_empty(),
        "an answered command leaves the composer"
    );
    event(
        &mut s,
        UiEvent::MemoryListed {
            text: text.to_owned(),
        },
    );
    committed(&mut s)
}

#[test]
fn the_answer_is_each_files_heading_and_lines_one_row_a_line_with_the_gap_kept() {
    let rows = answered(120, LISTING);
    let trimmed: Vec<&str> = rows.iter().map(|row| row.trim_end()).collect();
    for wanted in [
        "  notes for every folder: /state/memory/user.md",
        "  - 2026-12-01 answer in Korean",
        "  notes for this folder: /state/memory/projects/ab12.md",
        "  no notes",
    ] {
        assert!(
            trimmed.contains(&wanted),
            "{wanted:?} is a row of the answer:\n{}",
            rows.join("\n")
        );
    }
    let at = |wanted: &str| trimmed.iter().position(|row| *row == wanted);
    assert!(
        at("  - 2026-12-01 answer in Korean")
            < at("  notes for this folder: /state/memory/projects/ab12.md"),
        "the person's file comes first"
    );
}

#[test]
fn every_row_fits_the_width_and_no_word_is_cut_at_40_columns() {
    let rows = answered(40, LISTING);
    for row in &rows {
        assert!(
            crate::width::display_width(row) <= 40,
            "a row wider than the terminal: {row:?}"
        );
    }
    let words: Vec<&str> = rows.iter().flat_map(|row| row.split_whitespace()).collect();
    for wanted in [
        "2026-12-01",
        "Korean",
        "/state/memory/user.md",
        "no",
        "notes",
    ] {
        assert!(
            words.contains(&wanted),
            "{wanted:?} is in the answer at 40 columns: {rows:?}"
        );
    }
}

#[test]
fn what_a_note_holds_never_reaches_the_screen_as_itself() {
    let hazard = "\u{1b}[2J\u{7}\u{202e}\u{85}";
    let rows = answered(
        80,
        &format!("notes for this folder: /f.md\n- 2026-12-01 bad{hazard}note\n"),
    );
    assert!(
        rows.iter()
            .all(|row| !row.chars().any(crate::width::is_terminal_hazard)),
        "a control character or an override reached the transcript as itself: {rows:?}"
    );
    assert!(
        rows.join(" ").contains("bad"),
        "the words around the hazard are there: {rows:?}"
    );
}

#[test]
fn each_listing_opens_with_its_own_head_and_a_set_answer_with_none() {
    let rows = |event: UiEvent| {
        let mut s = state(100, 24);
        super::event(&mut s, event);
        committed(&mut s)
    };
    let memory = rows(UiEvent::MemoryListed {
        text: LISTING.to_owned(),
    });
    assert_eq!(
        memory.first().map(|row| row.trim_end()),
        Some("/memory · notes earlier sessions saved"),
        "the memory answer names itself"
    );
    let config = rows(UiEvent::ConfigListed {
        text: "show.title true (default)".to_owned(),
    });
    assert_eq!(
        config
            .iter()
            .map(|row| row.trim_end())
            .collect::<Vec<_>>()
            .get(..2),
        Some(
            [
                "/config · settings in force and where each came from",
                "  show.title true (default)"
            ]
            .as_slice()
        ),
        "the config answer names itself and is not taken for the memory's"
    );
    let set = rows(UiEvent::SetDone {
        text: "show.title false (this chat)".to_owned(),
    });
    assert_eq!(
        set.first().map(|row| row.trim_end()),
        Some("  show.title false (this chat)"),
        "the answer of /set is one row and has no head: it is not a listing"
    );
}
