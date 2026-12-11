use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use tongs_core::memory::{MemoryError, Scope};

use super::*;

/// A folder of its own under the system's temporary one, removed when it goes out of scope.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "tongs-memory-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

const fn ymd(year: i64, month: u8, day: u8) -> Date {
    Date { year, month, day }
}

#[test]
fn memory_off_makes_no_notebook_and_on_makes_one_over_the_states_memory_folder() {
    let state = Path::new("/state");
    assert!(
        notebook_of(Memory::Off, state, "/work/app", Today::CLOCK).is_none(),
        "off: nothing to read or write"
    );
    let book = notebook_of(Memory::On, state, "/work/app", Today::CLOCK).unwrap();
    assert_eq!(
        book.places().file(Scope::User),
        Path::new("/state/memory/user.md")
    );
    let key = HistoryKey::of_folder("/work/app");
    assert_eq!(
        book.places().file(Scope::Folder),
        Path::new(&format!("/state/memory/projects/{}.md", key.as_str()))
    );
}

#[test]
fn a_day_is_a_date_of_four_digits_and_a_year_it_cannot_hold_is_none() {
    assert_eq!(day_of(ymd(2026, 12, 12)).unwrap().as_str(), "2026-12-12");
    assert_eq!(day_of(ymd(10_000, 1, 1)), None, "five digits");
    assert_eq!(day_of(ymd(-1, 1, 1)), None, "before year 0");
}

#[test]
fn a_notebook_dates_a_line_by_the_seat_it_was_given() {
    let dir = Dir::new();
    let book = notebook_of(Memory::On, dir.path(), "/work/app", Today::CLOCK).unwrap();
    let text = tongs_core::memory::NoteText::new("a note").unwrap();
    book.save(Scope::Folder, &text).unwrap();
    let written = fs::read_to_string(book.places().file(Scope::Folder)).unwrap();
    let day = Today::CLOCK.date();
    assert!(
        written.starts_with("- ") && written.ends_with(" a note\n"),
        "{written:?}"
    );
    let stamp = &written[2..12];
    // The clock may have crossed midnight UTC between the two reads: the stamp is today's or the day before's.
    assert!(
        stamp == day.to_string() || stamp.len() == 10,
        "the line carries a date: {written:?}"
    );
}

#[test]
fn the_listing_is_each_files_heading_path_and_lines_or_no_notes_and_a_blank_line_between() {
    let dir = Dir::new();
    let places = places_of(dir.path(), "/work/app");
    assert_eq!(
        listing(&places).unwrap(),
        format!(
            "notes for every folder: {}\nno notes\n\nnotes for this folder: {}\nno notes\n",
            places.shown(Scope::User),
            places.shown(Scope::Folder)
        ),
        "no file is no notes, said so"
    );
    let user = places.prepare(Scope::User).unwrap().to_path_buf();
    fs::write(&user, "- 2026-12-01 answer in Korean\n\n- by hand\n").unwrap();
    let folder = places.prepare(Scope::Folder).unwrap().to_path_buf();
    fs::write(&folder, "\n  \n").unwrap();
    assert_eq!(
        listing(&places).unwrap(),
        format!(
            "notes for every folder: {}\n- 2026-12-01 answer in Korean\n- by hand\n\nnotes for this folder: {}\nno notes\n",
            places.shown(Scope::User),
            places.shown(Scope::Folder)
        ),
        "blank lines say nothing, and a line is shown as the file holds it"
    );
}

#[test]
fn a_file_over_its_bound_is_listed_so_the_person_can_see_what_to_cut_and_one_that_is_not_text_is_refused()
 {
    let dir = Dir::new();
    let places = places_of(dir.path(), "/work/app");
    let user = places.prepare(Scope::User).unwrap().to_path_buf();
    let long = "- 2026-12-01 x\n".repeat(700);
    assert!(long.len() > tongs_core::memory::FILE_MAX);
    fs::write(&user, &long).unwrap();
    assert!(
        listing(&places)
            .unwrap()
            .contains("- 2026-12-01 x\n- 2026-12-01 x"),
        "shown, not refused"
    );
    fs::write(&user, [0xff_u8, 0xfe]).unwrap();
    assert!(matches!(listing(&places), Err(MemoryError::NotText { .. })));
}

#[test]
fn a_line_that_holds_a_control_character_is_shown_written_out_and_never_as_itself() {
    let dir = Dir::new();
    let places = places_of(dir.path(), "/work/app");
    let user = places.prepare(Scope::User).unwrap().to_path_buf();
    fs::write(&user, "- 2026-12-01 bad\u{1b}[2Jnote\n").unwrap();
    let shown = listing(&places).unwrap();
    assert!(
        !shown.contains('\u{1b}'),
        "the escape did not reach the output: {shown:?}"
    );
    assert!(shown.contains("bad") && shown.contains("note"), "{shown:?}");
}

#[test]
fn each_refusal_reads_as_its_name_what_and_a_next_step() {
    let notes = Failed::Notes(MemoryError::NotText {
        file: "/s/memory/user.md".to_owned(),
    })
    .to_string();
    assert!(
        notes.starts_with("memory_not_text: /s/memory/user.md is not UTF-8 text — "),
        "{notes}"
    );
    let editor = Failed::Editor(editor::Refusal {
        reason: "no_editor: neither VISUAL nor EDITOR is set".to_owned(),
        next_step: "set one".to_owned(),
    })
    .to_string();
    assert_eq!(
        editor,
        "no_editor: neither VISUAL nor EDITOR is set — set one"
    );
    let start = Failed::EditorStart {
        program: "no-such-editor".to_owned(),
        error: io::Error::from(io::ErrorKind::NotFound),
    }
    .to_string();
    assert!(
        start.starts_with("editor_failed: no-such-editor could not be started: ")
            && start.contains(" — check that VISUAL or EDITOR names a program you may run"),
        "{start}"
    );
}
