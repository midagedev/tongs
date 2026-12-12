use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tongs_core::entry::{Folder, FolderPath, HeadName, Standing};
use tongs_core::ids::SessionId;
use tongs_core::journal::JournalError;

use tongs_core::BoxFuture;
use tongs_core::clock::FixedClock;
use tongs_core::entry::{Entry, EntryBody, HeaderEntry, Origin, UserEntry, Why};
use tongs_core::ids::{Ids as _, SeqIds};
use tongs_core::journal::Journal;
use tongs_core::store::{
    DirStore, Durability, Holder, Holding, MemStore, Store, StoreError, StoreLock,
};
use tongs_core::tree::{Listed, SessionCard};
use tongs_core::units::{Bytes, UnixMillis};
use tongs_core::wire::WireProfile;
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
            unanswered: false,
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
        .map(|admitted| admitted.session())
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
            Holding::Free,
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
        Holding::Free,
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
    let anyway = Admitted::anyway(id(2), &work);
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
        let refused = belongs_here(
            &DirStore::new(&sessions, Holder::fixed(1)),
            session,
            &here(),
        )
        .await;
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
        Holding::Free,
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

/// A store that counts what is read through it, over a `MemStore`: the reads of a whole journal, the reads of a first
/// line, and the bytes that came back from either.
#[derive(Default)]
struct Counting {
    inner: MemStore,
    whole: AtomicUsize,
    first: AtomicUsize,
    bytes: AtomicUsize,
}

impl Store for Counting {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.create(id, lines)
    }

    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            let bytes = self.inner.read(id).await?;
            self.whole.fetch_add(1, Ordering::Relaxed);
            self.bytes.fetch_add(bytes.len(), Ordering::Relaxed);
            Ok(bytes)
        })
    }

    fn read_first_line<'a>(
        &'a self,
        id: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            let line = self.inner.read_first_line(id).await?;
            self.first.fetch_add(1, Ordering::Relaxed);
            self.bytes.fetch_add(line.len(), Ordering::Relaxed);
            Ok(line)
        })
    }

    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.append(id, lines, durability)
    }

    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.truncate(id, len)
    }

    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        self.inner.lock(id)
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        self.inner.list()
    }
}

/// The journal of session `n` started in `work`'s folder with `entries` user messages after its header, as lines.
fn journal_of(n: u8, work: &WorkFolder, entries: usize) -> (Vec<u8>, usize) {
    let ids = SeqIds::new();
    let mut lines = Vec::new();
    let header = Entry {
        id: ids.entry(),
        parent: None,
        at: UnixMillis::new(1),
        body: EntryBody::Header(HeaderEntry {
            system: format!("session {n}"),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::started_in(work),
        }),
    };
    header.write_line(&mut lines).unwrap();
    let header_len = lines.len();
    let mut parent = header.id;
    for at in 0..entries {
        let entry = Entry {
            id: ids.entry(),
            parent: Some(parent),
            at: UnixMillis::new(2 + u64::try_from(at).unwrap()),
            body: EntryBody::User(UserEntry {
                text: format!("message number {at}"),
                origin: Origin::Typed,
                image: None,
            }),
        };
        entry.write_line(&mut lines).unwrap();
        parent = entry.id;
    }
    (lines, header_len)
}

#[tokio::test]
async fn a_journal_of_ten_thousand_entries_is_admitted_by_reading_its_first_line() {
    let work = here();
    let (lines, header_len) = journal_of(1, &work, 10_000);
    let store = Counting::default();
    store.create(&id(1), &lines).await.unwrap();

    let admitted = belongs_here(&store, id(1), &work)
        .await
        .expect("a session of this folder is admitted");
    assert_eq!(
        (admitted.session(), admitted.how()),
        (id(1), Placing::OnlyHere),
        "the session the check was asked about, as checked"
    );
    assert_eq!(
        (
            store.whole.load(Ordering::Relaxed),
            store.first.load(Ordering::Relaxed),
            store.bytes.load(Ordering::Relaxed)
        ),
        (0, 1, header_len),
        "the store was asked for one line and gave back the header's bytes and no more, of a journal of {} bytes",
        lines.len()
    );

    // The instrument counts a whole read: the viewer's read of the same journal is one read of every byte.
    Journal::view(&store, id(1)).await.unwrap();
    assert_eq!(
        (
            store.whole.load(Ordering::Relaxed),
            store.bytes.load(Ordering::Relaxed)
        ),
        (1, header_len + lines.len()),
        "a journal read in full is counted as one"
    );
}

#[tokio::test]
async fn a_journal_with_a_damaged_later_line_is_admitted_here_and_refused_by_the_open_in_its_own_words()
 {
    let work = here();
    let (mut lines, _) = journal_of(2, &work, 2);
    lines.extend_from_slice(b"this line is not an entry\n");
    let store = Arc::new(MemStore::new());
    store.create(&id(2), &lines).await.unwrap();

    let admitted = belongs_here(&*store, id(2), &work).await;
    assert!(
        admitted.is_ok(),
        "the folder check reads the header and says nothing of the lines after it: {admitted:?}"
    );
    let opened = Journal::open(
        Arc::clone(&store) as Arc<dyn Store>,
        id(2),
        &FixedClock::new(UnixMillis::new(9)),
        &SeqIds::new(),
    )
    .await;
    assert!(
        matches!(
            opened,
            Err(JournalError::Format(
                tongs_core::entry::FormatError::Malformed { line: 4, .. }
            ))
        ),
        "the open refuses it at the damaged line, as it always did: {:?}",
        opened.map(|_| ())
    );
}

#[tokio::test]
async fn a_journal_whose_header_is_torn_or_not_a_header_is_the_opens_failure_and_not_a_pass() {
    let work = here();
    let (lines, header_len) = journal_of(3, &work, 1);
    let store = MemStore::new();
    // The first line without its newline: nothing whole is in the journal.
    store
        .create(&id(3), &lines[..header_len - 1])
        .await
        .unwrap();
    // A first line that is an entry but no header.
    let user_first = &lines[header_len..];
    store.create(&id(4), user_first).await.unwrap();
    for (what, session) in [
        ("a torn header", id(3)),
        ("a first entry that is no header", id(4)),
    ] {
        let refused = belongs_here(&store, session, &work).await;
        assert!(
            matches!(refused, Err(Failure::Open(_))),
            "{what}: the open's own refusal is the answer: {refused:?}"
        );
    }
}

#[tokio::test]
async fn a_session_whose_first_line_is_past_the_bound_is_refused_with_the_way_out_that_names_here()
{
    // A header written by a host that bounds nothing: its system text alone is the bound, so its line is over it. The
    // open reads the whole journal, so `--here` opens it; the folder check reads one line, and cannot.
    let work = here();
    let ids = SeqIds::new();
    let header = Entry {
        id: ids.entry(),
        parent: None,
        at: UnixMillis::new(1),
        body: EntryBody::Header(HeaderEntry {
            system: "x".repeat(usize::try_from(tongs_core::store::FIRST_LINE_MAX.get()).unwrap()),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::started_in(&work),
        }),
    };
    let mut lines = Vec::new();
    header.write_line(&mut lines).unwrap();
    let store = Arc::new(MemStore::new());
    store.create(&id(5), &lines).await.unwrap();

    let refused = belongs_here(&*store, id(5), &work).await;
    let Err(failure) = refused else {
        panic!("a first line over the bound is not admitted by the folder check");
    };
    assert!(
        matches!(
            &failure,
            Failure::FirstLineTooLong { session, bound }
                if *session == id(5) && *bound == tongs_core::store::FIRST_LINE_MAX
        ),
        "the refusal is its own, not the open's: {failure:?}"
    );
    let text = failure.to_string();
    assert!(
        text.starts_with("session_first_line_too_long: ") && text.contains("pass --here"),
        "the way out is the flag that opens it anyway: {text}"
    );
    assert_eq!(
        failure.exit(),
        Exit::Usage,
        "a flag is the way out, so it is a usage refusal"
    );

    let opened = Journal::open(
        Arc::clone(&store) as Arc<dyn Store>,
        id(5),
        &FixedClock::new(UnixMillis::new(9)),
        &SeqIds::new(),
    )
    .await;
    assert!(
        opened.is_ok(),
        "what the refusal promises: the open `--here` makes reads the whole journal and takes it: {:?}",
        opened.map(|_| ())
    );
}

#[test]
fn a_call_with_no_result_is_worded_by_what_the_lock_says_and_a_settled_one_by_nothing() {
    let work = here();
    let viewpoint = Viewpoint {
        work: Some(&work),
        home: None,
    };
    let mut open = used(1, 1_000, 1);
    if let Ok(card) = &mut open.card {
        card.unanswered = true;
    }
    for (lock, words) in [
        (Holding::Free, "(a call was running when its run ended)"),
        (Holding::Held, "(a call is running)"),
        (Holding::Unreadable, "(a call has no result yet)"),
    ] {
        let text = line(&open, lock, &viewpoint);
        assert!(text.ends_with(words), "{lock:?}: {text}");
    }
    let settled = used(2, 1_000, 1);
    for lock in [Holding::Free, Holding::Held, Holding::Unreadable] {
        let text = line(&settled, lock, &viewpoint);
        assert!(
            !text.contains("(a call"),
            "every call answered, whatever the lock says ({lock:?}): {text}"
        );
    }
}
