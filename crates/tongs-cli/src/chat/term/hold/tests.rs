use std::sync::{Arc, Mutex};

use super::*;

/// Whether `error` is the refusal of a write to a terminal that is handed over.
fn is_handed_over(error: &io::Error) -> bool {
    matches!(error.get_ref(), Some(inner) if inner.is::<HandedOver>())
}

/// The terminal's attributes as the fake models them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Attr {
    /// As the shell gave them: what the chat found when it started.
    #[default]
    Cooked,
    /// What raw mode sets.
    Raw,
    /// What a program that was killed in the middle of its work left (not the chat's, and not raw mode's).
    Left,
}

/// What a fake terminal was asked, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Asked {
    Wrote(Vec<u8>),
    RawOn,
    RawOff,
    FlushInput,
    /// The attributes were read.
    Cooked,
    /// The attributes were set to these.
    Restore(Attr),
}

/// A terminal that records, and can be told to fail its writes. Its attributes behave as crossterm's raw mode does to a
/// real terminal's: entering raw mode remembers what it finds as the attributes to restore (unless it is on already),
/// and leaving it sets them and forgets them.
#[derive(Default)]
struct Fake {
    log: Arc<Mutex<Vec<Asked>>>,
    fails: bool,
    attributes: Mutex<Attr>,
    prior: Mutex<Option<Attr>>,
}

impl Fake {
    fn log(&self) -> Vec<Asked> {
        self.log.lock().map(|log| log.clone()).unwrap_or_default()
    }

    fn bytes(&self) -> Vec<u8> {
        self.log()
            .into_iter()
            .flat_map(|asked| match asked {
                Asked::Wrote(bytes) => bytes,
                Asked::RawOn
                | Asked::RawOff
                | Asked::FlushInput
                | Asked::Cooked
                | Asked::Restore(_) => Vec::new(),
            })
            .collect()
    }

    /// The attributes the terminal has now.
    fn attributes(&self) -> Attr {
        self.attributes.lock().map(|attr| *attr).unwrap_or_default()
    }

    /// What a program running on the terminal does to its attributes.
    fn left(&self, attr: Attr) {
        if let Ok(mut attributes) = self.attributes.lock() {
            *attributes = attr;
        }
    }
}

impl Tty for Fake {
    type Cooked = Attr;

    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        if self.fails {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        // As the real one: no bytes, no write(2).
        if bytes.is_empty() {
            return Ok(());
        }
        if let Ok(mut log) = self.log.lock() {
            log.push(Asked::Wrote(bytes.to_vec()));
        }
        Ok(())
    }

    fn raw_on(&self) -> io::Result<()> {
        if let Ok(mut log) = self.log.lock() {
            log.push(Asked::RawOn);
        }
        if let (Ok(mut prior), Ok(mut attributes)) = (self.prior.lock(), self.attributes.lock())
            && prior.is_none()
        {
            *prior = Some(*attributes);
            *attributes = Attr::Raw;
        }
        Ok(())
    }

    fn raw_off(&self) -> io::Result<()> {
        if let Ok(mut log) = self.log.lock() {
            log.push(Asked::RawOff);
        }
        if let (Ok(mut prior), Ok(mut attributes)) = (self.prior.lock(), self.attributes.lock())
            && let Some(found) = prior.take()
        {
            *attributes = found;
        }
        Ok(())
    }

    fn cooked(&self) -> io::Result<Attr> {
        if let Ok(mut log) = self.log.lock() {
            log.push(Asked::Cooked);
        }
        Ok(self.attributes())
    }

    fn restore(&self, cooked: &Attr) -> io::Result<()> {
        if let Ok(mut log) = self.log.lock() {
            log.push(Asked::Restore(*cooked));
        }
        self.left(*cooked);
        Ok(())
    }

    fn flush_input(&self) -> io::Result<()> {
        if let Ok(mut log) = self.log.lock() {
            log.push(Asked::FlushInput);
        }
        Ok(())
    }
}

const ALT_ON: &[u8] = b"\x1b[?1049h";
const ALT_OFF: &[u8] = b"\x1b[?1049l";
const MODES_ON: &[u8] = b"\x1b[?2004h\x1b[?1004h";
const PUSH: &[u8] = b"\x1b[>1u";
const MODES_OFF: &[u8] = b"\x1b[?1004l\x1b[?2004l\x1b[?25h\x1b[0m";
const POP: &[u8] = b"\x1b[<1u";
const FRESH: &[u8] = b"\r\n\x1b[J";

fn held(keys: Keys) -> Shared<Fake> {
    Shared::new(Fake::default(), keys)
}

#[test]
fn a_write_that_takes_everything_is_one_call_and_a_short_one_is_asked_for_the_rest() {
    let mut calls = Vec::new();
    write_fully(
        |rest| {
            calls.push(rest.len());
            Ok(rest.len())
        },
        b"one frame, whole",
    )
    .expect("a write that takes all");
    assert_eq!(calls, [16], "a frame the terminal takes whole is one write");

    let mut calls = Vec::new();
    write_fully(
        |rest| {
            calls.push(rest.len());
            Ok(rest.len().min(6))
        },
        b"one frame, whole",
    )
    .expect("short writes");
    assert_eq!(
        calls,
        [16, 10, 4],
        "a terminal that takes 6 bytes a time is given what is left each time, never the bytes twice"
    );
}

#[test]
fn an_interrupted_write_is_asked_again_and_a_real_failure_is_not() {
    let mut calls = 0;
    write_fully(
        |rest| {
            calls += 1;
            if calls < 3 {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(rest.len())
            }
        },
        b"frame",
    )
    .expect("interrupted twice, then taken");
    assert_eq!(calls, 3, "EINTR is asked again, with the same bytes");

    let failed = write_fully(
        |_| Err(io::Error::from(io::ErrorKind::BrokenPipe)),
        b"frame",
    );
    assert_eq!(
        failed.map_err(|error| error.kind()),
        Err(io::ErrorKind::BrokenPipe),
        "any other error is the caller's"
    );

    let zero = write_fully(|_| Ok(0), b"frame");
    assert_eq!(
        zero.map_err(|error| error.kind()),
        Err(io::ErrorKind::WriteZero),
        "a write that takes nothing from a non-empty rest would loop for ever: it is an error"
    );

    let mut asked = false;
    write_fully(
        |_| {
            asked = true;
            Ok(0)
        },
        b"",
    )
    .expect("nothing to write");
    assert!(!asked, "no bytes, no write(2)");
}

#[test]
fn giving_back_writes_the_last_frame_then_the_undoing_then_leaves_raw_mode() {
    let shared = held(Keys::Legacy);
    shared.write(b"frame").expect("held");
    shared.give_back(b"last", &[]).expect("given back");
    assert_eq!(
        shared.tty.log(),
        [
            Asked::Wrote(b"frame".to_vec()),
            Asked::Wrote(b"last".to_vec()),
            Asked::Wrote(MODES_OFF.to_vec()),
            Asked::RawOff,
        ],
        "the UI's end first, the modes off, then cooked; a legacy terminal has no level to pop"
    );
}

#[test]
fn a_terminal_that_pushed_the_keyboard_level_pops_it_on_the_way_back_and_one_that_did_not_does_not()
{
    let pushed = held(Keys::Disambiguated);
    pushed.give_back(&[], &[]).expect("given back");
    assert_eq!(
        pushed.tty.bytes(),
        [POP, MODES_OFF].concat(),
        "the pop comes first: the last mode on is the first off"
    );
    let legacy = held(Keys::Legacy);
    legacy.give_back(&[], &[]).expect("given back");
    assert!(
        !legacy
            .tty
            .bytes()
            .windows(POP.len())
            .any(|window| window == POP),
        "a terminal that was never pushed to is never popped"
    );
}

#[test]
fn the_alternate_screen_is_left_first_and_only_when_the_bytes_written_entered_it() {
    let on_main = held(Keys::Disambiguated);
    on_main.write(b"inline frame").expect("held");
    on_main.give_back(&[], FRESH).expect("given back");
    assert!(
        !on_main
            .tty
            .bytes()
            .windows(ALT_OFF.len())
            .any(|window| window == ALT_OFF),
        "on the main screen there is no screen to leave"
    );

    let on_alt = held(Keys::Disambiguated);
    on_alt
        .write(&[b"overlay ".as_slice(), ALT_ON].concat())
        .expect("held");
    on_alt.give_back(&[], FRESH).expect("given back");
    let undoing: Vec<Asked> = on_alt.tty.log().into_iter().skip(1).collect();
    assert_eq!(
        undoing,
        [
            Asked::Wrote([ALT_OFF, POP, MODES_OFF].concat()),
            Asked::RawOff,
            Asked::Wrote(FRESH.to_vec()),
        ],
        "the alternate screen is left before the pop (the keyboard stack popped is the main screen's, where it was \
         pushed), then raw mode is left, then the fresh line is printed into a cooked terminal"
    );

    let left = held(Keys::Legacy);
    left.write(&[ALT_ON, b"overlay", ALT_OFF].concat())
        .expect("held");
    left.give_back(&[], &[]).expect("given back");
    assert!(
        left.tty
            .bytes()
            .windows(ALT_OFF.len())
            .filter(|window| *window == ALT_OFF)
            .count()
            == 1,
        "an overlay already closed is not closed twice"
    );

    let last_leaves = held(Keys::Legacy);
    last_leaves.write(ALT_ON).expect("held");
    last_leaves
        .give_back(&[b"end".as_slice(), ALT_OFF].concat(), &[])
        .expect("given back");
    assert!(
        last_leaves
            .tty
            .bytes()
            .windows(ALT_OFF.len())
            .filter(|window| *window == ALT_OFF)
            .count()
            == 1,
        "the UI's last bytes that leave the overlay are read, so the undoing does not leave it a second time"
    );
}

#[test]
fn whoever_gives_the_terminal_back_first_writes_the_undoing_and_the_second_writes_nothing() {
    // The loop's end first, then the panic hook of another thread.
    let loop_first = held(Keys::Disambiguated);
    loop_first.give_back(b"last", &[]).expect("the loop's end");
    let after_loop = loop_first.tty.log();
    loop_first
        .give_back(&[], FRESH)
        .expect("the hook finds it given back");
    assert_eq!(
        loop_first.tty.log(),
        after_loop,
        "the hook after the loop's end writes nothing: no second undoing, no fresh line"
    );

    // The hook first, then the loop's end.
    let hook_first = held(Keys::Disambiguated);
    hook_first.give_back(&[], FRESH).expect("the hook");
    let after_hook = hook_first.tty.log();
    hook_first
        .give_back(b"last", &[])
        .expect("the loop's end finds it given back");
    assert_eq!(
        hook_first.tty.log(),
        after_hook,
        "the loop's end after the hook writes nothing: the UI's last bytes are not drawn on a cooked terminal"
    );
    assert_eq!(
        after_hook
            .iter()
            .filter(|asked| **asked == Asked::RawOff)
            .count(),
        1,
        "raw mode is left once"
    );
}

#[test]
fn a_frame_after_the_terminal_was_given_back_is_an_error_by_name_and_is_not_written() {
    let shared = held(Keys::Legacy);
    shared.give_back(&[], FRESH).expect("the hook");
    let written = shared.tty.log().len();
    let refused = shared.write(b"frame");
    assert!(
        refused.is_err_and(|error| error.to_string().contains("given back after a panic")),
        "the loop learns that the terminal is not its own any more"
    );
    assert_eq!(
        shared.tty.log().len(),
        written,
        "and nothing is drawn on a cooked terminal"
    );
}

#[test]
fn every_step_of_giving_back_is_tried_whatever_an_earlier_one_did() {
    let shared = Shared::new(
        Fake {
            fails: true,
            ..Fake::default()
        },
        Keys::Legacy,
    );
    let result = shared.give_back(b"last", FRESH);
    assert_eq!(
        result.map_err(|error| error.kind()),
        Err(io::ErrorKind::BrokenPipe),
        "the first error is the one returned"
    );
    assert_eq!(
        shared.tty.log(),
        [Asked::RawOff],
        "the writes failed, and raw mode was still left"
    );
}

/// What a fake terminal answers to the keyboard question.
type Answer = fn() -> io::Result<bool>;

/// Takes a fake terminal that answers the keyboard question with `answer`; returns it, the keys its answer gave, and
/// what the fake had been asked when the question came.
fn taken(answer: Answer) -> (Shared<Fake>, Keys, Vec<Asked>) {
    let at_the_question = Mutex::new(Vec::new());
    let (shared, keys) = Shared::take(Fake::default(), |tty| {
        if let Ok(mut seen) = at_the_question.lock() {
            *seen = tty.log();
        }
        answer()
    })
    .expect("a terminal that takes the writes");
    let seen = at_the_question.into_inner().unwrap_or_default();
    (shared, keys, seen)
}

#[test]
fn a_terminal_that_answers_yes_is_taken_with_the_first_level_pushed_and_gives_it_back() {
    let (shared, keys, _) = taken(|| Ok(true));
    assert_eq!(keys, Keys::Disambiguated, "yes is the protocol's keys");
    assert_eq!(
        shared.tty.log(),
        [Asked::RawOn, Asked::Wrote([MODES_ON, PUSH].concat())],
        "raw mode, then the modes and the level, in one write"
    );
    shared.give_back(&[], &[]).expect("given back");
    assert_eq!(
        shared.tty.bytes(),
        [MODES_ON, PUSH, POP, MODES_OFF].concat(),
        "and the level is popped first of the undoing"
    );
}

#[test]
fn a_terminal_that_answers_no_or_cannot_be_asked_is_taken_with_nothing_pushed_and_nothing_popped() {
    // `Ok(false)`: the device attributes came and no flags. `Err`: no answer within crossterm's wait, or a tty that
    // cannot be asked. Both are the keys a terminal without the protocol has, and neither writes a byte of its stack.
    let answers: [(&str, Answer); 2] = [
        ("no", || Ok(false)),
        ("no answer", || {
            Err(io::Error::from(io::ErrorKind::TimedOut))
        }),
    ];
    for (what, answer) in answers {
        let (shared, keys, _) = taken(answer);
        assert_eq!(keys, Keys::Legacy, "{what}: the legacy keys");
        assert_eq!(
            shared.tty.log(),
            [Asked::RawOn, Asked::Wrote(MODES_ON.to_vec())],
            "{what}: the modes and no level"
        );
        shared.give_back(&[], &[]).expect("given back");
        let bytes = shared.tty.bytes();
        assert_eq!(
            bytes,
            [MODES_ON, MODES_OFF].concat(),
            "{what}: nothing is popped either"
        );
        assert!(
            !bytes
                .windows(3)
                .any(|window| window == b"\x1b[>" || window == b"\x1b[<"),
            "{what}: no byte of the keyboard stack at all"
        );
    }
}

#[test]
fn the_question_is_asked_with_raw_mode_on_and_before_any_byte_is_written() {
    // Raw mode, so the answer arrives as bytes the terminal does not echo; and before the setup, so a terminal that
    // never answers has had nothing pushed.
    for answer in [(|| Ok(true)) as Answer, || Ok(false)] {
        let (_, _, at_the_question) = taken(answer);
        assert_eq!(at_the_question, [Asked::RawOn]);
    }
}

#[test]
fn a_first_write_that_fails_is_the_error_and_leaves_raw_mode_off_again() {
    let tty = Fake {
        fails: true,
        ..Fake::default()
    };
    let log = Arc::clone(&tty.log);
    let Err(error) = Shared::take(tty, |_| Ok(false)) else {
        panic!("a terminal that takes no write is not taken");
    };
    assert_eq!(
        error.kind(),
        io::ErrorKind::BrokenPipe,
        "the write's own error"
    );
    assert_eq!(
        log.lock().map(|log| log.clone()).unwrap_or_default(),
        [Asked::RawOn, Asked::RawOff],
        "raw mode was entered and is left again"
    );
}

/// What the editor finds when it is handed the terminal: the UI's erase of its region, then the modes undone in the order
/// a give back has them (the keyboard level popped first), then cooked, the attributes read once it is. What the chat finds
/// when it takes it back: the attributes it kept set, raw mode, the unread input thrown away, then the modes set as they
/// were.
#[test]
fn handing_the_terminal_over_undoes_the_modes_in_the_order_of_a_give_back_and_taking_it_back_sets_them_once()
 {
    for (keys, pushed) in [(Keys::Disambiguated, true), (Keys::Legacy, false)] {
        let shared = held(keys);
        shared.write(b"frame").expect("held");
        shared.hand_over(b"erase").expect("handed over");
        shared.take_back(Parting::Clean).expect("taken back");
        let mut out = vec![
            Asked::Wrote(b"frame".to_vec()),
            Asked::Wrote(b"erase".to_vec()),
        ];
        let mut off = Vec::new();
        if pushed {
            off.extend_from_slice(POP);
        }
        off.extend_from_slice(MODES_OFF);
        out.push(Asked::Wrote(off));
        out.push(Asked::RawOff);
        out.push(Asked::Cooked);
        out.push(Asked::Restore(Attr::Cooked));
        out.push(Asked::RawOn);
        out.push(Asked::FlushInput);
        let mut on = MODES_ON.to_vec();
        if pushed {
            on.extend_from_slice(PUSH);
        }
        out.push(Asked::Wrote(on));
        assert_eq!(
            shared.tty.log(),
            out,
            "{keys:?}: erase, modes off, cooked, the attributes kept; then the attributes set, raw, flush, modes on: each once, in that order"
        );
        // Held again: a frame is drawn, and the terminal can be handed over a second time (a second edit).
        shared.write(b"again").expect("held again");
        shared.hand_over(&[]).expect("handed over a second time");
        shared
            .take_back(Parting::Clean)
            .expect("taken back a second time");
    }
}

#[test]
fn a_hand_over_that_is_asked_twice_and_a_take_back_that_is_asked_without_one_are_refused_by_name_and_write_nothing()
 {
    let shared = held(Keys::Legacy);
    assert!(
        matches!(
            shared.take_back(Parting::Clean),
            Err(Handover::NotHandedOver)
        ),
        "a held terminal has nothing to take back"
    );
    shared.hand_over(&[]).expect("handed over");
    let handed = shared.tty.log();
    assert!(
        matches!(shared.hand_over(b"again"), Err(Handover::NotHeld)),
        "one editor at a time"
    );
    assert_eq!(
        shared.tty.log(),
        handed,
        "the refusal wrote and changed nothing"
    );
    assert!(
        matches!(shared.write(b"frame"), Err(ref error) if is_handed_over(error)),
        "a frame written to a terminal that is handed over is refused (not drawn under the editor)"
    );
    assert_eq!(shared.tty.log(), handed, "and nothing was written for it");
    shared.take_back(Parting::Clean).expect("taken back");
    let given = held(Keys::Legacy);
    given.give_back(&[], &[]).expect("given back");
    assert!(
        matches!(given.hand_over(&[]), Err(Handover::NotHeld)),
        "a terminal that was given back is not handed over"
    );
    assert!(
        matches!(
            given.take_back(Parting::Clean),
            Err(Handover::NotHandedOver)
        ),
        "and not taken back"
    );
}

#[test]
fn a_hand_over_from_the_alternate_screen_is_refused_and_writes_nothing() {
    let shared = held(Keys::Legacy);
    shared.write(ALT_ON).expect("held");
    let before = shared.tty.log();
    assert!(
        matches!(shared.hand_over(b"erase"), Err(Handover::OnAltScreen)),
        "the editor's return could not put an overlay back"
    );
    assert_eq!(
        shared.tty.log(),
        before,
        "nothing was written and the phase is held"
    );
    shared.write(b"frame").expect("still held");
}

/// A panic, an error's end or a drop while the editor has the terminal: the chat's own modes are undone already, so
/// the give back writes no second undoing of them and does not leave raw mode again. The editor is ended with the
/// chat, so what it may have left is repaired as after an editor that was killed (the attributes of the hand-over
/// set, the terminal scrubbed), and then what the caller asked for is written (the UI's last bytes, the panic hook's
/// fresh line), once.
#[test]
fn a_give_back_while_the_terminal_is_handed_over_repairs_it_undoes_nothing_twice_and_writes_what_the_caller_asked()
 {
    let shared = held(Keys::Disambiguated);
    shared.hand_over(&[]).expect("handed over");
    let handed = shared.tty.log();
    shared.give_back(&[], FRESH).expect("the hook's give back");
    let mut want = handed;
    want.push(Asked::Restore(Attr::Cooked));
    want.push(Asked::Wrote(tongs_tui::scrub().to_vec()));
    want.push(Asked::Wrote(FRESH.to_vec()));
    assert_eq!(
        shared.tty.log(),
        want,
        "the terminal is repaired, then the hook's fresh line is written; no modes' undoing and no raw off beside it"
    );
    shared.give_back(b"last", &[]).expect("the loop's end");
    assert_eq!(
        shared.tty.log(),
        want,
        "the second give back finds it given back and writes nothing"
    );
    assert!(
        matches!(
            shared.take_back(Parting::Clean),
            Err(Handover::NotHandedOver)
        ),
        "a terminal given back while handed over is not taken back after"
    );
    assert_eq!(
        shared
            .tty
            .log()
            .iter()
            .filter(|asked| **asked == Asked::RawOff)
            .count(),
        1,
        "raw mode was left once, by the hand over"
    );
}

#[test]
fn a_hand_over_whose_write_fails_gives_the_terminal_back_and_the_error_is_returned() {
    let shared = Shared::new(
        Fake {
            fails: true,
            ..Fake::default()
        },
        Keys::Legacy,
    );
    assert!(
        matches!(shared.hand_over(b"erase"), Err(Handover::Terminal(_))),
        "the terminal's own error"
    );
    assert!(
        matches!(shared.hand_over(&[]), Err(Handover::NotHeld)),
        "it is given back, not held and not handed over: the chat ends"
    );
}

/// A program that was killed on the terminal leaves it in whatever mode it had set, and raw mode's own memory of the
/// attributes to restore is whatever it finds when it is entered again: the chat sets the attributes it found first.
/// A real editor killed in raw mode is the pty test's; this one pins the order and the owner of the value.
#[test]
fn the_attributes_given_back_at_the_end_are_the_ones_the_chat_found_even_when_the_editor_left_the_terminal_raw()
 {
    let (shared, _, _) = taken(|| Ok(false));
    assert_eq!(shared.tty.attributes(), Attr::Raw, "the chat is raw");
    shared.hand_over(&[]).expect("handed over");
    assert_eq!(
        shared.tty.attributes(),
        Attr::Cooked,
        "the editor finds the attributes the chat found"
    );
    // The editor is killed in the middle of its work.
    shared.tty.left(Attr::Left);
    shared
        .take_back(Parting::Abrupt)
        .expect("taken back after a kill");
    assert_eq!(
        shared.tty.attributes(),
        Attr::Raw,
        "raw mode is on again, over the attributes the chat kept and not over the editor's leftover"
    );
    shared.give_back(&[], &[]).expect("given back");
    assert_eq!(
        shared.tty.attributes(),
        Attr::Cooked,
        "the terminal the chat ends on is the one it found: the leftover of the editor was never remembered"
    );
}

#[test]
fn after_an_editor_that_was_ended_abruptly_the_terminal_is_scrubbed_before_raw_mode_and_the_modes_are_set()
 {
    for (keys, pushed) in [(Keys::Disambiguated, true), (Keys::Legacy, false)] {
        let shared = held(keys);
        shared.hand_over(&[]).expect("handed over");
        let handed = shared.tty.log().len();
        shared.take_back(Parting::Abrupt).expect("taken back");
        let mut on = MODES_ON.to_vec();
        if pushed {
            on.extend_from_slice(PUSH);
        }
        assert_eq!(
            shared.tty.log().split_off(handed),
            [
                Asked::Restore(Attr::Cooked),
                Asked::Wrote(tongs_tui::scrub().to_vec()),
                Asked::RawOn,
                Asked::FlushInput,
                Asked::Wrote(on),
            ],
            "{keys:?}: the attributes, the scrub (the alternate screen first), raw mode, the flush, the modes: once each, in this order"
        );
        assert!(
            tongs_tui::scrub().starts_with(ALT_OFF),
            "the scrub leaves the alternate screen"
        );
    }
}

#[test]
fn after_an_editor_that_ended_by_itself_nothing_is_scrubbed() {
    let shared = held(Keys::Legacy);
    shared.hand_over(&[]).expect("handed over");
    shared.take_back(Parting::Clean).expect("taken back");
    assert!(
        !shared
            .tty
            .bytes()
            .windows(ALT_OFF.len())
            .any(|window| window == ALT_OFF),
        "an editor that ended by itself left the screen it was on: no byte of the scrub is written"
    );
}

#[test]
fn a_hand_over_whose_attributes_cannot_be_read_gives_the_terminal_back() {
    struct Unreadable(Fake);
    impl Tty for Unreadable {
        type Cooked = Attr;
        fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
            self.0.write_all(bytes)
        }
        fn raw_on(&self) -> io::Result<()> {
            self.0.raw_on()
        }
        fn raw_off(&self) -> io::Result<()> {
            self.0.raw_off()
        }
        fn flush_input(&self) -> io::Result<()> {
            self.0.flush_input()
        }
        fn cooked(&self) -> io::Result<Attr> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        }
        fn restore(&self, cooked: &Attr) -> io::Result<()> {
            self.0.restore(cooked)
        }
    }
    let shared = Shared::new(Unreadable(Fake::default()), Keys::Legacy);
    assert!(
        matches!(shared.hand_over(&[]), Err(Handover::Terminal(_))),
        "the attributes are the editor's way back: without them the terminal is not lent"
    );
    assert!(
        matches!(shared.hand_over(&[]), Err(Handover::NotHeld)),
        "it was given back, not held and not handed over"
    );
}

#[test]
fn editor_round_trip_pushes_and_pops_terminal_title_once_per_cycle() {
    let count = |haystack: &[u8], needle: &[u8]| -> usize {
        haystack
            .windows(needle.len())
            .filter(|w| *w == needle)
            .count()
    };

    let shared = held(Keys::Legacy);
    let mut set_title = title::PUSH.to_vec();
    set_title.extend(title::set("tongs · work"));
    shared.write(&set_title).expect("initial title");

    // Three editor round trips: each hand_over pops, take_back does not push a duplicate, and the
    // controller's next frame pushes + sets the title once (issue #28).
    for _ in 0..3 {
        shared.hand_over(&[]).expect("hand over");
        shared.take_back(Parting::Clean).expect("take back");
        let mid = shared.tty.bytes();
        assert_eq!(
            count(&mid, title::PUSH),
            count(&mid, title::POP),
            "after take_back before next frame, title stack must be balanced (depth 0)"
        );
        shared.write(&set_title).expect("frame restores title");
    }

    shared.give_back(&[], &[]).expect("give back");
    let all = shared.tty.bytes();
    assert_eq!(
        count(&all, title::PUSH),
        4,
        "initial frame + 3 post-editor frames = 4 pushes total"
    );
    assert_eq!(
        count(&all, title::POP),
        4,
        "3 hand_overs + final give_back = 4 pops total (stack depth returns to 0)"
    );
}
