use super::*;
use crate::entry::{NoteEntry, Origin, UserEntry};
use crate::ids::EntryId;
use crate::units::UnixMillis;

fn entry(at: u8, body: EntryBody) -> Arc<Entry> {
    Arc::new(Entry {
        id: EntryId::from_bytes([at; 16]),
        parent: at
            .checked_sub(1)
            .map(|parent| EntryId::from_bytes([parent; 16])),
        at: UnixMillis::new(0),
        body,
    })
}

fn note(at: u8, kind: NoteKind) -> Arc<Entry> {
    entry(
        at,
        EntryBody::Note(NoteEntry {
            note: kind,
            text: format!("note {kind}"),
        }),
    )
}

fn user(at: u8) -> Arc<Entry> {
    entry(
        at,
        EntryBody::User(UserEntry {
            text: "hello".to_owned(),
            origin: Origin::Typed,
            image: None,
        }),
    )
}

#[test]
fn a_path_with_nothing_on_it_holds_no_note_and_nobody_has_spoken() {
    let held = PathNotes::of(&[]);
    assert!(!held.asked(), "no user entry, so nobody has spoken");
    for kind in NoteKind::ALL {
        assert!(!held.has(kind), "no {kind} note on an empty path");
    }
    assert_eq!(held.last_of(&NoteKind::ALL), None, "no last note either");
}

#[test]
fn the_last_note_of_a_set_of_kinds_is_the_last_on_the_path_that_is_one_of_them() {
    let held = PathNotes::of(&[
        note(1, NoteKind::Place),
        note(2, NoteKind::Unattended),
        user(3),
        note(4, NoteKind::Attended),
        note(5, NoteKind::Limit),
    ]);
    let attention = [NoteKind::Unattended, NoteKind::Attended];
    assert_eq!(
        held.last_of(&attention),
        Some(NoteKind::Attended),
        "attended came after unattended, and the limit note is not one of the two"
    );
    assert!(held.has(NoteKind::Place), "the place note is on the path");
    assert!(held.asked(), "a user entry is on the path");
    assert_eq!(
        PathNotes::of(&[note(1, NoteKind::Place), note(2, NoteKind::Limit)]).last_of(&attention),
        None,
        "no attention note on a path that holds only a place note and a limit note"
    );
}
