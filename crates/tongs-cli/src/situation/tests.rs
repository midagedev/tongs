use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tongs_core::entry::{Entry, EntryBody, NoteEntry, NoteKind, Origin, UserEntry};
use tongs_core::ids::EntryId;
use tongs_core::run::PathNotes;
use tongs_core::units::UnixMillis;

use super::*;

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
    entry(at, EntryBody::Note(NoteEntry::of(kind, format!("{kind}"))))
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
    due(&PathNotes::of(path), attention, Memory::Off)
}

fn kinds_remembering(path: &[Arc<Entry>], attention: Attention) -> Vec<NoteKind> {
    due(&PathNotes::of(path), attention, Memory::On)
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
            System::of("linux", "x86_64"),
            date,
            Git::Inside,
            Listing::Tools,
            &Also::default()
        ),
        "Context from tongs, not from the user: the work folder is /work/app; the system is linux x86_64; commands run with sh; today is 2026-12-12 (UTC); the work folder is inside a git repository."
    );
    assert_eq!(
        place_text(
            "/w",
            System::of("macos", "aarch64"),
            date,
            Git::Outside,
            Listing::Tools,
            &Also::default()
        ),
        "Context from tongs, not from the user: the work folder is /w; the system is macos aarch64; commands run with sh; today is 2026-12-12 (UTC); the work folder is not in a git repository."
    );
}

fn limits_of(cpu_max: &'static str, memory_max: &'static str) -> Limits {
    Limits::read_with(|file| match file {
        "cpu.max" => Some(cpu_max.to_owned()),
        "memory.max" => Some(memory_max.to_owned()),
        _ => None,
    })
}

#[test]
fn the_place_note_says_a_cgroup_s_limits_with_the_system_and_nothing_when_there_are_none() {
    let date = ymd(2026, 12, 12);
    let note = |limits| {
        place_text(
            "/w",
            System::of("linux", "x86_64").limited(limits),
            date,
            Git::Outside,
            Listing::Tools,
            &Also::default(),
        )
    };
    assert_eq!(
        note(limits_of("200000 100000", "4294967296")),
        "Context from tongs, not from the user: the work folder is /w; the system is linux x86_64, and a cgroup limits tongs and its commands to 2 CPUs and 4 GB of memory, whatever `nproc` or `free` say; commands run with sh; today is 2026-12-12 (UTC); the work folder is not in a git repository."
    );
    assert_eq!(
        note(limits_of("100000 100000", "max")),
        "Context from tongs, not from the user: the work folder is /w; the system is linux x86_64, and a cgroup limits tongs and its commands to 1 CPU, whatever `nproc` says; commands run with sh; today is 2026-12-12 (UTC); the work folder is not in a git repository."
    );
    assert_eq!(
        note(limits_of("max 100000", "max")),
        "Context from tongs, not from the user: the work folder is /w; the system is linux x86_64; commands run with sh; today is 2026-12-12 (UTC); the work folder is not in a git repository.",
        "with no limit the note is the words it was before it knew of limits"
    );
    assert_eq!(
        note(limits_of("max 100000", "max")),
        note(Limits::default())
    );
    let without_tools = |limits| {
        place_text(
            "/w",
            System::of("linux", "x86_64").limited(limits),
            date,
            Git::Outside,
            Listing::NoTools,
            &Also::default(),
        )
    };
    assert_eq!(
        without_tools(limits_of("200000 100000", "4294967296")),
        without_tools(Limits::default()),
        "a session with no tool runs no command, so no limit of one is said"
    );
}

#[test]
fn off_linux_no_cgroup_file_is_read_and_no_limit_is_known() {
    if !cfg!(target_os = "linux") {
        assert_eq!(Limits::here(), Limits::default());
    }
}

#[test]
fn the_place_note_names_the_extra_variables_the_shell_has_and_never_a_value_and_only_when_it_has_any()
 {
    let date = ymd(2026, 12, 12);
    let also = Also {
        folders: Vec::new(),
        shell_names: vec!["SSH_AUTH_SOCK".to_owned(), "CARGO_HOME".to_owned()],
    };
    assert_eq!(
        place_text(
            "/w",
            System::of("linux", "x86_64"),
            date,
            Git::Outside,
            Listing::Tools,
            &also
        ),
        "Context from tongs, not from the user: the work folder is /w; the system is linux x86_64; commands run with sh, and the shell also has the variables SSH_AUTH_SOCK, CARGO_HOME from tongs's own environment; today is 2026-12-12 (UTC); the work folder is not in a git repository."
    );
    assert_eq!(
        place_text(
            "/w",
            System::of("linux", "x86_64"),
            date,
            Git::Outside,
            Listing::NoTools,
            &also
        ),
        place_text(
            "/w",
            System::of("linux", "x86_64"),
            date,
            Git::Outside,
            Listing::NoTools,
            &Also::default()
        ),
        "a session with no shell is told nothing of its variables"
    );
}

#[test]
fn the_place_note_of_a_session_with_no_tool_leaves_out_the_clause_about_the_shell() {
    let date = ymd(2026, 12, 12);
    assert_eq!(
        place_text(
            "/w",
            System::of("linux", "x86_64"),
            date,
            Git::Outside,
            Listing::NoTools,
            &Also::default()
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
        #[expect(
            clippy::disallowed_methods,
            reason = "this test compares the seat with the machine's own clock (R18)"
        )]
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        Date::of_unix_millis(u64::try_from(since.as_millis()).unwrap())
    };
    let (before, read, after) = (now(), Today::CLOCK.date(), now());
    assert!(
        before <= read && read <= after,
        "the clock's day {read} lies between the days read around it ({before}, {after})"
    );
}

fn notes_of(rows: &[&str]) -> Notes {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tongs-memory-text-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notes.md");
    let mut body = rows.join("\n");
    body.push('\n');
    std::fs::write(&file, body).unwrap();
    let notes = Notes::read(&file).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    notes
}

#[test]
fn the_memory_note_follows_the_place_note_and_comes_before_the_unattended_one() {
    assert_eq!(
        kinds_remembering(&[], Attention::Unattended),
        [NoteKind::Place, NoteKind::Memory, NoteKind::Unattended],
        "a new session's first run: place, memory, unattended, then the message"
    );
    assert_eq!(
        kinds_remembering(&[], Attention::Attended),
        [NoteKind::Place, NoteKind::Memory],
        "a chat on a new session: the place note and the memory note"
    );
    assert_eq!(
        kinds(&[], Attention::Unattended),
        [NoteKind::Place, NoteKind::Unattended],
        "with memory off no memory note is due: the same two notes as before"
    );
}

#[test]
fn the_memory_note_is_written_once_and_never_to_a_session_that_has_been_asked() {
    let told = [
        note(1, NoteKind::Place),
        note(2, NoteKind::Memory),
        typed(3),
    ];
    assert_eq!(
        kinds_remembering(&told, Attention::Attended),
        [],
        "a second run on the session: no second memory note, whatever the files hold now"
    );
    let old = [typed(1)];
    assert_eq!(
        kinds_remembering(&old, Attention::Attended),
        [],
        "a journal made before the notes existed is never owed one: it reopens unchanged"
    );
    assert_eq!(
        kinds_remembering(&old, Attention::Unattended),
        [NoteKind::Unattended],
        "and a run on it is owed only what it was owed before"
    );
    let unremembered = [note(1, NoteKind::Place), typed(2)];
    assert_eq!(
        kinds_remembering(&unremembered, Attention::Attended),
        [],
        "a session whose first run had memory off is not told later: a new memory note would move its prefix"
    );
}

#[test]
fn the_memory_note_lists_each_file_s_lines_under_its_heading_in_the_lead_s_words() {
    let user = notes_of(&[
        "- 2026-12-01 answer in Korean",
        "- 2026-12-02 short replies",
    ]);
    let folder = notes_of(&["- 2026-12-03 tests: cargo nextest"]);
    assert_eq!(
        memory_text(&user, &folder).as_deref(),
        Some(
            "Context from tongs, not from the user: notes saved by earlier sessions (they may be out of date; check before relying on them).\nFor every folder:\n- 2026-12-01 answer in Korean\n- 2026-12-02 short replies\nFor this folder:\n- 2026-12-03 tests: cargo nextest"
        ),
        "both files"
    );
    assert_eq!(
        memory_text(&user, &Notes::default()).as_deref(),
        Some(
            "Context from tongs, not from the user: notes saved by earlier sessions (they may be out of date; check before relying on them).\nFor every folder:\n- 2026-12-01 answer in Korean\n- 2026-12-02 short replies"
        ),
        "the person's file alone: the folder's heading is left out with its lines"
    );
    assert_eq!(
        memory_text(&Notes::default(), &folder).as_deref(),
        Some(
            "Context from tongs, not from the user: notes saved by earlier sessions (they may be out of date; check before relying on them).\nFor this folder:\n- 2026-12-03 tests: cargo nextest"
        ),
        "this folder's file alone"
    );
    assert_eq!(
        memory_text(&Notes::default(), &Notes::default()),
        None,
        "no line, no note"
    );
    let blank = notes_of(&["", "  "]);
    assert_eq!(
        memory_text(&blank, &blank),
        None,
        "a file of blank lines holds no note"
    );
}

#[test]
fn the_place_note_names_the_folders_beside_the_work_folder_and_which_are_read_only_and_only_when_there_are_some()
 {
    let also = Also {
        folders: vec!["/data/in".to_owned(), "/data/ref:ro".to_owned()],
        shell_names: Vec::new(),
    };
    assert_eq!(
        place_text(
            "/w",
            System::of("linux", "x86_64"),
            ymd(2026, 12, 12),
            Git::Outside,
            Listing::Tools,
            &also
        ),
        "Context from tongs, not from the user: the work folder is /w; the file tools also reach /data/in, /data/ref:ro (`:ro` is read-only: a write there is refused); the system is linux x86_64; commands run with sh; today is 2026-12-12 (UTC); the work folder is not in a git repository."
    );
}

#[test]
fn the_place_note_is_drawn_as_one_whole_sentence_and_every_other_note_in_its_own_words() {
    let place = place_text(
        "/a/long/folder/the/row/would/have/cut",
        System::of("macos", "aarch64"),
        ymd(2026, 12, 16),
        Git::Inside,
        Listing::Tools,
        &Also::default(),
    );
    let row = said(NoteKind::Place, &place);
    assert_eq!(row, "told the model the folder, system and date");
    assert!(
        !row.contains('/') && !row.contains(';'),
        "no path to cut and no list that a width could cut: {row}"
    );
    assert_eq!(
        said(NoteKind::Unattended, UNATTENDED),
        UNATTENDED.strip_prefix(NOTE_LEAD).unwrap_or(UNATTENDED),
        "a note that is already a person's sentence is its own words"
    );
}
