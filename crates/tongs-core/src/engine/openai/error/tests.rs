use super::*;

fn http(status: u16, kind: Option<&str>, message: &str, retry_after: Option<u64>) -> OpenAiError {
    OpenAiError::Http {
        status,
        error: ServerError {
            kind: kind.map(str::to_owned),
            code: None,
            message: message.to_owned(),
        },
        retry_after: retry_after.map(|ms| RetryAfter::Delay(Millis::new(ms))),
    }
}

#[test]
fn an_openai_error_object_gives_its_type_code_and_message() {
    let error = ServerError::of_body(
        br#"{"error":{"message":"slow down","type":"rate_limit_exceeded","param":null,"code":"too_many"}}"#,
    );
    assert_eq!(
        error,
        ServerError {
            kind: Some("rate_limit_exceeded".into()),
            code: Some("too_many".into()),
            message: "slow down".into()
        },
        "a string code is its text, a null param is skipped"
    );
}

#[test]
fn a_numeric_code_is_its_digits_and_a_null_code_is_none() {
    let numeric = ServerError::of_body(
        br#"{"error":{"message":"busy","type":"unavailable_error","code":503}}"#,
    );
    assert_eq!(
        numeric.code.as_deref(),
        Some("503"),
        "bloomery sends the status as a number"
    );
    let null = ServerError::of_body(br#"{"error":{"message":"m","type":"t","code":null}}"#);
    assert_eq!(null.code, None, "a null code is no code");
    let odd = ServerError::of_body(br#"{"error":{"message":"m","code":{"x":1}}}"#);
    assert_eq!(
        odd.code.as_deref(),
        Some(r#"{"x":1}"#),
        "any other value is its JSON text"
    );
}

#[test]
fn a_bare_string_and_a_flat_object_are_errors_too() {
    assert_eq!(
        ServerError::of_body(br#"{"error":"model not loaded"}"#),
        ServerError {
            kind: None,
            code: None,
            message: "model not loaded".into()
        },
        "{{\"error\": \"text\"}}"
    );
    assert_eq!(
        ServerError::of_body(
            br#"{"object":"error","message":"bad request","type":"BadRequestError","code":400}"#
        ),
        ServerError {
            kind: Some("BadRequestError".into()),
            code: Some("400".into()),
            message: "bad request".into()
        },
        "the flat shape vLLM sends"
    );
}

#[test]
fn a_body_that_is_not_an_error_object_keeps_its_start_as_the_message() {
    let html = format!(
        "<html><head><title>502 Bad Gateway</title></head>{}</html>",
        "x".repeat(500)
    );
    let error = ServerError::of_body(html.as_bytes());
    assert_eq!(
        (error.kind, error.code),
        (None, None),
        "no type and no code"
    );
    assert!(
        error
            .message
            .starts_with("<html><head><title>502 Bad Gateway"),
        "the start of the page"
    );
    assert_eq!(
        error.message.chars().count(),
        SNIPPET_CHARS + 1,
        "cut to the limit, then an ellipsis"
    );
    assert!(error.message.ends_with('…'), "and it says it was cut");

    assert_eq!(
        ServerError::of_body(b"").message,
        "",
        "an empty body is an empty message"
    );
    assert_eq!(
        ServerError::of_body(br#"{"data":[]}"#).message,
        r#"{"data":[]}"#,
        "JSON with no error object in it is shown as it is"
    );
}

#[test]
fn a_snippet_cuts_on_a_character_not_a_byte() {
    let text = "é".repeat(SNIPPET_CHARS + 5);
    let message = ServerError::of_body(text.as_bytes()).message;
    assert_eq!(
        message.chars().count(),
        SNIPPET_CHARS + 1,
        "two-byte characters are counted as one"
    );
    assert!(
        message.starts_with('é') && message.ends_with('…'),
        "and none is split"
    );
    let binary = ServerError::of_body(&[0xff, 0xfe, b'o', b'k']);
    assert!(
        binary.message.ends_with("ok"),
        "bytes that are not UTF-8 are shown as replacement characters"
    );
}

#[test]
fn display_follows_name_what_next_step() {
    let all = [
        OpenAiError::Connect {
            url: "http://h/v1".into(),
            detail: "refused".into(),
        },
        http(503, Some("unavailable"), "loading", Some(2000)),
        OpenAiError::StreamError {
            error: ServerError {
                kind: Some("server_error".into()),
                code: Some("500".into()),
                message: "boom".into(),
            },
            partial: Answer::default(),
        },
        OpenAiError::StreamCut {
            partial: Answer::default(),
            why: "the body ended".into(),
        },
        OpenAiError::FirstTokenTimeout {
            waited: Millis::new(30_000),
        },
        OpenAiError::Malformed {
            what: "not JSON".into(),
            partial: Answer::default(),
        },
    ];
    for error in all {
        let text = error.to_string();
        let (name, rest) = text.split_once(": ").expect("a name, a colon and a space");
        assert!(
            name.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
            "{text}: the name is a snake_case word"
        );
        assert!(rest.contains(" — "), "{text}: a next step follows the dash");
    }
    assert_eq!(
        http(503, Some("unavailable"), "loading", None).to_string(),
        "http_503: the server refused the request: loading (type unavailable) — the server failed; ask again, or look at its log",
        "one whole line, to pin the shape"
    );
}

#[test]
fn each_http_failure_has_the_class_design_6_3_gives_it() {
    let connect = OpenAiError::Connect {
        url: "u".into(),
        detail: "d".into(),
    };
    let table = [
        ("connect", connect, Retry::Transient { retry_after: None }),
        (
            "502",
            http(502, None, "", None),
            Retry::Transient { retry_after: None },
        ),
        (
            "504",
            http(504, None, "", None),
            Retry::Transient { retry_after: None },
        ),
        (
            "503 with Retry-After carries the delay",
            http(503, None, "", Some(7000)),
            Retry::Transient {
                retry_after: Some(RetryAfter::Delay(Millis::new(7000))),
            },
        ),
        (
            "503 without it is still transient",
            http(503, None, "", None),
            Retry::Transient { retry_after: None },
        ),
        (
            "500",
            http(500, Some("server_error"), "other", None),
            Retry::Final,
        ),
        ("501", http(501, None, "", None), Retry::Final),
        ("401", http(401, None, "", None), Retry::Final),
        // RE-PIN(2026-12-12): 429 was `Final` under the name "429 is not in the table": design §6.3 listed no rate
        // limit, and a run that met one ended at once (a hosted service's burst of 429s ended a run at 0.5 s with exit
        // 75). The class is `Transient` now, with the server's delay. FAIL-first: before the change this row read
        // `Retry::Final`.
        (
            "429 is transient and carries the delay",
            http(429, None, "", Some(1000)),
            Retry::Transient {
                retry_after: Some(RetryAfter::Delay(Millis::new(1000))),
            },
        ),
        (
            "520 is transient: a proxy whose service failed",
            http(520, None, "", None),
            Retry::Transient { retry_after: None },
        ),
        (
            "525 is final: a certificate no wait repairs",
            http(525, None, "", None),
            Retry::Final,
        ),
        (
            "529 is transient: an overloaded server",
            http(529, None, "", None),
            Retry::Transient { retry_after: None },
        ),
        (
            "400 context full",
            http(400, Some("exceed_context_size_error"), "", None),
            Retry::ContextFull,
        ),
        (
            "400 any other",
            http(400, Some("invalid_request_error"), "", None),
            Retry::Final,
        ),
        (
            "500 unreadable call",
            http(
                500,
                Some("server_error"),
                "tool-call markup: unterminated",
                None,
            ),
            Retry::Unreadable,
        ),
        (
            "an unreadable call needs the 500",
            http(
                502,
                Some("server_error"),
                "tool-call markup: unterminated",
                None,
            ),
            Retry::Transient { retry_after: None },
        ),
    ];
    for (name, error, class) in table {
        assert_eq!(error.retryable(), class, "{name}");
    }
}

#[test]
fn a_failure_after_the_stream_began_has_the_class_design_6_3_gives_it() {
    let table = [
        (
            "stream error: unreadable call",
            OpenAiError::StreamError {
                error: ServerError {
                    kind: Some("server_error".into()),
                    code: None,
                    message: "tool-call markup: x".into(),
                },
                partial: Answer::default(),
            },
            Retry::Unreadable,
        ),
        (
            "stream error: any other",
            OpenAiError::StreamError {
                error: ServerError {
                    kind: Some("server_error".into()),
                    code: None,
                    message: "boom".into(),
                },
                partial: Answer::default(),
            },
            Retry::Resumable,
        ),
        (
            "cut",
            OpenAiError::StreamCut {
                partial: Answer::default(),
                why: String::new(),
            },
            Retry::Transient { retry_after: None },
        ),
        (
            "a finished answer with no [DONE]",
            OpenAiError::StreamCut {
                partial: Answer {
                    finish: Some("stop".to_owned()),
                    ..Answer::default()
                },
                why: String::new(),
            },
            Retry::Resumable,
        ),
        (
            "first byte timeout",
            OpenAiError::FirstTokenTimeout {
                waited: Millis::new(1),
            },
            Retry::Final,
        ),
        (
            "malformed",
            OpenAiError::Malformed {
                what: String::new(),
                partial: Answer::default(),
            },
            Retry::Final,
        ),
    ];
    for (name, error, class) in table {
        assert_eq!(error.retryable(), class, "{name}");
    }
}

#[test]
fn the_state_table_reads_status_type_message_and_retry_after_and_nothing_else() {
    let error = |kind: Option<&str>, message: &str| ServerError {
        kind: kind.map(str::to_owned),
        code: None,
        message: message.to_owned(),
    };
    let wait = Some(RetryAfter::Delay(Millis::new(2_000)));
    let dated = Some(RetryAfter::At(UnixMillis::new(1_800_000_000_000)));
    let table = [
        (
            503,
            error(Some("unavailable_error"), "Loading model"),
            None,
            Some(ServerState::Loading),
        ),
        (
            503,
            error(Some("unavailable_error"), "Loading model"),
            wait,
            Some(ServerState::Loading),
        ),
        (
            503,
            error(Some("unavailable_error"), "queue full"),
            wait,
            Some(ServerState::Busy {
                retry_after: RetryAfter::Delay(Millis::new(2_000)),
            }),
        ),
        (
            503,
            error(Some("unavailable_error"), "queue full"),
            dated,
            Some(ServerState::Busy {
                retry_after: RetryAfter::At(UnixMillis::new(1_800_000_000_000)),
            }),
        ),
        (
            503,
            error(Some("unavailable_error"), "queue full"),
            None,
            None,
        ),
        (503, error(Some("unavailable"), "Loading model"), None, None),
        (503, error(None, "Loading model"), None, None),
        (
            500,
            error(Some("unavailable_error"), "Loading model"),
            None,
            None,
        ),
        (401, error(None, ""), None, Some(ServerState::Unauthorized)),
        (
            403,
            error(Some("permission_error"), "no"),
            None,
            Some(ServerState::Unauthorized),
        ),
        (429, error(Some("rate_limit_error"), "slow"), wait, None),
        (404, error(None, "no route"), None, None),
    ];
    for (status, error, retry_after, expected) in table {
        assert_eq!(
            ServerState::of_refusal(status, &error, retry_after),
            expected,
            "{status} {error:?} retry-after {retry_after:?}"
        );
    }
}

#[test]
fn a_refusal_in_the_middle_of_a_session_says_the_states_words_too() {
    let loading = OpenAiError::Http {
        status: 503,
        error: ServerError {
            kind: Some("unavailable_error".to_owned()),
            code: Some("503".to_owned()),
            message: "Loading model".to_owned(),
        },
        retry_after: None,
    };
    let text = loading.to_string();
    assert!(
        text.starts_with("http_503: ") && text.contains("answers when its model is loaded"),
        "{text}"
    );
}
