//! The prompt of `tongs run -p`: what the typed text and the standard input make together, and what is refused.

use std::io::{self, Read};

use super::{Error, Input, Prompt, STDIN_LIMIT};
use crate::exit::Exit;

fn limit() -> usize {
    usize::try_from(STDIN_LIMIT).unwrap_or_else(|error| panic!("{error}"))
}

/// A standard input that holds `bytes`.
fn piped(bytes: &[u8]) -> Input<'_> {
    Input::Piped(Box::new(bytes))
}

fn text(typed: &str, input: Input<'_>) -> String {
    Prompt::compose(typed, input)
        .unwrap_or_else(|error| panic!("{error}"))
        .into_text()
}

fn refused(typed: &str, input: Input<'_>) -> Error {
    match Prompt::compose(typed, input) {
        Err(error) => error,
        Ok(prompt) => panic!("expected a refusal: {prompt:?}"),
    }
}

/// A standard input that counts the bytes read from it.
struct Counting<'a> {
    rest: &'a [u8],
    read: &'a std::cell::Cell<usize>,
}

impl Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.rest.read(buf)?;
        self.read.set(self.read.get() + n);
        Ok(n)
    }
}

#[test]
fn the_typed_text_alone_is_the_prompt_as_typed() {
    assert_eq!(text("review this", Input::Terminal), "review this");
    assert_eq!(
        text("two\nlines\n", Input::Terminal),
        "two\nlines\n",
        "no escapes are read and nothing is trimmed"
    );
    assert_eq!(
        text("review this", piped(b"")),
        "review this",
        "an empty pipe adds nothing, not a stray blank line"
    );
}

#[test]
fn the_piped_text_comes_after_a_blank_line() {
    assert_eq!(
        text("review this", piped(b"diff --git a b\n+x\n")),
        "review this\n\ndiff --git a b\n+x\n",
        "the typed text, one blank line, the pipe as it came"
    );
    assert_eq!(
        text("review this\n", piped(b"body")),
        "review this\n\nbody",
        "a typed text that ended its line still has one blank line, not two"
    );
    assert_eq!(
        text("review this\r\n", piped(b"body")),
        "review this\n\nbody",
        "and so does one that ended in a carriage return"
    );
}

#[test]
fn an_empty_typed_text_makes_the_pipe_the_prompt_alone() {
    assert_eq!(text("", piped(b"the question\n")), "the question\n");
    assert_eq!(text("  \n", piped(b"the question")), "the question");
}

#[test]
fn a_terminal_is_never_read() {
    // The `Terminal` variant holds no stream at all: there is nothing to read, so the typed text is all there is.
    assert_eq!(text("x", Input::Terminal), "x");
    assert!(matches!(refused("", Input::Terminal), Error::Empty));
}

#[test]
fn nothing_but_blank_space_in_both_is_an_empty_prompt() {
    assert!(matches!(refused("", piped(b"")), Error::Empty));
    assert!(matches!(refused(" \t", piped(b"\n\n  ")), Error::Empty));
    assert_eq!(Error::Empty.exit(), Exit::Usage);
}

#[test]
fn the_limit_is_exact_and_a_longer_input_is_refused_after_one_byte_past_it() {
    let full = vec![b'a'; limit()];
    assert_eq!(
        text("q", piped(&full)).len(),
        limit() + 3,
        "the limit itself is allowed"
    );
    let over = vec![b'a'; limit() + 1];
    assert!(matches!(refused("q", piped(&over)), Error::TooLarge));
    // A runaway pipe is not read to its end: the read stops one byte past the limit.
    let read = std::cell::Cell::new(0);
    let endless = vec![b'a'; limit() * 4];
    let input = Input::Piped(Box::new(Counting {
        rest: &endless,
        read: &read,
    }));
    assert!(matches!(refused("q", input), Error::TooLarge));
    assert_eq!(
        read.get(),
        limit() + 1,
        "one byte past the limit, then it stopped"
    );
}

#[test]
fn input_that_is_not_utf8_is_refused_with_the_offset_of_the_first_bad_byte() {
    let error = refused("q", piped(&[b'o', b'k', 0xff]));
    let Error::NotUtf8 { valid_up_to } = &error else {
        panic!("{error:?}")
    };
    assert_eq!(*valid_up_to, 2);
}

#[test]
fn input_that_cannot_be_read_is_a_named_refusal_not_an_empty_input() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("the pipe broke"))
        }
    }
    let error = refused("q", Input::Piped(Box::new(Broken)));
    assert!(matches!(&error, Error::Read(_)), "{error:?}");
    assert!(error.to_string().contains("the pipe broke"), "{error}");
}

#[test]
fn every_refusal_reads_name_what_dash_next_step_on_one_line_with_its_exit() {
    let errors = [
        (Error::Empty, "empty_prompt", Exit::Usage),
        (
            Error::Read(io::Error::other("x")),
            "stdin_unreadable",
            Exit::NoScript,
        ),
        (Error::TooLarge, "stdin_too_large", Exit::BadScript),
        (
            Error::NotUtf8 { valid_up_to: 4 },
            "stdin_not_utf8",
            Exit::BadScript,
        ),
    ];
    for (error, name, exit) in &errors {
        let shown = error.to_string();
        assert_eq!(error.name(), *name);
        assert!(shown.starts_with(&format!("{name}: ")), "{shown}");
        assert!(
            shown.contains(" — "),
            "{shown}: a next step follows the dash"
        );
        assert!(!shown.contains('\n'), "{shown}: one line");
        assert_eq!(error.exit(), *exit, "{shown}");
    }
    let too_large = errors[2].0.to_string();
    assert!(
        too_large.contains(&STDIN_LIMIT.to_string()),
        "it states the limit: {too_large}"
    );
}
