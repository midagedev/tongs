use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState};

use super::*;

/// The message a key of `code` and `modifiers` becomes, as crossterm decodes it.
fn converted(code: TermKey, modifiers: KeyModifiers) -> Option<Msg> {
    convert(TermEvent::Key(KeyEvent::new(code, modifiers)))
}

fn key(code: KeyCode, shift: bool, ctrl: bool, alt: bool) -> Msg {
    Msg::Key(Key {
        code,
        mods: Mods { shift, ctrl, alt },
    })
}

/// Fails unless the key crossterm reports as `code` with `modifiers` becomes `wanted`.
#[track_caller]
fn becomes(code: TermKey, modifiers: KeyModifiers, wanted: Msg, what: &str) {
    assert_eq!(converted(code, modifiers), Some(wanted), "{what}");
}

// Every key the UI binds, as crossterm reports it. Under the keyboard protocol's first level a terminal sends the
// chords as `CSI … u`, which crossterm decodes to the same code and modifiers a legacy terminal's bytes give (the pty
// test sends the real bytes); what these hold is that each of them becomes the one `Key` the UI binds.

#[test]
fn the_control_chords_become_the_control_keys_the_ui_binds() {
    let ctrl = KeyModifiers::CONTROL;
    for letter in ['c', 'd', 't', 'o', 'j', 'y', 'a', 'e'] {
        becomes(
            TermKey::Char(letter),
            ctrl,
            key(KeyCode::Char(letter), false, true, false),
            &format!("Ctrl-{letter}"),
        );
    }
}

#[test]
fn the_alt_chords_and_the_three_enters_become_the_keys_the_ui_binds() {
    let (none, alt, shift) = (KeyModifiers::NONE, KeyModifiers::ALT, KeyModifiers::SHIFT);
    for letter in ['b', 'f'] {
        becomes(
            TermKey::Char(letter),
            alt,
            key(KeyCode::Char(letter), false, false, true),
            &format!("Alt-{letter}"),
        );
    }
    becomes(
        TermKey::Enter,
        none,
        key(KeyCode::Enter, false, false, false),
        "Enter",
    );
    becomes(
        TermKey::Enter,
        alt,
        key(KeyCode::Enter, false, false, true),
        "Alt-Enter",
    );
    becomes(
        TermKey::Enter,
        shift,
        key(KeyCode::Enter, true, false, false),
        "Shift-Enter, which the protocol is for",
    );
}

#[test]
fn escape_the_arrows_tab_backspace_and_letters_become_the_keys_the_ui_binds() {
    let none = KeyModifiers::NONE;
    for (code, wanted, what) in [
        (TermKey::Esc, KeyCode::Esc, "Esc"),
        (TermKey::Tab, KeyCode::Tab, "Tab"),
        (TermKey::Backspace, KeyCode::Backspace, "Backspace"),
        (TermKey::Left, KeyCode::Left, "Left"),
        (TermKey::Right, KeyCode::Right, "Right"),
        (TermKey::Up, KeyCode::Up, "Up"),
        (TermKey::Down, KeyCode::Down, "Down"),
        (TermKey::Char('a'), KeyCode::Char('a'), "a letter"),
    ] {
        becomes(code, none, key(wanted, false, false, false), what);
    }
    becomes(
        TermKey::Char('Y'),
        KeyModifiers::SHIFT,
        key(KeyCode::Char('Y'), true, false, false),
        "a shifted letter",
    );
}

#[test]
fn a_key_release_is_not_a_key_and_a_press_or_a_repeat_is() {
    let event = |kind| {
        TermEvent::Key(KeyEvent {
            code: TermKey::Char('x'),
            modifiers: KeyModifiers::NONE,
            kind,
            state: KeyEventState::NONE,
        })
    };
    assert_eq!(
        convert(event(KeyEventKind::Release)),
        None,
        "a release must never be read as a second press (the protocol's later levels report them; the first does not)"
    );
    for kind in [KeyEventKind::Press, KeyEventKind::Repeat] {
        assert_eq!(
            convert(event(kind)),
            Some(key(KeyCode::Char('x'), false, false, false)),
            "{kind:?} is a key"
        );
    }
}

#[test]
fn a_paste_and_the_focus_reports_are_events_and_the_mouse_is_not() {
    assert_eq!(
        convert(TermEvent::Paste("two\nlines".to_owned())),
        Some(Msg::Paste {
            text: "two\nlines".to_owned()
        }),
        "a paste is one message"
    );
    assert_eq!(
        convert(TermEvent::FocusGained),
        Some(Msg::Focus { focused: true }),
        "focus in"
    );
    assert_eq!(
        convert(TermEvent::FocusLost),
        Some(Msg::Focus { focused: false }),
        "focus out"
    );
}

const SUPER: KeyModifiers = KeyModifiers::SUPER;
const HYPER: KeyModifiers = KeyModifiers::HYPER;
const META: KeyModifiers = KeyModifiers::META;

#[test]
fn a_chord_with_a_modifier_the_ui_has_no_name_for_is_no_key_alone_or_with_one_it_has() {
    // Under the keyboard protocol Cmd+J reaches the chat as `j` with SUPER. It is not the letter, and typing it would
    // put a `j` in the composer with no sign of why.
    let named = [
        (KeyModifiers::NONE, "alone"),
        (KeyModifiers::CONTROL, "with Ctrl"),
        (KeyModifiers::ALT, "with Alt"),
        (KeyModifiers::SHIFT, "with Shift"),
        (
            KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT,
            "with all three",
        ),
    ];
    for (bit, bit_name) in [(SUPER, "Super"), (HYPER, "Hyper"), (META, "Meta")] {
        for (with, with_name) in named {
            for code in [
                TermKey::Char('j'),
                TermKey::Enter,
                TermKey::Esc,
                TermKey::Up,
            ] {
                assert_eq!(
                    converted(code, bit | with),
                    None,
                    "{bit_name} {with_name} on {code:?} is no key"
                );
            }
        }
    }
    assert_eq!(
        converted(TermKey::Char('j'), SUPER | HYPER | META),
        None,
        "all three together"
    );
}

#[test]
fn a_modifier_bit_nothing_names_is_no_key_either() {
    // `from_bits_retain` keeps bits the type has no name for, as a later crossterm may give them one.
    for bits in [0b0100_0000, 0b1000_0000, 0b0100_0001] {
        let modifiers = KeyModifiers::from_bits_retain(bits);
        assert_eq!(
            converted(TermKey::Char('j'), modifiers),
            None,
            "{bits:#010b}"
        );
    }
}

#[test]
fn every_combination_of_the_six_named_modifiers_is_known_only_when_it_holds_the_three_the_ui_names()
{
    let named = [
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        SUPER,
        HYPER,
        META,
    ];
    let mut known = 0;
    for subset in 0_u32..(1 << named.len()) {
        let modifiers = named
            .iter()
            .enumerate()
            .filter(|(bit, _)| subset >> bit & 1 == 1)
            .fold(KeyModifiers::NONE, |all, (_, one)| all | *one);
        let wanted = if modifiers.intersects(SUPER | HYPER | META) {
            Modified::Unmodelled
        } else {
            known += 1;
            Modified::Known(Mods {
                shift: modifiers.contains(KeyModifiers::SHIFT),
                ctrl: modifiers.contains(KeyModifiers::CONTROL),
                alt: modifiers.contains(KeyModifiers::ALT),
            })
        };
        assert_eq!(modified(modifiers), wanted, "{modifiers:?}");
    }
    assert_eq!(known, 8, "the eight combinations of shift, ctrl and alt");
}

#[test]
fn the_lock_keys_are_no_modifiers() {
    // crossterm keeps caps lock and num lock in the event's state, so Ctrl-C with Num Lock on is still Ctrl-C.
    let event = TermEvent::Key(KeyEvent {
        code: TermKey::Char('c'),
        modifiers: KeyModifiers::CONTROL,
        kind: KeyEventKind::Press,
        state: KeyEventState::NUM_LOCK | KeyEventState::CAPS_LOCK,
    });
    assert_eq!(
        convert(event),
        Some(key(KeyCode::Char('c'), false, true, false))
    );
}

// The input thread's gate, with a thread of the tests' own in place of the terminal's reader: what the editor's
// hand-over relies on is that a park is answered only at the thread's checkpoint, that the thread reads nothing between
// the answer and the resume, and that a thread blocked in a send is not a deadlock for the loop that waits for it.

/// What the stand-in thread did, in order.
#[derive(Debug, PartialEq, Eq)]
enum Did {
    /// It came out of its checkpoint to read.
    Read,
    /// It came out of its checkpoint after a park, to drop what it had parsed and then read.
    Drained,
    /// The test's own mark, sent while the thread was parked.
    Mark,
}

/// A thread that does what the real one does at its checkpoint, and then waits for the test's `step` before it goes
/// round again (standing for a read in progress). It reports each turn on `did`.
fn thread_at(
    gate: &Arc<Gate>,
    did: std::sync::mpsc::Sender<Did>,
    step: std::sync::mpsc::Receiver<()>,
) -> JoinHandle<()> {
    let gate = Arc::clone(gate);
    std::thread::spawn(move || {
        loop {
            match gate.checkpoint() {
                Checkpoint::Stop => return,
                Checkpoint::Drain => {
                    if did.send(Did::Drained).is_err() {
                        return;
                    }
                }
                Checkpoint::Read => {
                    if did.send(Did::Read).is_err() {
                        return;
                    }
                }
            }
            if step.recv().is_err() {
                return;
            }
        }
    })
}

/// A wait the tests give a thread that must answer: it is a bound for a broken gate, never what decides a test.
const ANSWER: Duration = Duration::from_secs(30);

#[test]
fn a_park_is_answered_at_the_checkpoint_and_the_thread_reads_nothing_until_it_is_resumed() {
    let gate = Arc::new(Gate::new());
    let (did, log) = std::sync::mpsc::channel();
    let (step, steps) = std::sync::mpsc::channel();
    let thread = thread_at(&gate, did.clone(), steps);
    assert_eq!(log.recv().expect("the first turn"), Did::Read);
    // The thread is inside its turn (waiting for the test's step): it cannot answer.
    assert_eq!(
        gate.park_within(Duration::ZERO),
        None,
        "a thread in the middle of a read has not answered"
    );
    step.send(()).expect("the thread waits for a step");
    assert_eq!(
        gate.park_within(ANSWER),
        Some(Parked::Yes),
        "it answers at its next checkpoint"
    );
    assert_eq!(
        gate.park_within(Duration::ZERO),
        Some(Parked::Yes),
        "a second ask of a parked thread is the same answer"
    );
    did.send(Did::Mark).expect("the log is open");
    assert_eq!(
        log.recv().expect("the mark"),
        Did::Mark,
        "nothing the thread did sits between its answer and the mark: it reads nothing while parked"
    );
    gate.resume();
    assert_eq!(
        log.recv().expect("the resumed turn"),
        Did::Drained,
        "after a park the thread drops what it had parsed before it reads again"
    );
    step.send(()).expect("a step");
    assert_eq!(
        log.recv().expect("the next turn"),
        Did::Read,
        "and then reads as before"
    );
    gate.stop();
    drop(step);
    thread.join().expect("the thread ends");
}

#[test]
fn a_park_of_a_thread_that_has_ended_says_so_and_a_resume_of_one_that_reads_does_nothing() {
    let gate = Arc::new(Gate::new());
    let (did, log) = std::sync::mpsc::channel();
    let (step, steps) = std::sync::mpsc::channel();
    let thread = thread_at(&gate, did, steps);
    assert_eq!(log.recv().expect("the first turn"), Did::Read);
    gate.resume();
    assert_eq!(
        gate.park_within(Duration::ZERO),
        None,
        "a resume of a thread that was never parked changed nothing: it is still in its read"
    );
    drop(step);
    thread
        .join()
        .expect("the thread ends when its step is gone");
    gate.stop();
    assert_eq!(
        gate.park_within(Duration::ZERO),
        Some(Parked::Ended),
        "an ended thread cannot be parked"
    );
}

#[test]
fn a_thread_blocked_sending_to_a_full_queue_reaches_its_checkpoint_when_the_loop_takes_a_message() {
    // The loop that parks the thread is the queue's only reader: a park that waited without reading would never be
    // answered by a thread blocked in a send. The runtime's loop takes one message between its asks.
    let gate = Arc::new(Gate::new());
    let (sent, mut queue) = mpsc::channel::<u32>(1);
    let (about_to_block, announced) = std::sync::mpsc::channel();
    let own = Arc::clone(&gate);
    let thread = std::thread::spawn(move || {
        loop {
            match own.checkpoint() {
                Checkpoint::Stop => return,
                Checkpoint::Drain | Checkpoint::Read => {}
            }
            // The queue holds one: the first send fills it, and the second cannot return until the loop takes one.
            if sent.blocking_send(1).is_err()
                || about_to_block.send(()).is_err()
                || sent.blocking_send(2).is_err()
            {
                return;
            }
        }
    });
    announced
        .recv()
        .expect("the thread is about to send into the full queue");
    assert_eq!(
        gate.park_within(Duration::ZERO),
        None,
        "a thread that cannot finish its send cannot answer: it is not at its checkpoint"
    );
    assert_eq!(
        queue.try_recv().ok(),
        Some(1),
        "the loop takes the first message"
    );
    assert_eq!(
        gate.park_within(ANSWER),
        Some(Parked::Yes),
        "the send went through, and the thread answered at its checkpoint"
    );
    assert_eq!(
        queue.try_recv().ok(),
        Some(2),
        "and it read nothing after: what it sent last is the last thing in the queue"
    );
    assert!(
        queue.try_recv().is_err(),
        "nothing more was sent while it is parked"
    );
    gate.stop();
    drop(queue);
    thread.join().expect("the thread ends");
}
