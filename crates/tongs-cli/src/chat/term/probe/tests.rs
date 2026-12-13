use std::cell::Cell;
use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{Event as TermEvent, KeyCode as TermKey, KeyEvent, KeyModifiers};
use tongs_tui::{Key, KeyCode, Mods, Msg};

use super::decode::decode_typeahead;
use super::listen::{Polled, listen};
use super::parse::{Heard, ProbeParser, ProbeStep, Probed};
use crate::config::KeyboardProbe;

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

/// The bound a chat that was given no setting waits.
fn default_bound() -> Duration {
    let KeyboardProbe::Within(bound) = KeyboardProbe::default() else {
        panic!("the default setting asks the terminal");
    };
    bound.duration()
}

/// What a scripted terminal did to one question.
struct Run {
    probed: Probed,
    /// On the scripted clock, when the question ended.
    ended: Duration,
    /// How many times the question waited.
    reads: usize,
}

/// Runs the question against a terminal that sends each of `script` (its bytes, and the millisecond it sends them at, on a
/// clock that moves only when the question waits), with the bound `bound`.
fn run(script: &[(u64, &[u8])], bound: Duration) -> Run {
    let base = Instant::now();
    let elapsed = Cell::new(Duration::ZERO);
    let reads = Cell::new(0usize);
    let mut queue: VecDeque<(Duration, Vec<u8>)> = script
        .iter()
        .map(|(at, bytes)| (ms(*at), bytes.to_vec()))
        .collect();
    let probed = listen(
        bound,
        || base + elapsed.get(),
        |left, buf| {
            reads.set(reads.get() + 1);
            let now = elapsed.get();
            let due = queue.front().is_some_and(|(at, _)| *at <= now + left);
            if !due {
                elapsed.set(now + left);
                return Ok(Polled::Nothing);
            }
            let (at, bytes) = queue.pop_front().expect("a due chunk is in the queue");
            elapsed.set(at.max(now));
            buf[..bytes.len()].copy_from_slice(&bytes);
            Ok(Polled::Bytes(bytes.len()))
        },
    )
    .expect("a scripted terminal does not fail");
    Run {
        probed,
        ended: elapsed.get(),
        reads: reads.get(),
    }
}

const BOTH: &[u8] = b"\x1b[?0u\x1b[?62;c";
const DEVICE: &[u8] = b"\x1b[?62;1;2;6;22c";

// A terminal that answers after a slow link's round trip. The merge of the TUI work put the bound at 150 ms, where the
// start before it waited up to 2 000 ms: an answer at 800 ms turned the keyboard protocol off with no word.
#[test]
fn an_answer_that_comes_after_a_slow_link_is_heard_under_the_default_bound() {
    let slow = run(&[(800, BOTH)], default_bound());
    assert_eq!(
        slow.probed.heard,
        Heard::Both,
        "an answer at 800 ms is inside the default bound"
    );
    assert!(
        slow.probed.heard.speaks_protocol(),
        "so the keys are the protocol's"
    );
    assert_eq!(slow.ended, ms(800), "and the wait ended with the answer");
    let old = run(&[(800, BOTH)], ms(150));
    assert_eq!(
        old.probed.heard,
        Heard::Nothing,
        "the bound the merge set ends before that answer: the keys silently went legacy"
    );
}

#[test]
fn the_default_is_a_thousand_milliseconds_and_the_device_answer_ends_the_wait_at_once() {
    assert_eq!(
        default_bound(),
        ms(1_000),
        "the default the file and the docs name"
    );
    let quick = run(&[(5, BOTH)], default_bound());
    assert_eq!(
        quick.ended,
        ms(5),
        "the wait ended at the answer, not at the bound"
    );
    assert_eq!(quick.reads, 1, "and nothing was waited for after it");
    let split = run(&[(5, b"\x1b[?0u"), (9, b"\x1b[?62;c")], default_bound());
    assert_eq!(split.probed.heard, Heard::Both);
    assert_eq!(
        split.ended,
        ms(9),
        "the flags alone did not end it; the device answer did"
    );
}

#[test]
fn a_silent_terminal_is_waited_for_the_whole_bound_and_read_as_one_without_the_protocol() {
    let silent = run(&[], default_bound());
    assert_eq!(silent.probed.heard, Heard::Nothing);
    assert!(!silent.probed.heard.speaks_protocol());
    assert_eq!(
        silent.ended,
        default_bound(),
        "it ends at the bound, not before and not after"
    );
    let short = run(&[], ms(40));
    assert_eq!(
        short.ended,
        ms(40),
        "a bound the setting moved is the one waited"
    );
}

#[test]
fn a_terminal_that_has_no_protocol_answers_the_device_attributes_alone() {
    let plain = run(&[(3, DEVICE)], default_bound());
    assert_eq!(plain.probed.heard, Heard::DeviceOnly);
    assert!(!plain.probed.heard.speaks_protocol());
    assert_eq!(plain.ended, ms(3));
}

#[test]
fn the_flags_without_the_device_answer_are_the_protocol_when_the_bound_ends() {
    let flags = run(&[(10, b"\x1b[?3u")], ms(200));
    assert_eq!(flags.probed.heard, Heard::Flags);
    assert!(flags.probed.heard.speaks_protocol());
    assert_eq!(
        flags.ended,
        ms(200),
        "the device answer did not come, so the bound ended it"
    );
}

#[test]
fn a_closed_input_ends_the_question_at_once() {
    let base = Instant::now();
    let probed = listen(default_bound(), || base, |_, _| Ok(Polled::Closed))
        .expect("a closed input is no failure");
    assert_eq!(probed.heard, Heard::Nothing);
    assert!(probed.typeahead.is_empty());
}

#[test]
fn a_failing_read_is_the_questions_failure() {
    let base = Instant::now();
    let failed = listen(
        default_bound(),
        || base,
        |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
    );
    assert_eq!(
        failed.map_err(|error| error.kind()),
        Err(io::ErrorKind::PermissionDenied),
        "the error is the read's, not swallowed into an answer"
    );
}

// The bound falls inside the answer: its first bytes are in, the rest follows within the tail, and the answer is the
// terminal's, not the composer's.
#[test]
fn a_bound_that_falls_inside_the_answer_waits_a_little_for_the_rest() {
    let late = run(&[(995, b"\x1b[?62;"), (1040, b"1c")], ms(1_000));
    assert_eq!(
        late.probed.heard,
        Heard::DeviceOnly,
        "the answer finished and was read"
    );
    assert!(
        late.probed.typeahead.is_empty(),
        "and none of it is typeahead: {:?}",
        late.probed.typeahead
    );
}

#[test]
fn an_answer_that_never_finishes_ends_after_the_tail_and_none_of_it_is_typed() {
    let cut = run(&[(995, b"\x1b[?62;")], ms(1_000));
    assert_eq!(cut.probed.heard, Heard::Nothing);
    assert!(
        cut.probed.typeahead.is_empty(),
        "the bytes of a sequence that did not finish are dropped, not typed: {:?}",
        cut.probed.typeahead
    );
    assert_eq!(
        cut.ended,
        ms(1_100),
        "the extra wait is the tail and no more"
    );
}

#[test]
fn a_bound_that_falls_between_two_sequences_waits_for_no_tail() {
    let bare = run(&[(900, BOTH)], ms(500));
    assert_eq!(
        bare.probed.heard,
        Heard::Nothing,
        "an answer after the bound is no answer"
    );
    assert_eq!(
        bare.ended,
        ms(500),
        "and outside a sequence the bound is the end"
    );
}

// What the parser does with an end that lands inside the answer, at every byte of it.
#[test]
fn a_deadline_in_the_middle_of_the_answer_leaves_no_typeahead() {
    let answer = b"\x1b[?1;2c";
    for cut in 1..answer.len() {
        let mut parser = ProbeParser::default();
        let head = answer.get(..cut).expect("a cut inside the answer");
        assert_eq!(parser.feed(head), ProbeStep::Continue);
        assert!(
            parser.mid_sequence(),
            "{cut} bytes of the answer are inside it"
        );
        assert_eq!(
            parser.finish(),
            Probed {
                heard: Heard::Nothing,
                typeahead: Vec::new()
            },
            "the first {cut} bytes of the answer are dropped, never typed"
        );
        let mut typed = ProbeParser::default();
        let mut bytes = b"ab".to_vec();
        bytes.extend_from_slice(head);
        assert_eq!(typed.feed(&bytes), ProbeStep::Continue);
        assert_eq!(
            typed.finish().typeahead,
            b"ab".to_vec(),
            "what was typed before the answer began is kept (cut after {cut} bytes)"
        );
    }
}

#[test]
fn the_parser_finds_the_answer_across_chunks_and_keeps_what_was_typed() {
    // The flags and the device answer in one chunk.
    let mut parser = ProbeParser::default();
    assert_eq!(parser.feed(b"\x1b[?0u\x1b[?62;c"), ProbeStep::Done);
    assert_eq!(
        parser.finish(),
        Probed {
            heard: Heard::Both,
            typeahead: Vec::new()
        }
    );

    // The device answer alone (a terminal without the protocol, such as Terminal.app).
    let mut parser = ProbeParser::default();
    assert_eq!(parser.feed(b"\x1b[?62;1;2;6;22c"), ProbeStep::Done);
    assert_eq!(parser.finish().heard, Heard::DeviceOnly);

    // Byte by byte, with typeahead before the answer.
    let mut parser = ProbeParser::default();
    let mut step = ProbeStep::Continue;
    for &byte in b"abc\n\x1b[?1u\x1b[?64;c" {
        step = parser.feed(&[byte]);
    }
    assert_eq!(step, ProbeStep::Done);
    assert_eq!(
        parser.finish(),
        Probed {
            heard: Heard::Both,
            typeahead: b"abc\n".to_vec()
        }
    );

    // The flags without the device answer: the protocol, and the question is open.
    let mut parser = ProbeParser::default();
    assert_eq!(parser.feed(b"\x1b[?3u"), ProbeStep::Continue);
    assert_eq!(parser.finish().heard, Heard::Flags);

    // A silent terminal: typeahead (UTF-8 and an arrow) survives to be decoded.
    let mut parser = ProbeParser::default();
    assert_eq!(parser.feed("한\x1b[A\n".as_bytes()), ProbeStep::Continue);
    let probed = parser.finish();
    assert_eq!(probed.heard, Heard::Nothing);
    assert_eq!(
        decode_typeahead(&probed.typeahead),
        vec![
            Msg::Key(Key::char('한')),
            Msg::Key(Key::plain(KeyCode::Up)),
            Msg::Key(Key::ctrl('j')),
        ]
    );
}

#[test]
fn flags_after_the_device_answer_are_neither_the_protocol_nor_typed() {
    let mut parser = ProbeParser::default();
    assert_eq!(parser.feed(b"\x1b[?62;c\x1b[?0u"), ProbeStep::Done);
    let probed = parser.finish();
    assert_eq!(
        probed,
        Probed {
            heard: Heard::DeviceOnly,
            typeahead: Vec::new()
        },
        "the device answer ended the question: a later flags answer is not its answer, and not text"
    );
}

/// The keys of `bytes`, as the UI takes them.
fn keys(bytes: &[u8]) -> Vec<Key> {
    decode_typeahead(bytes)
        .into_iter()
        .map(|message| match message {
            Msg::Key(key) => key,
            other @ (Msg::Event(_)
            | Msg::Paste { .. }
            | Msg::Resize { .. }
            | Msg::Tick { .. }
            | Msg::Focus { .. }) => panic!("a message that is no key: {other:?}"),
        })
        .collect()
}

fn alt(ch: char) -> Key {
    Key {
        code: KeyCode::Char(ch),
        mods: Mods {
            alt: true,
            ..Mods::default()
        },
    }
}

// Alt with a letter is `ESC` and the letter: it was an `Esc` key and the letter typed.
#[test]
fn alt_with_a_letter_is_one_alt_key_and_not_an_escape_and_a_letter() {
    assert_eq!(keys(b"\x1bb"), vec![alt('b')]);
    assert_eq!(
        keys(b"a\x1bfz"),
        vec![Key::char('a'), alt('f'), Key::char('z')],
        "the keys around it are their own"
    );
    assert_eq!(
        keys(b"\x1b\r"),
        vec![Key {
            code: KeyCode::Enter,
            mods: Mods {
                alt: true,
                ..Mods::default()
            }
        }]
    );
    assert_eq!(
        keys(b"\x1b\xed\x95\x9c"),
        vec![alt('한')],
        "Alt with a multi-byte character"
    );
}

// A function key has no key of the UI's, and none of its bytes may become text.
#[test]
fn a_function_key_is_dropped_whole_and_none_of_its_bytes_are_typed() {
    for (what, bytes) in [
        ("F1", &b"\x1bOP"[..]),
        ("F4", b"\x1bOS"),
        ("F5", b"\x1b[15~"),
        ("F12", b"\x1b[24~"),
        ("Insert", b"\x1b[2~"),
        ("Ctrl-Up", b"\x1b[1;5A"),
        ("a focus report", b"\x1b[I"),
        ("a mouse report", b"\x1b[<0;10;5M"),
        ("a key of the keyboard protocol", b"\x1b[97;5u"),
    ] {
        assert_eq!(keys(bytes), Vec::<Key>::new(), "{what} is dropped");
        let mut around = b"x".to_vec();
        around.extend_from_slice(bytes);
        around.push(b'y');
        assert_eq!(
            keys(&around),
            vec![Key::char('x'), Key::char('y')],
            "{what} between two letters leaves the letters and nothing of itself"
        );
    }
}

#[test]
fn the_cursor_keys_are_the_same_key_in_both_forms() {
    for (csi, ss3, code) in [
        (&b"\x1b[A"[..], &b"\x1bOA"[..], KeyCode::Up),
        (b"\x1b[B", b"\x1bOB", KeyCode::Down),
        (b"\x1b[C", b"\x1bOC", KeyCode::Right),
        (b"\x1b[D", b"\x1bOD", KeyCode::Left),
        (b"\x1b[H", b"\x1bOH", KeyCode::Home),
        (b"\x1b[F", b"\x1bOF", KeyCode::End),
    ] {
        assert_eq!(keys(csi), vec![Key::plain(code)], "{code:?} as CSI");
        assert_eq!(keys(ss3), vec![Key::plain(code)], "{code:?} as SS3");
    }
    for (bytes, code) in [
        (&b"\x1b[1~"[..], KeyCode::Home),
        (b"\x1b[7~", KeyCode::Home),
        (b"\x1b[3~", KeyCode::Delete),
        (b"\x1b[4~", KeyCode::End),
        (b"\x1b[8~", KeyCode::End),
        (b"\x1b[5~", KeyCode::PageUp),
        (b"\x1b[6~", KeyCode::PageDown),
    ] {
        assert_eq!(keys(bytes), vec![Key::plain(code)], "{code:?}");
    }
    assert_eq!(
        keys(b"\x1b[Z"),
        vec![Key {
            code: KeyCode::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            }
        }],
        "Shift-Tab"
    );
}

#[test]
fn plain_bytes_are_the_keys_crossterm_makes_of_them_and_the_rest_is_dropped() {
    assert_eq!(
        keys(b"a\rb\n\t\x7f\x03"),
        vec![
            Key::char('a'),
            Key::plain(KeyCode::Enter),
            Key::char('b'),
            Key::ctrl('j'),
            Key::plain(KeyCode::Tab),
            Key::plain(KeyCode::Backspace),
            Key::ctrl('c'),
        ],
        "a line feed is Ctrl-J, so it inserts a line instead of sending"
    );
    assert_eq!(
        keys(b"\x08"),
        vec![Key::ctrl('h')],
        "a backspace byte is Ctrl-H, as crossterm reads it"
    );
    assert_eq!(
        keys(b"a\x00\x1c\x1fb\xffc"),
        vec![Key::char('a'), Key::char('b'), Key::char('c')],
        "a NUL, a control byte with no key and a byte that begins no character are dropped"
    );
    assert_eq!(
        keys("한글".as_bytes()),
        vec![Key::char('한'), Key::char('글')]
    );
    assert_eq!(
        keys(b"\xed\x95"),
        Vec::<Key>::new(),
        "half a character is dropped"
    );
}

#[test]
fn an_escape_is_the_escape_key_where_nothing_makes_it_the_start_of_a_sequence() {
    assert_eq!(keys(b"\x1b"), vec![Key::plain(KeyCode::Esc)]);
    assert_eq!(
        keys(b"\x1b\x1b[A"),
        vec![Key::plain(KeyCode::Esc), Key::plain(KeyCode::Up)]
    );
    assert_eq!(
        keys(b"x\x1b["),
        vec![Key::char('x')],
        "an unfinished sequence is dropped"
    );
    assert_eq!(keys(b"\x1b[1;"), Vec::<Key>::new());
}

/// What crossterm's reader would have made of the key `code` with `modifiers`, as the chat's input thread sends it.
fn crossterm_key(code: TermKey, modifiers: KeyModifiers) -> Key {
    match super::super::convert(TermEvent::Key(KeyEvent::new(code, modifiers))) {
        Some(Msg::Key(key)) => key,
        other => panic!("crossterm's key is no key of the UI: {other:?}"),
    }
}

// The keys typed during the wait must be the ones the same keys are after it.
#[test]
fn the_keys_decoded_here_are_the_keys_crossterm_makes_of_the_same_presses() {
    for (bytes, code, modifiers) in [
        (&b"a"[..], TermKey::Char('a'), KeyModifiers::NONE),
        (b"A", TermKey::Char('A'), KeyModifiers::SHIFT),
        (b"\x1bb", TermKey::Char('b'), KeyModifiers::ALT),
        (
            b"\x1bB",
            TermKey::Char('B'),
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ),
        (b"\x03", TermKey::Char('c'), KeyModifiers::CONTROL),
        (b"\x08", TermKey::Char('h'), KeyModifiers::CONTROL),
        (b"\r", TermKey::Enter, KeyModifiers::NONE),
        (b"\t", TermKey::Tab, KeyModifiers::NONE),
        (b"\x7f", TermKey::Backspace, KeyModifiers::NONE),
        (b"\x1b[A", TermKey::Up, KeyModifiers::NONE),
        (b"\x1b[3~", TermKey::Delete, KeyModifiers::NONE),
        (b"\x1b[Z", TermKey::BackTab, KeyModifiers::SHIFT),
        ("한".as_bytes(), TermKey::Char('한'), KeyModifiers::NONE),
    ] {
        assert_eq!(
            keys(bytes),
            vec![crossterm_key(code, modifiers)],
            "{bytes:?} typed before the answer is the key it is typed after"
        );
    }
}
