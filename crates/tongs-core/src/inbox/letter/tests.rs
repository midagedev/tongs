use super::*;

fn who(name: &str) -> Sender {
    Sender::new(name).unwrap()
}

#[test]
fn a_letter_is_written_as_one_line_and_read_back() {
    let letter = Letter::new(who("lead"), "start with the failing test").unwrap();
    let line = letter.line();
    assert_eq!(
        line, b"{\"from\":\"lead\",\"text\":\"start with the failing test\"}\n",
        "one JSON object, the sender first, then the text, and a newline"
    );
    let read = Letter::parse(line.strip_suffix(b"\n").unwrap()).unwrap();
    assert_eq!(
        read, letter,
        "a line the writer wrote reads back as the same letter"
    );
}

#[test]
fn a_text_with_line_breaks_and_quotes_stays_on_one_line() {
    let letter = Letter::new(who("a"), "two\nlines and a \"quote\"").unwrap();
    let line = letter.line();
    assert!(
        line.ends_with(b"\n") && !line.strip_suffix(b"\n").unwrap().contains(&b'\n'),
        "the only newline is the line's own: the text's is escaped"
    );
    assert_eq!(
        Letter::parse(line.strip_suffix(b"\n").unwrap())
            .unwrap()
            .text(),
        "two\nlines and a \"quote\"",
        "and the text reads back exactly"
    );
}

#[test]
fn every_line_the_reader_refuses_is_refused_by_name() {
    let cases: [(&[u8], Cause); 8] = [
        (b"", Cause::NotAMessage),
        (b"   ", Cause::NotAMessage),
        (b"hello", Cause::NotAMessage),
        (b"{\"from\":\"a\"}", Cause::NotAMessage),
        (
            b"{\"from\":\"a\",\"text\":\"x\",\"extra\":1}",
            Cause::NotAMessage,
        ),
        (b"{\"from\":\"\",\"text\":\"x\"}", Cause::BadSender),
        (b"{\"from\":\"a\",\"text\":\"  \"}", Cause::EmptyText),
        (b"\xff\xfe", Cause::NotText),
    ];
    for (line, cause) in cases {
        let fault = Letter::parse(line).unwrap_err();
        assert_eq!(
            fault.cause(),
            cause,
            "the line {:?} is refused as {cause}",
            String::from_utf8_lossy(line)
        );
        let said = fault.to_string();
        assert!(
            said.starts_with(cause.name()),
            "the refusal's text starts with its name, `{}`: {said}",
            cause.name()
        );
        assert!(said.contains(" — "), "and ends with a next step: {said}");
    }
}

#[test]
fn a_line_over_the_bound_is_refused_and_so_is_a_text_that_would_make_one() {
    let long = vec![b'x'; LINE_MAX + 1];
    assert_eq!(
        Letter::parse(&long).unwrap_err().cause(),
        Cause::TooLong,
        "the reader refuses a line over {LINE_MAX} bytes before it reads it"
    );
    let text = "y".repeat(LINE_MAX);
    assert_eq!(
        Letter::new(who("a"), text).unwrap_err().cause(),
        Cause::TooLong,
        "the writer refuses text whose line would be over the bound, so it never writes a line the reader refuses"
    );
    let fits = "z".repeat(LINE_MAX - "{\"from\":\"a\",\"text\":\"\"}".len());
    let letter = Letter::new(who("a"), fits).unwrap();
    assert_eq!(
        letter.line().len(),
        LINE_MAX + 1,
        "a line of exactly the bound, and its newline, is taken"
    );
    assert!(
        Letter::parse(&letter.line()[..LINE_MAX]).is_ok(),
        "and read"
    );
}

#[test]
fn a_sender_is_one_plain_line_of_at_most_64_bytes() {
    for good in ["lead", "nightly build", "build/7", "a", &"x".repeat(64)] {
        assert!(Sender::new(good).is_ok(), "`{good}` is a sender");
    }
    for bad in ["", "  ", "a\nb", "a\u{7}", &"x".repeat(65)] {
        assert_eq!(
            Sender::new(bad).unwrap_err().cause(),
            Cause::BadSender,
            "`{}` is not a sender",
            bad.escape_debug()
        );
    }
}

#[test]
fn an_offset_moves_forward_and_prints_as_a_number() {
    assert_eq!(Offset::START.after(10).after(5).get(), 15, "offsets add");
    assert_eq!(
        Offset::new(7).to_string(),
        "7",
        "and print as the byte count"
    );
}
