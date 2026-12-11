use std::sync::Arc;

use tongs_core::entry::{Entry, EntryBody, NoteEntry, NoteKind, Origin, UserEntry};
use tongs_core::ids::EntryId;
use tongs_core::run::PathNotes;
use tongs_core::units::UnixMillis;

use super::*;

/// The date of these parts.
const fn ymd(year: i64, month: u8, day: u8) -> Date {
    Date { year, month, day }
}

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
            text: format!("{kind}"),
        }),
    )
}

fn typed(at: u8) -> Arc<Entry> {
    entry(
        at,
        EntryBody::User(UserEntry {
            text: "hi".to_owned(),
            origin: Origin::Typed,
            image: None,
        }),
    )
}

fn kinds(path: &[Arc<Entry>], attention: Attention) -> Vec<NoteKind> {
    due(&PathNotes::of(path), attention)
}

#[test]
fn a_new_session_is_owed_its_place_note_and_a_run_its_unattended_one_in_that_order() {
    assert_eq!(
        kinds(&[], Attention::Unattended),
        [NoteKind::Place, NoteKind::Unattended],
        "a new session's first run (tongs run) writes the place note, then the unattended one"
    );
    assert_eq!(
        kinds(&[], Attention::Attended),
        [NoteKind::Place],
        "a chat on a new session writes the place note and nothing else: attended is the unstated default"
    );
}

#[test]
fn the_place_note_is_written_once_whatever_comes_after() {
    let path = [note(1, NoteKind::Place), typed(2)];
    assert_eq!(
        kinds(&path, Attention::Attended),
        [],
        "a second chat run on the same session writes nothing"
    );
    assert_eq!(
        kinds(&path, Attention::Unattended),
        [NoteKind::Unattended],
        "a run on a session that has its place note is owed only the unattended one"
    );
}

#[test]
fn a_session_with_a_message_and_no_place_note_never_gets_one() {
    // A journal made before notes existed holds a message and no note: its first run under this build writes no place
    // note, so a session's bytes before this change stay what they were.
    let before = [typed(1)];
    assert_eq!(kinds(&before, Attention::Attended), []);
    assert_eq!(
        kinds(&before, Attention::Unattended),
        [NoteKind::Unattended]
    );
}

#[test]
fn the_attention_notes_follow_the_last_one_on_the_path() {
    let place = note(1, NoteKind::Place);
    let run = [place.clone(), note(2, NoteKind::Unattended), typed(3)];
    assert_eq!(
        kinds(&run, Attention::Unattended),
        [],
        "a second unattended run: no second note"
    );
    assert_eq!(
        kinds(&run, Attention::Attended),
        [NoteKind::Attended],
        "a chat after an unattended run says a person is back"
    );
    let back = [
        place,
        note(2, NoteKind::Unattended),
        typed(3),
        note(4, NoteKind::Attended),
        typed(5),
    ];
    assert_eq!(
        kinds(&back, Attention::Attended),
        [],
        "a second chat run after it: nothing more"
    );
    assert_eq!(
        kinds(&back, Attention::Unattended),
        [NoteKind::Unattended],
        "a run after the person was back is unattended again, and says so"
    );
}

#[test]
fn a_limit_note_is_not_one_of_the_attention_notes() {
    let path = [
        note(1, NoteKind::Place),
        note(2, NoteKind::Unattended),
        typed(3),
        note(4, NoteKind::Limit),
    ];
    assert_eq!(
        kinds(&path, Attention::Unattended),
        [],
        "the limit note sits between the unattended note and the next run, and changes who is there for none"
    );
}

#[test]
fn the_place_note_says_the_folder_the_platform_the_utc_date_and_the_repository_in_the_lead_s_words()
{
    let date = ymd(2026, 12, 12);
    assert_eq!(
        place_text(
            "/work/app",
            "linux",
            "x86_64",
            date,
            Git::Inside,
            Listing::Tools
        ),
        "Context from tongs, not from the user: the work folder is /work/app; the system is linux x86_64; commands run with sh; today is 2026-12-12 (UTC); the work folder is inside a git repository."
    );
    assert_eq!(
        place_text("/w", "macos", "aarch64", date, Git::Outside, Listing::Tools),
        "Context from tongs, not from the user: the work folder is /w; the system is macos aarch64; commands run with sh; today is 2026-12-12 (UTC); the work folder is not in a git repository."
    );
}

#[test]
fn the_place_note_of_a_session_with_no_tool_leaves_out_the_clause_about_the_shell() {
    let date = ymd(2026, 12, 12);
    assert_eq!(
        place_text(
            "/w",
            "linux",
            "x86_64",
            date,
            Git::Outside,
            Listing::NoTools
        ),
        "Context from tongs, not from the user: the work folder is /w; the system is linux x86_64; today is 2026-12-12 (UTC); the work folder is not in a git repository.",
        "no shell in the session, so the note does not say commands run with sh"
    );
}

#[test]
fn every_note_text_starts_with_the_lead_that_says_whose_words_these_are() {
    for text in [UNATTENDED, ATTENDED] {
        assert!(text.starts_with(NOTE_LEAD), "{text}");
    }
}

#[tokio::test]
async fn a_git_entry_in_the_folder_or_a_parent_is_a_repository_and_no_entry_is_not() {
    let root = std::env::temp_dir().join(format!("tongs-git-look-{}", std::process::id()));
    let inner = root.join("a").join("b");
    std::fs::create_dir_all(&inner).unwrap();
    assert_eq!(
        Git::look(&inner).await,
        Git::Outside,
        "no `.git` in the folder or its parents inside the scratch tree (the temp dir itself is not one)"
    );
    std::fs::write(root.join(".git"), "gitdir: elsewhere\n").unwrap();
    assert_eq!(
        Git::look(&inner).await,
        Git::Inside,
        "a `.git` file in a parent (a worktree's) counts, as a folder does"
    );
    std::fs::remove_file(root.join(".git")).unwrap();
    std::fs::create_dir(inner.join(".git")).unwrap();
    assert_eq!(
        Git::look(&inner).await,
        Git::Inside,
        "a `.git` folder in the folder itself"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_test_names_the_day_through_the_seat_and_the_clock_is_the_machine_s() {
    assert_eq!(
        Today(|| ymd(2001, 9, 9)).date(),
        ymd(2001, 9, 9),
        "the seat returns what its function says"
    );
    let now = || {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        Date::of_unix_millis(u64::try_from(since.as_millis()).unwrap())
    };
    let (before, read, after) = (now(), Today::CLOCK.date(), now());
    assert!(
        before <= read && read <= after,
        "the clock's day {read} lies between the days read around it ({before}, {after})"
    );
}
