use std::sync::{Arc, Mutex};

use super::*;

/// What a fake terminal was asked, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Asked {
    Wrote(Vec<u8>),
    RawOn,
    RawOff,
}

/// A terminal that records, and can be told to fail its writes.
#[derive(Default)]
struct Fake {
    log: Arc<Mutex<Vec<Asked>>>,
    fails: bool,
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
                Asked::RawOn | Asked::RawOff => Vec::new(),
            })
            .collect()
    }
}

impl Tty for Fake {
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
        Ok(())
    }

    fn raw_off(&self) -> io::Result<()> {
        if let Ok(mut log) = self.log.lock() {
            log.push(Asked::RawOff);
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
