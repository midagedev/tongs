use tongs_core::entry::{Folder, FolderPath, HeadName, Standing};
use tongs_core::ids::SessionId;
use tongs_core::journal::JournalError;
use tongs_core::tree::{Listed, SessionCard};
use tongs_core::units::{Bytes, UnixMillis};
use tongs_core::workfolder::WorkFolder;

use super::{Admitted, Refused, Viewpoint, belongs_here, latest, line, utc};
use crate::app::tests::dir::TempDir;
use crate::args::Placing;
use crate::exit::Exit;
use crate::failure::Failure;

#[test]
fn an_instant_is_its_utc_date_and_minute() {
    assert_eq!(utc(0), "1970-01-01 00:00Z", "the epoch");
    // 2026-12-09 13:45:30.500 UTC.
    assert_eq!(utc(1_796_823_930_500), "2026-12-09 13:45Z");
    // A leap day: 2024-02-29 23:59 UTC.
    assert_eq!(utc(1_709_251_140_000), "2024-02-29 23:59Z");
    // The first minute of a year: 2000-01-01 00:00 UTC.
    assert_eq!(utc(946_684_800_000), "2000-01-01 00:00Z");
}

fn id(n: u8) -> SessionId {
    let mut bytes = [0; 16];
    bytes[15] = n;
    SessionId::from_bytes(bytes)
}

/// The folder the lists and `--continue` are run in.
fn here() -> WorkFolder {
    WorkFolder::new([std::env::temp_dir()]).unwrap()
}

/// The folder a session started in `here()` records.
fn mine() -> Folder {
    Folder::started_in(&here())
}

/// A folder some other session started in.
fn other() -> Folder {
    Folder::At(FolderPath::new("/work/other").unwrap())
}

/// The session number `n`, started in `folder`, last used at `at` ms, with `turns` turns.
fn started_in(folder: Folder, n: u8, at: u64, turns: u32) -> Listed {
    Listed {
        session: id(n),
        card: Ok(SessionCard {
            session: id(n),
            title: String::new(),
            last_activity: UnixMillis::new(at),
            entries: 1,
            heads: 1,
            active: HeadName::main(),
            turns,
            last_verdict: None,
            last_engine: None,
            left_started: false,
            pending: Bytes::default(),
            folder,
        }),
    }
}

/// The session number `n`, started in the folder the list is run in.
fn used(n: u8, at: u64, turns: u32) -> Listed {
    started_in(mine(), n, at, turns)
}

/// The session number `n`, whose journal cannot be read.
fn damaged(n: u8) -> Listed {
    Listed {
        session: id(n),
        card: Err(JournalError::Empty { session: id(n) }),
    }
}

/// What `latest` refuses with: how many sessions with turns belong to other folders, how many record none, and how many
/// journals could not be read.
#[derive(Debug, PartialEq, Eq)]
struct Counts {
    elsewhere: usize,
    unrecorded: usize,
    unreadable: usize,
}

const fn counts(elsewhere: usize, unrecorded: usize, unreadable: usize) -> Counts {
    Counts {
        elsewhere,
        unrecorded,
        unreadable,
    }
}

/// The session `latest` picks, or the counts its refusal carries.
fn picked(listed: &[Listed]) -> Result<SessionId, Counts> {
    latest(listed, &here())
        .map(Admitted::session)
        .map_err(|failure| {
            let Failure::NoSessionToContinue {
                elsewhere,
                unrecorded,
                unreadable,
            } = failure
            else {
                panic!("another failure: {failure}")
            };
            Counts {
                elsewhere,
                unrecorded,
                unreadable,
            }
        })
}

/// Every order the `n` places can be taken in.
fn orders(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    let mut all = Vec::new();
    for rest in orders(n - 1) {
        for at in 0..=rest.len() {
            let mut order = rest.clone();
            order.insert(at, n - 1);
            all.push(order);
        }
    }
    all
}

#[test]
fn the_session_continued_is_the_one_whose_journal_was_written_last_whatever_the_listing_order() {
    let listed = [used(1, 5_000, 1), used(2, 9_000, 1), used(3, 7_000, 1)];
    assert_eq!(picked(&listed), Ok(id(2)));
    let reversed = [used(3, 7_000, 1), used(2, 9_000, 1), used(1, 5_000, 1)];
    assert_eq!(
        picked(&reversed),
        Ok(id(2)),
        "the order of the store is not the order of use"
    );
}

#[test]
fn of_two_sessions_with_the_same_time_the_smaller_id_is_continued_in_whatever_order_they_come() {
    let sessions = [used(7, 4_000, 1), used(3, 9_000, 1), used(5, 9_000, 2)];
    for order in orders(3) {
        let listed: Vec<Listed> = order
            .iter()
            .map(|&place| {
                let n = [7, 3, 5][place];
                let (at, turns) = [(4_000, 1), (9_000, 1), (9_000, 2)][place];
                used(n, at, turns)
            })
            .collect();
        assert_eq!(
            picked(&listed),
            Ok(id(3)),
            "{order:?}: the tie goes to the smaller id"
        );
    }
    assert_eq!(picked(&sessions), Ok(id(3)));
}

#[test]
fn a_session_that_asked_nothing_is_never_continued_even_when_it_is_the_newest() {
    let listed = [used(1, 5_000, 1), used(2, 99_000, 0)];
    assert_eq!(
        picked(&listed),
        Ok(id(1)),
        "the empty one has nothing to go back to"
    );
}

#[test]
fn a_journal_that_cannot_be_read_is_passed_over_even_when_it_is_listed_first() {
    let listed = [damaged(9), used(1, 5_000, 1)];
    assert_eq!(picked(&listed), Ok(id(1)));
}

#[test]
fn only_a_session_started_in_this_folder_is_continued_whichever_is_newer_and_in_whatever_order_they_come()
 {
    // Two sessions of this folder (1 older, 2 newer) and two of another (3 the newest of all, 4 in between): the newest of
    // this folder's is the answer in every order the four are listed in, and the newest of the state directory is not.
    let all = || {
        [
            started_in(mine(), 1, 1_000, 1),
            started_in(mine(), 2, 5_000, 1),
            started_in(other(), 3, 9_000, 1),
            started_in(other(), 4, 7_000, 1),
        ]
    };
    for order in orders(4) {
        let mut pool = all().map(Some);
        let listed: Vec<Listed> = order
            .iter()
            .filter_map(|&place| pool[place].take())
            .collect();
        assert_eq!(listed.len(), 4);
        assert_eq!(
            picked(&listed),
            Ok(id(2)),
            "{order:?}: the newest session of this folder, not the newest of the state directory"
        );
    }
}

#[test]
fn a_session_of_another_folder_or_of_none_is_never_continued_and_the_refusal_counts_each_kind() {
    assert_eq!(
        picked(&[started_in(other(), 1, 9_000, 1)]),
        Err(counts(1, 0, 0)),
        "the only session is another folder's"
    );
    assert_eq!(
        picked(&[started_in(Folder::Unrecorded, 1, 9_000, 1)]),
        Err(counts(0, 1, 0)),
        "a journal that records no folder is not known to be this one's"
    );
    assert_eq!(
        picked(&[
            started_in(other(), 1, 9_000, 2),
            started_in(other(), 2, 8_000, 1),
            started_in(Folder::Unrecorded, 3, 7_000, 1),
            started_in(other(), 4, 6_000, 0),
            started_in(Folder::Unrecorded, 5, 5_000, 0),
            damaged(6),
        ]),
        Err(counts(2, 1, 1)),
        "each kind counted once; a session that asked nothing is none of them"
    );
    assert_eq!(
        picked(&[started_in(other(), 1, 9_000, 1), used(2, 1, 1)]),
        Ok(id(2)),
        "a session of this folder is found beside the others, however old"
    );
}

#[test]
fn with_nothing_to_continue_the_refusal_counts_the_journals_that_could_not_be_read() {
    assert_eq!(picked(&[]), Err(counts(0, 0, 0)));
    assert_eq!(
        picked(&[used(1, 5_000, 0)]),
        Err(counts(0, 0, 0)),
        "a session of no turns is not a session to continue"
    );
    assert_eq!(
        picked(&[damaged(1), used(2, 1, 0), damaged(3)]),
        Err(counts(0, 0, 2))
    );
    let refusal = latest(&[], &here()).err().map(|failure| failure.exit());
    assert_eq!(refusal, Some(Exit::Usage));
}

#[test]
fn a_recorded_folder_stands_here_only_as_the_same_text_and_is_otherwise_elsewhere_by_name() {
    let work = here();
    let this = work.start().unwrap();
    // (what the journal records, what it stands as).
    let table: [(Folder, &str); 7] = [
        (Folder::At(this.clone()), "here"),
        (Folder::Unrecorded, "unrecorded"),
        (other(), "elsewhere"),
        // A folder that does not exist is simply another one: nothing reads the disk, and the text stays as recorded.
        (
            Folder::At(FolderPath::new("/work/gone/for/good").unwrap()),
            "elsewhere",
        ),
        // Recorded text is compared as recorded: a trailing separator is another text (a recording never has one,
        // since it is written from a granted root, so this is a journal edited by hand).
        (
            Folder::At(FolderPath::new(format!("{this}/")).unwrap()),
            "elsewhere",
        ),
        // A folder inside this one, and the one that holds it, are not this one.
        (
            Folder::At(FolderPath::new(format!("{this}/inside")).unwrap()),
            "elsewhere",
        ),
        (Folder::At(FolderPath::new("/").unwrap()), "elsewhere"),
    ];
    for (recorded, expected) in table {
        let got = match recorded.standing(&work) {
            Standing::Here => "here",
            Standing::Elsewhere(_) => "elsewhere",
            Standing::Unrecorded => "unrecorded",
        };
        assert_eq!(got, expected, "recorded {recorded:?} against {this}");
    }
}

#[test]
fn the_list_line_names_the_folder_marks_this_one_and_writes_a_dash_where_none_is_recorded() {
    let work = here();
    let this = work.start().unwrap().to_string();
    let at = |listed: &Listed, home: Option<&str>| {
        line(
            listed,
            &Viewpoint {
                work: Some(&work),
                home,
            },
        )
    };
    let mine_line = at(&used(1, 1_000, 1), None);
    assert!(
        mine_line.contains(&format!("  -  {this} (here)  ")),
        "the folder this list is run in is marked: {mine_line}"
    );
    let elsewhere_line = at(&started_in(other(), 2, 1_000, 1), None);
    assert!(
        elsewhere_line.contains("  -  /work/other  ") && !elsewhere_line.contains("(here)"),
        "another folder is named and not marked: {elsewhere_line}"
    );
    let none_line = at(&started_in(Folder::Unrecorded, 3, 1_000, 1), None);
    assert!(
        none_line.contains("  -  -  (nothing asked yet)"),
        "a journal that records no folder has a dash, never a guess: {none_line}"
    );
    let under = at(&started_in(other(), 4, 1_000, 1), Some("/work"));
    assert!(
        under.contains("  ~/other  "),
        "a folder under the home folder is written from `~`, as the chat's header writes it: {under}"
    );
}

#[test]
fn a_list_run_where_the_current_folder_cannot_be_read_names_the_folders_and_marks_none() {
    let line = line(
        &used(1, 1_000, 1),
        &Viewpoint {
            work: None,
            home: None,
        },
    );
    assert!(
        line.contains(&format!("  -  {}  ", mine_text())) && !line.contains("(here)"),
        "no folder to compare with: the session's own is named, nothing is claimed to be this one: {line}"
    );
}

/// The text of the folder `mine()` records.
fn mine_text() -> String {
    here().start().unwrap().to_string()
}

/// The card of a session `listed` holds.
fn card_of(listed: &Listed) -> &SessionCard {
    listed.card.as_ref().expect("a readable session")
}

#[test]
fn a_session_is_admitted_by_its_own_folder_and_by_nothing_else_but_here() {
    let work = here();
    let mine = used(1, 1_000, 1);
    let admitted =
        Admitted::of(card_of(&mine), &work).expect("a session of this folder is admitted");
    assert_eq!(
        (admitted.session(), admitted.how()),
        (id(1), Placing::OnlyHere),
        "the check admits the session its card names, as checked"
    );
    let elsewhere = started_in(other(), 2, 1_000, 1);
    assert_eq!(
        Admitted::of(card_of(&elsewhere), &work),
        Err(Refused::Elsewhere(&FolderPath::new("/work/other").unwrap())),
        "another folder's session is refused, naming the folder it was started in"
    );
    let unrecorded = started_in(Folder::Unrecorded, 3, 1_000, 1);
    assert_eq!(
        Admitted::of(card_of(&unrecorded), &work),
        Err(Refused::Unrecorded),
        "a journal that records no folder is not known to belong here"
    );
    let anyway = Admitted::anyway(id(2));
    assert_eq!(
        (anyway.session(), anyway.how()),
        (id(2), Placing::HereAnyway),
        "`--here` is the one way round the check, and it says so in what it builds"
    );
    assert_ne!(
        anyway,
        Admitted::of(card_of(&started_in(mine_folder_of(&work), 2, 1, 1)), &work)
            .expect("admitted"),
        "the same session admitted by the check and by `--here` are not the same value: how it was admitted is part of it"
    );
}

/// The folder `work` starts in, as a journal records it.
fn mine_folder_of(work: &WorkFolder) -> Folder {
    Folder::started_in(work)
}

#[test]
fn continue_admits_the_session_it_found_as_checked() {
    let found = latest(&[used(1, 1_000, 1), used(2, 5_000, 1)], &here()).expect("a session");
    assert_eq!(
        (found.session(), found.how()),
        (id(2), Placing::OnlyHere),
        "`--continue` hands the opening a session admitted by the check, never a bare id"
    );
}

#[tokio::test]
async fn a_journal_that_cannot_be_read_is_the_opens_named_failure_and_not_a_pass() {
    let dir = TempDir::new("belongs-unreadable");
    let sessions = dir.path().join("sessions");
    let empty = id(7);
    std::fs::create_dir_all(sessions.join(empty.to_string())).unwrap();
    std::fs::write(sessions.join(empty.to_string()).join("journal.jsonl"), "").unwrap();
    for (what, session, expected) in [
        ("a journal with no whole line", empty, Exit::CantCreate),
        ("no journal at all", id(8), Exit::Usage),
    ] {
        let refused = belongs_here(&sessions, session, &here()).await;
        assert!(
            matches!(refused, Err(Failure::Open(_))),
            "{what}: the check cannot say the session belongs here, so the open's own refusal is the answer: {refused:?}"
        );
        assert_eq!(
            refused.err().map(|failure| failure.exit()),
            Some(expected),
            "{what}: and it is the exit code the open gives for the same journal ({expected:?})"
        );
    }
}

#[test]
fn the_list_line_is_one_inert_line_whatever_the_folder_and_the_title_hold() {
    let wild = Folder::At(FolderPath::new("/work/a\nb\x1b[2Jc").unwrap());
    let mut listed = started_in(wild, 1, 1_000, 1);
    if let Ok(card) = &mut listed.card {
        card.title = "red \x1b[31mtitle\x07".to_owned();
    }
    let work = here();
    let text = line(
        &listed,
        &Viewpoint {
            work: Some(&work),
            home: None,
        },
    );
    assert!(
        !text.chars().any(char::is_control),
        "a line break would make two lines of one session and an escape would reach the terminal: {text:?}"
    );
    assert!(
        text.contains("  /work/a\\nb\\u{1b}[2Jc  red \\u{1b}[31mtitle\\u{7}"),
        "the folder and the title are written out, through the one owner of that: {text}"
    );
}
