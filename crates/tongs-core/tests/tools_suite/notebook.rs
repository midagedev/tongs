//! The notes files (design §7.7): what a note's text may be, how a line reads, and what a save and a forget do to a file
//! on a real disk: the bytes written, the bound, the refusals by name, the lock between writers.
//!
//! The expected bytes are written out here, never built with the code under test.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;

use tongs_core::memory::{
    Day, FILE_MAX, LINE_MAX, Line, MemoryError, NoteText, Notebook, Notes, Places, Saved, Scope,
};
use tongs_core::store::HistoryKey;

use crate::support::TempDir;

/// A notebook over a memory folder in `dir`, for the work folder `/work/app`, on 2026-12-12.
fn notebook(dir: &TempDir) -> Notebook {
    on(dir, || Day::new(2026, 12, 12))
}

/// A notebook whose seat for the day is `today`.
fn on(dir: &TempDir, today: fn() -> Option<Day>) -> Notebook {
    Notebook::new(places(dir), Arc::new(today))
}

fn places(dir: &TempDir) -> Places {
    Places::of(
        &dir.join("state/memory"),
        &HistoryKey::of_folder("/work/app"),
    )
}

fn text(words: &str) -> NoteText {
    NoteText::new(words).expect("a text that passes")
}

fn bytes_of(path: &Path) -> Vec<u8> {
    fs::read(path).expect("the file is there")
}

/// A text of exactly `len` bytes that starts with `head`.
fn sized(head: &str, len: usize) -> String {
    let mut text = head.to_owned();
    while text.len() < len {
        text.push('x');
    }
    text
}

#[test]
fn a_note_is_one_line_of_at_most_400_bytes_and_each_refusal_has_its_name() {
    assert_eq!(LINE_MAX, 400);
    assert_eq!(FILE_MAX, 8192);
    let edge = "e".repeat(400);
    assert_eq!(NoteText::new(&edge).expect("400 bytes").as_str(), edge);
    let over = "e".repeat(401);
    let refused = NoteText::new(&over).expect_err("401 bytes");
    assert_eq!(refused, MemoryError::TooLong { bytes: 401 });
    assert_eq!(refused.name(), "memory_line_too_long");
    // A multi-byte character counts by its bytes: 134 of 3 bytes is 402.
    assert_eq!(
        NoteText::new(&"가".repeat(134)),
        Err(MemoryError::TooLong { bytes: 402 })
    );
    assert!(NoteText::new(&"가".repeat(133)).is_ok(), "399 bytes");

    for broken in ["one\ntwo", "one\r\ntwo", "one\rtwo", "\nstart"] {
        let refused = NoteText::new(broken).expect_err("a line break");
        assert_eq!(refused, MemoryError::LineBreak, "{broken:?}");
        assert_eq!(refused.name(), "memory_line_break");
    }
    assert_eq!(
        NoteText::new(&format!("{}\n", "e".repeat(500))),
        Err(MemoryError::LineBreak),
        "a text that is long and has a line break is refused for the line break: the first rule it breaks"
    );
    for blank in ["", "   ", "\t "] {
        assert_eq!(NoteText::new(blank), Err(MemoryError::Empty), "{blank:?}");
    }
    assert_eq!(
        NoteText::new("bell\u{7}"),
        Err(MemoryError::ControlCharacter)
    );
    assert!(
        NoteText::new("a\tb").is_ok(),
        "a tab is white space inside a line"
    );
}

#[test]
fn a_day_is_four_digits_a_month_and_a_day_and_a_line_gives_back_the_text_a_forget_matches() {
    assert_eq!(
        Day::new(2026, 12, 12).expect("a day").as_str(),
        "2026-12-12"
    );
    assert_eq!(Day::new(7, 1, 2).expect("a day").as_str(), "0007-01-02");
    assert_eq!(Day::new(10_000, 1, 1), None, "five digits");
    assert_eq!(Day::new(2026, 13, 1), None, "month 13");
    assert_eq!(Day::new(2026, 0, 1), None, "month 0");
    assert_eq!(Day::new(2026, 1, 0), None, "day 0");
    assert_eq!(Day::new(2026, 1, 32), None, "day 32");

    let day = Day::new(2026, 12, 12).expect("a day");
    let saved = Line::saved(&day, &text("use cargo nextest"));
    assert_eq!(saved.as_str(), "- 2026-12-12 use cargo nextest");
    assert_eq!(saved.text(), "use cargo nextest");
    for (written, said) in [
        ("- 2026-12-12 dated", "dated"),
        ("- no date", "no date"),
        ("no dash at all", "no dash at all"),
        ("- 2026-12-12", "2026-12-12"),
        ("- 2026-1x-12 not a date", "2026-1x-12 not a date"),
        ("-2026-12-12 no space", "-2026-12-12 no space"),
    ] {
        assert_eq!(Line::of_file(written).text(), said, "{written:?}");
    }
}

#[test]
fn the_files_are_in_the_memory_folder_the_user_s_and_one_named_by_the_folder_s_key() {
    let dir = TempDir::new("notebook_places");
    let places = places(&dir);
    let key = HistoryKey::of_folder("/work/app");
    assert_eq!(key.as_str().len(), 64, "a SHA-256 in hex");
    assert_eq!(
        places.file(Scope::User),
        dir.join("state/memory/user.md").as_path()
    );
    assert_eq!(
        places.file(Scope::Folder),
        dir.join(&format!("state/memory/projects/{}.md", key.as_str()))
            .as_path()
    );
    assert_ne!(
        Places::of(
            &dir.join("state/memory"),
            &HistoryKey::of_folder("/work/other")
        )
        .file(Scope::Folder),
        places.file(Scope::Folder),
        "another folder has its own file"
    );
}

#[test]
fn a_save_appends_one_dated_line_and_the_file_holds_each_in_the_order_saved() {
    let dir = TempDir::new("notebook_save");
    let book = notebook(&dir);
    assert_eq!(
        book.read(Scope::Folder),
        Ok(Notes::default()),
        "no file, no notes"
    );
    assert_eq!(
        book.save(Scope::Folder, &text("tests run with cargo nextest")),
        Ok(Saved::Written)
    );
    assert_eq!(
        book.save(Scope::Folder, &text("never touch gen/")),
        Ok(Saved::Written)
    );
    assert_eq!(
        book.save(Scope::User, &text("answer in Korean")),
        Ok(Saved::Written)
    );
    assert_eq!(
        bytes_of(places(&dir).file(Scope::Folder)),
        b"- 2026-12-12 tests run with cargo nextest\n- 2026-12-12 never touch gen/\n"
    );
    assert_eq!(
        bytes_of(places(&dir).file(Scope::User)),
        b"- 2026-12-12 answer in Korean\n",
        "the user's file and the folder's are two files"
    );
    let read = book.read(Scope::Folder).expect("readable");
    assert_eq!(read.len(), 2, "two lines");
}

#[test]
fn the_same_text_twice_is_already_saved_and_the_file_is_not_touched() {
    let dir = TempDir::new("notebook_twice");
    let book = notebook(&dir);
    book.save(Scope::Folder, &text("same")).expect("first");
    let before = bytes_of(places(&dir).file(Scope::Folder));
    // A later day does not make it a new note: the text is what is compared.
    let later = on(&dir, || Day::new(2027, 1, 5));
    assert_eq!(
        later.save(Scope::Folder, &text("same")),
        Ok(Saved::AlreadySaved)
    );
    assert_eq!(bytes_of(places(&dir).file(Scope::Folder)), before);
    // A line the person wrote without a date is the same note.
    fs::write(places(&dir).file(Scope::User), "- by hand\nplain line\n").expect("write");
    for same in ["by hand", "plain line"] {
        assert_eq!(
            book.save(Scope::User, &text(same)),
            Ok(Saved::AlreadySaved),
            "{same}"
        );
    }
    assert_eq!(
        bytes_of(places(&dir).file(Scope::User)),
        b"- by hand\nplain line\n"
    );
    assert_eq!(
        book.save(Scope::User, &text("by")),
        Ok(Saved::Written),
        "a prefix is another note"
    );
}

#[test]
fn a_full_file_refuses_the_save_by_name_with_its_three_oldest_lines_and_is_never_trimmed() {
    let dir = TempDir::new("notebook_full");
    let book = notebook(&dir);
    // 20 lines of "- 2026-12-12 " (13) + 395 + "\n" = 409 bytes: 8180 of 8192.
    let texts: Vec<String> = (0..20)
        .map(|n| sized(&format!("note {n:02} "), 395))
        .collect();
    for each in &texts {
        assert_eq!(book.save(Scope::Folder, &text(each)), Ok(Saved::Written));
    }
    let file = places(&dir).file(Scope::Folder).to_path_buf();
    let before = bytes_of(&file);
    assert_eq!(before.len(), 8180);
    let refused = book
        .save(Scope::Folder, &text(&sized("note 20 ", 395)))
        .expect_err("20 lines hold 8180 bytes and one more is 409");
    assert_eq!(
        refused,
        MemoryError::Full {
            scope: Scope::Folder,
            bytes: 8180,
            over: 8180 + 409 - 8192,
            oldest: texts[..3].to_vec(),
        }
    );
    assert_eq!(refused.name(), "memory_full");
    let said = refused.for_model();
    for oldest in &texts[..3] {
        assert!(said.contains(oldest), "the three oldest are named: {said}");
    }
    assert!(!said.contains(&texts[3]), "and no fourth: {said}");
    assert_eq!(bytes_of(&file), before, "nothing was trimmed or written");
    assert_eq!(
        book.save(Scope::User, &text(&sized("note 20 ", 395))),
        Ok(Saved::Written),
        "the other file has its own room"
    );
}

#[test]
fn a_file_may_reach_exactly_8192_bytes_and_one_byte_more_is_refused() {
    let dir = TempDir::new("notebook_edge");
    let book = notebook(&dir);
    // Seven lines of 1,000 bytes and one of 778 are 7,778; a 400-byte note is 13 + 400 + 1 = 414 more: 8,192.
    let mut body = String::new();
    for _ in 0..7 {
        body.push_str(&"y".repeat(999));
        body.push('\n');
    }
    body.push_str(&"z".repeat(777));
    body.push('\n');
    assert_eq!(body.len(), 7778);
    let file = places(&dir).file(Scope::Folder).to_path_buf();
    fs::create_dir_all(file.parent().expect("a parent")).expect("folder");
    fs::write(&file, &body).expect("write");
    assert_eq!(
        book.save(Scope::Folder, &text(&"n".repeat(400))),
        Ok(Saved::Written)
    );
    assert_eq!(
        bytes_of(&file).len(),
        FILE_MAX,
        "exactly the bound is allowed"
    );
    let refused = book
        .save(Scope::Folder, &text("o"))
        .expect_err("one more line");
    assert!(
        matches!(refused, MemoryError::Full { over: 15, .. }),
        "13 + 1 + 1 bytes over: {refused:?}"
    );
}

#[test]
fn a_forget_removes_the_one_line_that_says_exactly_that_and_leaves_every_other_byte() {
    let dir = TempDir::new("notebook_forget");
    let book = notebook(&dir);
    let file = places(&dir).file(Scope::Folder).to_path_buf();
    fs::create_dir_all(file.parent().expect("a parent")).expect("folder");
    fs::write(
        &file,
        "- 2026-01-01 keep one\n\nby hand\n- 2026-01-02 drop me\n- 2026-01-03 keep two\n",
    )
    .expect("write");
    assert_eq!(book.forget(Scope::Folder, &text("drop me")), Ok(()));
    assert_eq!(
        bytes_of(&file),
        b"- 2026-01-01 keep one\n\nby hand\n- 2026-01-03 keep two\n",
        "the person's blank line and their undated line stay"
    );
    assert_eq!(book.forget(Scope::Folder, &text("by hand")), Ok(()));
    assert_eq!(
        bytes_of(&file),
        b"- 2026-01-01 keep one\n\n- 2026-01-03 keep two\n"
    );
}

#[test]
fn a_forget_that_finds_none_names_the_notes_that_may_be_meant_and_changes_nothing() {
    let dir = TempDir::new("notebook_forget_none");
    let book = notebook(&dir);
    for each in [
        "use cargo nextest",
        "use just",
        "never edit gen",
        "answer short",
    ] {
        book.save(Scope::Folder, &text(each)).expect("save");
    }
    let file = places(&dir).file(Scope::Folder).to_path_buf();
    let before = bytes_of(&file);
    let refused = book
        .forget(Scope::Folder, &text("use"))
        .expect_err("a prefix is not exact");
    assert_eq!(
        refused,
        MemoryError::NoSuchNote {
            scope: Scope::Folder,
            near: vec!["use cargo nextest".to_owned(), "use just".to_owned()],
            notes: 4,
        },
        "the notes that hold the text, oldest first"
    );
    assert_eq!(refused.name(), "memory_no_such_note");
    let none = book
        .forget(Scope::Folder, &text("something else"))
        .expect_err("nothing holds it");
    assert_eq!(
        none,
        MemoryError::NoSuchNote {
            scope: Scope::Folder,
            near: vec![
                "use cargo nextest".to_owned(),
                "use just".to_owned(),
                "never edit gen".to_owned()
            ],
            notes: 4,
        },
        "with no likely note, the three oldest"
    );
    assert_eq!(
        book.forget(Scope::User, &text("use just")),
        Err(MemoryError::NoSuchNote {
            scope: Scope::User,
            near: Vec::new(),
            notes: 0,
        }),
        "no file is no note"
    );
    assert_eq!(bytes_of(&file), before);
}

#[test]
fn a_forget_that_finds_several_removes_none_and_says_how_many() {
    let dir = TempDir::new("notebook_forget_many");
    let book = notebook(&dir);
    let file = places(&dir).file(Scope::Folder).to_path_buf();
    fs::create_dir_all(file.parent().expect("a parent")).expect("folder");
    let body = "- 2026-01-01 twice\n- 2026-01-02 twice\n- once\n";
    fs::write(&file, body).expect("write");
    let refused = book
        .forget(Scope::Folder, &text("twice"))
        .expect_err("two say it");
    assert_eq!(
        refused,
        MemoryError::SeveralNotes {
            scope: Scope::Folder,
            count: 2
        }
    );
    assert_eq!(refused.name(), "memory_several_notes");
    assert_eq!(bytes_of(&file), body.as_bytes(), "none removed");
}

#[test]
fn a_clock_with_no_date_refuses_the_save_by_name_and_writes_no_file() {
    let dir = TempDir::new("notebook_no_date");
    let book = on(&dir, || None);
    let refused = book
        .save(Scope::Folder, &text("a note"))
        .expect_err("no day");
    assert_eq!(refused, MemoryError::NoDate);
    assert_eq!(refused.name(), "memory_no_date");
    assert!(
        !places(&dir).file(Scope::Folder).exists(),
        "no file was made"
    );
}

#[test]
fn a_file_that_cannot_be_used_is_refused_by_name_and_a_blank_line_says_nothing() {
    let dir = TempDir::new("notebook_unusable");
    let book = notebook(&dir);
    let user = places(&dir).file(Scope::User).to_path_buf();
    fs::create_dir_all(user.parent().expect("a parent")).expect("folder");
    fs::write(&user, [0xff, 0xfe, b'a', b'\n']).expect("write");
    let refused = book.read(Scope::User).expect_err("not UTF-8");
    assert!(
        matches!(refused, MemoryError::NotText { .. }),
        "{refused:?}"
    );
    assert_eq!(refused.name(), "memory_not_text");
    assert!(refused.to_string().contains("user.md"), "{refused}");
    assert!(
        matches!(
            book.save(Scope::User, &text("x")),
            Err(MemoryError::NotText { .. })
        ),
        "a save does not write over a file it cannot read"
    );
    assert_eq!(bytes_of(&user), [0xff, 0xfe, b'a', b'\n']);

    fs::write(&user, format!("{}\n", "a".repeat(FILE_MAX))).expect("write");
    let refused = book.read(Scope::User).expect_err("over the bound");
    assert!(
        matches!(refused, MemoryError::FileTooLarge { bytes, .. } if bytes == FILE_MAX + 1),
        "{refused:?}"
    );
    assert_eq!(refused.name(), "memory_file_too_large");

    fs::write(&user, "\n  \n- one\n\n").expect("write");
    let read = book.read(Scope::User).expect("readable");
    assert_eq!(read.len(), 1, "blank lines say nothing");
    assert!(!read.is_empty());
    assert_eq!(read.bytes(), 11);
}

#[cfg(unix)]
#[test]
fn the_files_and_folders_are_private_and_a_save_leaves_no_temporary_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("notebook_private");
    let book = notebook(&dir);
    book.save(Scope::Folder, &text("a")).expect("save");
    book.save(Scope::Folder, &text("b")).expect("save");
    book.forget(Scope::Folder, &text("a")).expect("forget");
    let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    let file = places(&dir).file(Scope::Folder).to_path_buf();
    assert_eq!(mode(&file), 0o600, "the file is its owner's alone");
    assert_eq!(mode(file.parent().expect("a parent")), 0o700);
    assert_eq!(mode(&dir.join("state/memory")), 0o700);
    let names = |path: &Path| {
        let mut names: Vec<String> = fs::read_dir(path)
            .expect("read the folder")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };
    assert_eq!(
        names(file.parent().expect("a parent")),
        [file
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned()],
        "only the file: every temporary one was renamed or removed"
    );
    assert_eq!(names(&dir.join("state/memory")), ["lock", "projects"]);
}

#[test]
fn writers_that_save_at_once_each_land_and_none_is_lost() {
    let dir = TempDir::new("notebook_race");
    let book = Arc::new(notebook(&dir));
    let writers: Vec<_> = (0..8)
        .map(|writer| {
            let book = Arc::clone(&book);
            thread::spawn(move || {
                for note in 0..4 {
                    book.save(
                        Scope::Folder,
                        &text(&format!("writer {writer} note {note}")),
                    )
                    .expect("a save under the lock");
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().expect("the writer ends");
    }
    let read = book.read(Scope::Folder).expect("readable");
    let mut seen: Vec<String> = read.lines().map(|line| line.text().to_owned()).collect();
    seen.sort();
    let mut want: Vec<String> = (0..8)
        .flat_map(|writer| (0..4).map(move |note| format!("writer {writer} note {note}")))
        .collect();
    want.sort();
    assert_eq!(seen, want, "all 32 lines, each once");
}
