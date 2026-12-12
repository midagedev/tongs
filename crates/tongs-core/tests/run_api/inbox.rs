#![cfg(test)]
//! The inbox in the run (design §7.8): a message that waits or arrives while the run works is written as a `message` note
//! at a turn boundary, once, whatever happens to the run after; a line that is not a message is refused by name and
//! skipped; an ending run that finds a message goes on, once; the journal says how far the file was read, so a reopened
//! session reads on from there.
//!
//! The seat is a script: a line becomes readable when the engine has seen a given number of requests, so "arrives while
//! a turn runs" is the order of two events, never a sleep (R42).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tongs_core::BoxFuture;
use tongs_core::clock::FixedClock;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, InboxEntry, InboxEvent, InboxPath, NoteKind};
use tongs_core::events::Event;
use tongs_core::inbox::{
    Cause, Inbox, InboxError, Item, Letter, Offset, Sender, Standing, Start, framed, standing,
};
use tongs_core::journal::Journal;
use tongs_core::run::{Limits, Session, SessionSpec, Stop, UserInput};
use tongs_core::speed::{Decode, Pace, Prefill, Rate, Speed, Told};
use tongs_core::units::{Millis, Tokens};

use super::support::{Rig, Scripted, Step, drain, http, kinds, rig};

/// A line of the script: readable once the engine has seen `after` requests.
struct Line {
    after: usize,
    bytes: Vec<u8>,
}

/// An inbox that grows as the engine is asked: the lines whose time has come, in order, are its file.
struct Mailbag {
    path: InboxPath,
    engine: Arc<Scripted>,
    lines: Vec<Line>,
}

fn letter(from: &str, text: &str) -> Vec<u8> {
    Letter::new(Sender::new(from).unwrap(), text)
        .unwrap()
        .line()
}

impl Mailbag {
    fn new(rig: &Rig, lines: Vec<(usize, Vec<u8>)>) -> Arc<Self> {
        Arc::new(Self {
            path: InboxPath::new("/launcher/inbox.jsonl").unwrap(),
            engine: Arc::clone(&rig.engine),
            lines: lines
                .into_iter()
                .map(|(after, bytes)| Line { after, bytes })
                .collect(),
        })
    }

    /// The file as it is now.
    fn file(&self) -> Vec<u8> {
        let seen = self.engine.seen().len();
        self.lines
            .iter()
            .filter(|line| line.after <= seen)
            .flat_map(|line| line.bytes.clone())
            .collect()
    }
}

impl Inbox for Mailbag {
    fn path(&self) -> &InboxPath {
        &self.path
    }

    fn fetch(&self, from: Offset) -> BoxFuture<'_, Result<Vec<Item>, InboxError>> {
        Box::pin(async move {
            let file = self.file();
            let mut items = Vec::new();
            let mut at = usize::try_from(from.get()).unwrap();
            while let Some(rest) = file.get(at..) {
                let Some(newline) = rest.iter().position(|byte| *byte == b'\n') else {
                    break;
                };
                items.push(Item {
                    end: Offset::new((at + newline + 1) as u64),
                    bytes: (newline + 1) as u64,
                    what: Letter::parse(&rest[..newline]),
                });
                at += newline + 1;
            }
            Ok(items)
        })
    }

    fn end(&self) -> BoxFuture<'_, Result<Offset, InboxError>> {
        Box::pin(async move { Ok(Offset::new(self.file().len() as u64)) })
    }
}

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

fn token() -> CancellationToken {
    CancellationToken::new()
}

/// The `message` notes of a session's journal: who, where its line ends, and the text the model read.
async fn notes(rig: &Rig, session: &Session) -> Vec<(String, u64, String)> {
    rig.entries(session.id())
        .await
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Note(note) = &entry.body
                && note.note == NoteKind::Message
            {
                let mail = note.mail.as_ref().unwrap();
                Some((mail.from.to_string(), mail.offset.get(), note.text.clone()))
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn a_message_that_arrives_while_a_turn_runs_is_delivered_at_the_next_boundary_once() {
    let rig = rig().build(vec![
        Step::reply(&["Looking."]).calls(&[("c1", "read")]),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let line = letter("lead", "stop after the tests");
    let bag = Mailbag::new(&rig, vec![(1, line.clone())]);
    session.attach_inbox(bag, Start::Beginning).await.unwrap();
    let mut events = session.events();

    let end = session.prompt(typed("Fix it."), token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));

    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "inbox",
            "user",
            "assistant",
            "tool",
            "note",
            "assistant"
        ],
        "the note comes after the first turn's result, before the second request"
    );
    let seen = rig.engine.seen();
    assert!(
        !seen[0].last.contains("stop after the tests"),
        "the first request was built before the message arrived: {}",
        seen[0].last
    );
    assert!(
        seen[1].last.contains("stop after the tests") && seen[1].last.contains("lead"),
        "the second carries the message and its sender: {}",
        seen[1].last
    );
    assert_eq!(
        notes(&rig, &session).await,
        [(
            "lead".to_owned(),
            line.len() as u64,
            framed(&Sender::new("lead").unwrap(), "stop after the tests")
        )],
        "one note, with the position just past its line"
    );
    let events = drain(&mut events);
    let received: Vec<_> = events
        .iter()
        .filter_map(|event| {
            if let Event::Received { from, text, .. } = event {
                Some((from.to_string(), text.to_string()))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        received,
        [("lead".to_owned(), "stop after the tests".to_owned())],
        "one `received` event, with the sender's own text"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Noted { .. })),
        "the message is not also a `noted` event"
    );
    rig.path_is_whole(session.id()).await;
}

#[tokio::test]
async fn a_message_already_waiting_joins_the_first_request() {
    let rig = rig().build(vec![Step::reply(&["Ok."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let bag = Mailbag::new(&rig, vec![(0, letter("lead", "use just"))]);
    session.attach_inbox(bag, Start::Beginning).await.unwrap();
    session.prompt(typed("Fix it."), token()).await.unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        seen[0].messages, 1,
        "the note joins the prompt's user message: no message of its own"
    );
    assert!(seen[0].last.contains("use just"), "{}", seen[0].last);
}

#[tokio::test]
async fn a_run_that_would_end_goes_on_when_a_message_arrived_and_the_check_is_once() {
    let rig = rig().build(vec![
        Step::reply(&["Done."]),
        Step::reply(&["Going on."]),
        Step::reply(&["never asked"]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let bag = Mailbag::new(&rig, vec![(1, letter("lead", "one more thing"))]);
    session.attach_inbox(bag, Start::Beginning).await.unwrap();
    let end = session.prompt(typed("Fix it."), token()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "the answer that made no call was not the end: the message turned it into a second turn"
    );
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "inbox", "user", "assistant", "note", "assistant"],
    );
    assert_eq!(
        rig.engine.seen().len(),
        2,
        "and the second end found nothing, so it ended"
    );
    assert_eq!(notes(&rig, &session).await.len(), 1, "delivered once");
}

#[tokio::test]
async fn a_run_without_a_message_ends_at_its_answer_with_one_request() {
    let rig = rig().build(vec![Step::reply(&["Done."]), Step::reply(&["never asked"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let bag = Mailbag::new(&rig, vec![]);
    session.attach_inbox(bag, Start::Beginning).await.unwrap();
    let end = session.prompt(typed("Fix it."), token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert_eq!(rig.engine.seen().len(), 1);
}

#[tokio::test]
async fn at_the_turn_limit_a_message_waits_for_the_next_run_and_is_delivered_there() {
    let rig = rig()
        .limits(Limits {
            turns: 1,
            ..Limits::default()
        })
        .build(vec![Step::reply(&["Done."]), Step::reply(&["Got it."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let bag = Mailbag::new(&rig, vec![(1, letter("lead", "also this"))]);
    session.attach_inbox(bag, Start::Beginning).await.unwrap();
    let end = session.prompt(typed("Fix it."), token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));
    assert!(
        notes(&rig, &session).await.is_empty(),
        "no turn was left to answer it, so it was not taken"
    );
    session.prompt(typed("Go on."), token()).await.unwrap();
    assert_eq!(
        notes(&rig, &session).await.len(),
        1,
        "the next run took it at its first boundary"
    );
    assert!(rig.engine.seen()[1].last.contains("also this"));
}

#[tokio::test]
async fn a_line_that_is_not_a_message_is_refused_by_name_and_the_next_good_one_arrives() {
    let rig = rig().build(vec![Step::reply(&["Ok."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let junk = b"this is not json\n".to_vec();
    let good = letter("lead", "the real one");
    let bag = Mailbag::new(&rig, vec![(0, junk.clone()), (0, good.clone())]);
    session.attach_inbox(bag, Start::Beginning).await.unwrap();
    let mut events = session.events();
    session.prompt(typed("Fix it."), token()).await.unwrap();

    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "inbox", "user", "inbox", "note", "assistant"],
        "the refusal is a side entry, then the good line is a note"
    );
    let EntryBody::Inbox(InboxEntry {
        event:
            InboxEvent::Refused {
                offset,
                bytes,
                cause,
            },
    }) = &entries[3].body
    else {
        panic!("a refused record");
    };
    assert_eq!(
        (offset.get(), *bytes, *cause),
        (junk.len() as u64, junk.len() as u64, Cause::NotAMessage)
    );
    let refused: Vec<String> = drain(&mut events)
        .iter()
        .filter_map(|event| {
            if let Event::InboxRefused { refusal, .. } = event {
                Some(refusal.name().unwrap().to_owned())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(refused, ["inbox_line_not_a_message"]);
    assert_eq!(
        notes(&rig, &session).await[0].1,
        (junk.len() + good.len()) as u64,
        "the note's position is past both lines"
    );
}

#[tokio::test]
async fn a_reopened_session_reads_on_from_the_journals_position_and_repeats_nothing() {
    let rig = rig()
        .limits(Limits {
            turns: 1,
            ..Limits::default()
        })
        .build(vec![Step::reply(&["First."]), Step::reply(&["Second."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let id = session.id();
    let first = letter("lead", "first");
    let second = letter("lead", "second");
    let bag = Mailbag::new(&rig, vec![(0, first.clone()), (1, second.clone())]);
    session
        .attach_inbox(Arc::clone(&bag) as Arc<dyn Inbox>, Start::Beginning)
        .await
        .unwrap();
    session.prompt(typed("Go."), token()).await.unwrap();
    assert_eq!(notes(&rig, &session).await.len(), 1);
    drop(session);

    let reopened = rig.harness.open_session(&id).await.unwrap();
    reopened.attach_inbox(bag, Start::Beginning).await.unwrap();
    reopened.prompt(typed("Again."), token()).await.unwrap();
    let delivered: Vec<String> = notes(&rig, &reopened)
        .await
        .into_iter()
        .map(|(_, _, text)| text)
        .collect();
    assert_eq!(
        delivered,
        [
            framed(&Sender::new("lead").unwrap(), "first"),
            framed(&Sender::new("lead").unwrap(), "second")
        ],
        "each line once, in order, across the reopen"
    );
    let tree = Journal::view(rig.store.as_ref(), id).await.unwrap();
    let attached = tree
        .entries()
        .iter()
        .filter(|entry| {
            matches!(
                &entry.body,
                EntryBody::Inbox(InboxEntry {
                    event: InboxEvent::Attached { .. }
                })
            )
        })
        .count();
    assert_eq!(
        attached, 1,
        "the same file is recorded as attached once, not again at the reopen"
    );
    assert_eq!(
        standing(&tree),
        Standing::Attached {
            path: InboxPath::new("/launcher/inbox.jsonl").unwrap(),
            offset: Offset::new((first.len() + second.len()) as u64),
        }
    );
}

#[tokio::test]
async fn an_inbox_attached_at_the_end_leaves_what_was_there_to_whoever_wrote_it_for_another() {
    let rig = rig().build(vec![Step::reply(&["Ok."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let bag = Mailbag::new(&rig, vec![(0, letter("old", "for an earlier session"))]);
    session.attach_inbox(bag, Start::End).await.unwrap();
    session.prompt(typed("Go."), token()).await.unwrap();
    assert!(
        notes(&rig, &session).await.is_empty(),
        "a line before the attachment is not delivered"
    );
}

#[tokio::test]
async fn a_run_dropped_at_any_await_delivers_each_message_once_over_the_next_runs() {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    for polls in 1..40 {
        let rig = rig().build(vec![
            Step::reply(&["a"]),
            Step::reply(&["b"]),
            Step::reply(&["c"]),
            Step::reply(&["d"]),
        ]);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        let bag = Mailbag::new(
            &rig,
            vec![(0, letter("lead", "one")), (0, letter("lead", "two"))],
        );
        session.attach_inbox(bag, Start::Beginning).await.unwrap();
        let ended = {
            let mut cx = Context::from_waker(Waker::noop());
            let mut run = pin!(session.prompt(typed("Go."), token()));
            let mut ended = false;
            for _ in 0..polls {
                if let Poll::Ready(result) = run.as_mut().poll(&mut cx) {
                    result.unwrap();
                    ended = true;
                    break;
                }
            }
            ended
        };
        session.prompt(typed("Then."), token()).await.unwrap();
        let delivered: Vec<String> = notes(&rig, &session)
            .await
            .into_iter()
            .map(|(_, _, text)| text)
            .collect();
        assert_eq!(
            delivered,
            [
                framed(&Sender::new("lead").unwrap(), "one"),
                framed(&Sender::new("lead").unwrap(), "two"),
            ],
            "dropped after {polls} polls: each line delivered once, in order"
        );
        if ended {
            break;
        }
    }
}

/// A mailbag that counts its reads and, at each one, lets `cost` pass on the clock seat: an inbox that is slow to read.
struct Counted {
    bag: Arc<Mailbag>,
    reads: AtomicUsize,
    clock: Arc<FixedClock>,
    cost: Millis,
}

impl Counted {
    fn new(rig: &Rig, bag: Arc<Mailbag>, cost: u64) -> Arc<Self> {
        Arc::new(Self {
            bag,
            reads: AtomicUsize::new(0),
            clock: Arc::clone(&rig.clock),
            cost: Millis::new(cost),
        })
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl Inbox for Counted {
    fn path(&self) -> &InboxPath {
        self.bag.path()
    }

    fn fetch(&self, from: Offset) -> BoxFuture<'_, Result<Vec<Item>, InboxError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.clock.advance(self.cost);
        self.bag.fetch(from)
    }

    fn end(&self) -> BoxFuture<'_, Result<Offset, InboxError>> {
        self.bag.end()
    }
}

/// The run of a call and then an answer, with a message that appears once the engine has been asked `after` times:
/// the requests the engine saw (the last text of each), the waits the timer was asked for, the reads of the inbox and
/// the `message` notes delivered.
async fn run_with_mail(steps: Vec<Step>, after: usize) -> Mailed {
    let rig = rig().build(steps);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let bag = Mailbag::new(&rig, vec![(after, letter("lead", "stop after the tests"))]);
    let inbox = Counted::new(&rig, bag, 0);
    session
        .attach_inbox(Arc::clone(&inbox) as Arc<dyn Inbox>, Start::Beginning)
        .await
        .unwrap();
    session.prompt(typed("Fix it."), token()).await.unwrap();
    Mailed {
        seen: rig
            .engine
            .seen()
            .into_iter()
            .map(|seen| seen.last)
            .collect(),
        waits: rig.timer.slept(),
        reads: inbox.reads(),
        notes: notes(&rig, &session).await,
        kinds: kinds(&rig.entries(session.id()).await),
    }
}

/// What a run with mail did, as the engine, the timer, the inbox and the journal saw it.
struct Mailed {
    seen: Vec<String>,
    waits: Vec<Millis>,
    reads: usize,
    notes: Vec<(String, u64, String)>,
    kinds: Vec<&'static str>,
}

#[tokio::test]
async fn a_message_is_not_read_during_a_retry_wait_and_arrives_at_the_boundary_after_the_retried_request_is_answered()
 {
    // The message appears once the engine has been asked once: the first attempt, which a 429 refuses, so it appears
    // while the run waits 1 s to ask again. The inbox is read at a turn boundary and nowhere else: before each of the
    // two turns, and once at the end of the answer that made no call.
    let calls = || {
        vec![
            Step::reply(&["Looking."]).calls(&[("c1", "read")]),
            Step::reply(&["Done."]),
        ]
    };
    let mut retried = vec![Step::refuse(http(429, "rate_limit_error", None))];
    retried.extend(calls());
    let Mailed {
        seen,
        waits,
        reads,
        notes,
        kinds,
    } = run_with_mail(retried, 1).await;
    assert_eq!(
        waits,
        [Millis::new(1_000)],
        "the refused attempt was waited out"
    );
    assert_eq!(
        seen.len(),
        3,
        "the refused attempt, its retry, the next turn"
    );
    assert!(
        !seen[0].contains("stop after the tests") && !seen[1].contains("stop after the tests"),
        "the attempt and its retry are one request, built before the message was there: {seen:?}"
    );
    assert!(
        seen[2].contains("stop after the tests"),
        "the next boundary after the retried request was answered delivers it: {}",
        seen[2]
    );
    assert_eq!(notes.len(), 1, "once");
    assert_eq!(
        kinds,
        [
            "header",
            "inbox",
            "user",
            "assistant",
            "tool",
            "note",
            "assistant"
        ],
        "the note follows the retried request's answer and its result, before the next request"
    );
    assert_eq!(
        reads, 3,
        "before each of the two turns and at the end: the wait read nothing"
    );

    // The same run with nothing to retry reads as often.
    let plain = run_with_mail(calls(), 1).await;
    assert_eq!(plain.waits, [], "answered at once: no wait");
    assert_eq!(
        plain.reads, reads,
        "a retry changes the reads of the inbox by none"
    );
}

/// `tokens` at `milli` thousandths of a token a second.
fn pace(tokens: u64, milli: u64) -> Pace {
    Pace {
        tokens: Tokens::new(tokens),
        rate: Rate::try_from(milli).unwrap(),
    }
}

/// What the second turn of a run with `cost` ms of reading at each boundary measured: its speed, and how long after
/// the first answer the second was journaled.
async fn second_turn_with_reads_of(cost: u64) -> (Option<Speed>, u64) {
    let rig = rig().build(vec![
        Step::reply(&["Looking."]).calls(&[("c1", "read")]),
        Step::reply(&["Hel", "lo ", "you"])
            .paced(400, 100, 50)
            .completion(59)
            .told(Told {
                prefill: Some(Prefill(pace(14, 112_746))),
                decode: Some(pace(59, 47_232)),
            }),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let bag = Mailbag::new(&rig, vec![(1, letter("lead", "stop after the tests"))]);
    let inbox = Counted::new(&rig, bag, cost);
    session.attach_inbox(inbox, Start::Beginning).await.unwrap();
    let mut events = session.events();
    session.prompt(typed("Fix it."), token()).await.unwrap();
    let speeds: Vec<Option<Speed>> = drain(&mut events)
        .into_iter()
        .filter_map(|event| {
            if let Event::TurnEnded { speed, .. } = event {
                Some(speed)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(speeds.len(), 2, "two turns ended");
    let entries = rig.entries(session.id()).await;
    let answers: Vec<u64> = entries
        .iter()
        .filter(|entry| matches!(entry.body, EntryBody::Assistant(_)))
        .map(|entry| entry.at.get())
        .collect();
    (speeds[1], answers[1] - answers[0])
}

#[tokio::test]
async fn reading_the_inbox_at_a_boundary_is_outside_the_speed_of_the_request_that_follows() {
    // The read happens before the request is built, so it is before the send the first-token time and the wall count
    // from. A read that takes 5 s moves the second answer 5 s later and moves no figure of the speed.
    let (quick, quick_gap) = second_turn_with_reads_of(0).await;
    let (slow, slow_gap) = second_turn_with_reads_of(5_000).await;
    assert_eq!(
        slow_gap - quick_gap,
        // One read lies between the two answers: the boundary before turn 2. The one before turn 1 is ahead of the
        // first answer and the end check is behind the second.
        5_000,
        "the slow read passed on the clock between the two answers"
    );
    let expected = Speed {
        first_token: Some(Millis::new(400)),
        decode: Some(Decode::Server(pace(59, 47_232))),
        prompt: Some(Prefill(pace(14, 112_746))),
        wall: Millis::new(650),
    };
    assert_eq!(quick, Some(expected), "no cost: the figures of the script");
    assert_eq!(
        slow, quick,
        "5 s of reading changed no rate, no first-token time and no wall"
    );
}
