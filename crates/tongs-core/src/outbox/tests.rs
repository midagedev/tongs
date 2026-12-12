use super::*;

fn stamp(at: UnixMillis) -> String {
    format!("@{}", at.get())
}

fn session() -> SessionId {
    SessionId::from_bytes([9; 16])
}

#[test]
fn a_line_is_one_json_object_in_a_fixed_order_ending_in_a_newline() {
    let outbox = Outbox::new(Path::new("/tmp/out.jsonl"), stamp).unwrap();
    let line = outbox.line(session(), 2, UnixMillis::new(5), "half \"done\"\nnext");
    assert_eq!(
        String::from_utf8(line).unwrap(),
        "{\"at\":\"@5\",\"session\":\"09090909090909090909090909090909\",\"turn\":2,\"text\":\"half \\\"done\\\"\\nnext\"}\n",
        "at, session, turn and text, and a text with a line break stays on one line"
    );
}

#[test]
fn the_text_bound_counts_bytes_and_refuses_blank_text() {
    assert_eq!(Outbox::check(&"x".repeat(TEXT_MAX)), Ok(()), "at the bound");
    assert_eq!(
        Outbox::check(&"x".repeat(TEXT_MAX + 1)),
        Err(OutboxError::TooLong {
            bytes: TEXT_MAX + 1
        }),
        "one byte over"
    );
    assert_eq!(
        Outbox::check(" \n\t"),
        Err(OutboxError::Empty),
        "blank text"
    );
    let two_byte = "é".repeat(TEXT_MAX / 2 + 1);
    assert!(
        Outbox::check(&two_byte).is_err(),
        "the bound is bytes, not characters: {} characters are {} bytes",
        two_byte.chars().count(),
        two_byte.len()
    );
}

#[test]
fn every_refusal_names_itself_first_and_ends_with_a_next_step() {
    let refusals = [
        OutboxError::NotAbsolute { path: "out".into() },
        OutboxError::Empty,
        OutboxError::TooLong { bytes: 5000 },
        OutboxError::Full,
        OutboxError::OutsideRun,
        OutboxError::Unwritable {
            path: "/x".into(),
            detail: "denied".into(),
        },
    ];
    for refusal in refusals {
        let said = refusal.to_string();
        assert!(
            said.starts_with(refusal.name()),
            "the text starts with the name: {said}"
        );
        assert!(said.contains(" — "), "and ends with a next step: {said}");
        assert!(
            refusal.for_model().starts_with(refusal.name()),
            "the model's text names it too: {}",
            refusal.for_model()
        );
    }
}
