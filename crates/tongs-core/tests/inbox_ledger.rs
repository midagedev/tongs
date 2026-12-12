#![cfg(test)]
//! What a session's journal says of every inbox it was attached to (`Ledger`, design §7.8): the fold of the three
//! records that place a position, on a tree written by hand, so each reading of a record is its own case.

use std::sync::Arc;

use tongs_core::clock::{Clock, FixedClock};
use tongs_core::entry::{
    Entry, EntryBody, Folder, HeaderEntry, InboxEntry, InboxEvent, InboxPath, NoteEntry, Why,
};
use tongs_core::ids::{Ids, SeqIds};
use tongs_core::inbox::{Attach, Cause, Ledger, Mail, Offset, Reading, Sender, Standing, standing};
use tongs_core::tree::Tree;
use tongs_core::units::UnixMillis;
use tongs_core::wire::WireProfile;

fn path(name: &str) -> InboxPath {
    InboxPath::new(format!("/launcher/{name}.jsonl")).unwrap()
}

fn at(offset: u64) -> Offset {
    Offset::new(offset)
}

/// The records `steps` make, one after the other on the path, under a header.
fn tree_of(steps: &[Step]) -> Tree {
    let ids = SeqIds::new();
    let clock = FixedClock::new(UnixMillis::new(1_765_000_000_000));
    let root = Entry {
        id: ids.entry(),
        parent: None,
        at: clock.now(),
        body: EntryBody::Header(HeaderEntry {
            system: "s".into(),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::Unrecorded,
        }),
    };
    let mut tip = root.id;
    let mut tree = Tree::new(Arc::new(root)).unwrap();
    for step in steps {
        let body = match step {
            Step::Attached(name, offset) => EntryBody::Inbox(InboxEntry {
                event: InboxEvent::Attached {
                    path: path(name),
                    offset: at(*offset),
                },
            }),
            Step::Message(offset) => EntryBody::Note(NoteEntry::message(
                "hello",
                Mail {
                    from: Sender::new("lead").unwrap(),
                    offset: at(*offset),
                },
            )),
            Step::Refused(offset) => EntryBody::Inbox(InboxEntry {
                event: InboxEvent::Refused {
                    offset: at(*offset),
                    bytes: 1,
                    cause: Cause::NotAMessage,
                },
            }),
        };
        // A message is a note on the path; an `inbox` record is a side entry, which nothing hangs off.
        let on_path = matches!(step, Step::Message(_));
        let entry = Entry {
            id: ids.entry(),
            parent: Some(tip),
            at: clock.now(),
            body,
        };
        if on_path {
            tip = entry.id;
        }
        tree.push(Arc::new(entry)).unwrap();
    }
    tree
}

/// A record of the journal that places a position.
enum Step {
    /// The session is attached to the file called `.0`, reading from `.1`.
    Attached(&'static str, u64),
    /// A message note whose line ends at `.0`.
    Message(u64),
    /// A refused line that ends at `.0`.
    Refused(u64),
}

fn reading(name: &str, offset: u64) -> Reading {
    Reading {
        path: path(name),
        offset: at(offset),
    }
}

#[test]
fn a_journal_with_no_attachment_has_no_file_and_a_line_read_before_one_places_nothing() {
    let none = tree_of(&[]);
    assert_eq!(Ledger::of(&none), Ledger::Unattached);
    let early = tree_of(&[Step::Message(40), Step::Refused(60)]);
    assert_eq!(
        Ledger::of(&early),
        Ledger::Unattached,
        "a record that reads a line before any attachment is left out"
    );
    assert_eq!(Ledger::Unattached.attach(&path("a")), Attach::First);
}

#[test]
fn a_line_read_moves_the_file_the_session_was_attached_to_and_no_other() {
    let tree = tree_of(&[
        Step::Attached("a", 0),
        Step::Message(10),
        Step::Refused(25),
        Step::Attached("b", 7),
        Step::Message(30),
    ]);
    assert_eq!(
        Ledger::of(&tree),
        Ledger::Attached {
            current: reading("b", 30),
            earlier: vec![reading("a", 25)],
        },
        "A stays where its last line left it while B is read"
    );
    assert_eq!(
        standing(&tree),
        Standing::Attached {
            path: path("b"),
            offset: at(30),
        }
    );
}

#[test]
fn a_file_the_session_was_attached_to_before_resumes_and_the_current_one_and_a_new_one_do_not() {
    let tree = tree_of(&[
        Step::Attached("a", 0),
        Step::Message(10),
        Step::Attached("b", 0),
    ]);
    let ledger = Ledger::of(&tree);
    assert_eq!(ledger.attach(&path("b")), Attach::Current);
    assert_eq!(
        ledger.attach(&path("a")),
        Attach::Resumes(at(10)),
        "A was read to 10 before B was attached"
    );
    assert_eq!(ledger.attach(&path("c")), Attach::First);
}

#[test]
fn going_back_to_a_file_makes_it_current_again_and_keeps_every_file_once() {
    let tree = tree_of(&[
        Step::Attached("a", 0),
        Step::Message(10),
        Step::Attached("b", 0),
        Step::Message(5),
        Step::Attached("a", 10),
        Step::Message(20),
        Step::Attached("c", 0),
    ]);
    assert_eq!(
        Ledger::of(&tree),
        Ledger::Attached {
            current: reading("c", 0),
            earlier: vec![reading("b", 5), reading("a", 20)],
        },
        "each file appears once, A at the position its second stay ended"
    );
}
