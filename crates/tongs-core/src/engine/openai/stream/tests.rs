//! The stream's state machine against byte streams: what each case adds up to, and that where the chunk boundaries fall
//! changes neither the answer nor a single delta.

use super::*;

/// What a sink saw, one line per delta.
#[derive(Default)]
struct Recorder(Vec<String>);

impl Sink for Recorder {
    fn delta(&mut self, delta: Delta<'_>) {
        self.0.push(match delta {
            Delta::Text(text) => format!("text {text}"),
            Delta::Reasoning(text) => format!("reasoning {text}"),
            Delta::CallStart { index, id, name } => format!("call {index} {id} {name}"),
            Delta::CallArgs { index, piece } => format!("args {index} {piece}"),
        });
    }
}

/// How a stream ended and what the sink saw on the way.
#[derive(Debug, PartialEq, Eq)]
struct Run {
    deltas: Vec<String>,
    /// The completion, or the fault with the answer that arrived before it.
    ended: Result<Completion, (Fault, Answer)>,
}

/// Feeds `inputs` to a fresh machine until it ends one way or the other.
fn run_inputs(inputs: &[Input<'_>]) -> Run {
    let mut machine = Machine::default();
    let mut sink = Recorder::default();
    for input in inputs {
        match machine.step(*input, &mut sink) {
            Ok(None) => {}
            Ok(Some(completion)) => {
                return Run {
                    deltas: sink.0,
                    ended: Ok(completion),
                };
            }
            Err(fault) => {
                return Run {
                    deltas: sink.0,
                    ended: Err((fault, machine.take_partial())),
                };
            }
        }
    }
    panic!("the inputs ended with the machine still waiting for more");
}

/// The body in these chunks, then its clean end.
fn run(chunks: &[&[u8]]) -> Run {
    let mut inputs: Vec<Input<'_>> = chunks.iter().map(|chunk| Input::Chunk(chunk)).collect();
    inputs.push(Input::End);
    run_inputs(&inputs)
}

/// Each JSON text as an event, then `[DONE]` when `done` says so.
fn stream(json: &[&str], done: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    for json in json {
        bytes.extend_from_slice(format!("data: {json}\n\n").as_bytes());
    }
    if done {
        bytes.extend_from_slice(b"data: [DONE]\n\n");
    }
    bytes
}

fn completed(run: &Run) -> &Completion {
    run.ended.as_ref().expect("the stream completes")
}

fn faulted(run: &Run) -> &(Fault, Answer) {
    run.ended.as_ref().expect_err("the stream fails")
}

const TEXT: &[&str] = &[
    r#"{"choices":[{"delta":{"role":"assistant","content":""},"finish_reason":null}]}"#,
    r#"{"choices":[{"delta":{"content":"It is "}}]}"#,
    r#"{"choices":[{"delta":{"content":"blue \"x\"\n"}}]}"#,
    r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
    r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":4}}}"#,
];

const CALLS: &[&str] = &[
    r#"{"choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"read","arguments":""}}]}}]}"#,
    r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"pa"}}]}}]}"#,
    r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","type":"function","function":{"name":"write","arguments":"{}"}}]}}]}"#,
    r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"arguments":"th\":\"a\"}"}}]}}]}"#,
    r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
];

const REASONING: &[&str] = &[
    r#"{"choices":[{"delta":{"reasoning_content":"Let me "}}]}"#,
    r#"{"choices":[{"delta":{"reasoning_content":"think."}}]}"#,
    r#"{"choices":[{"delta":{"content":"Done."}}]}"#,
    r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
];

/// Every case the machine must read the same however the bytes are cut.
fn cases() -> Vec<(&'static str, Vec<u8>)> {
    let mut with_error = stream(&TEXT[..2], false);
    with_error.extend_from_slice(
        br#"data: {"error":{"message":"boom","type":"server_error","code":503}}"#,
    );
    with_error
        .extend_from_slice(b"\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"never\"}}]}\n\n");
    let mut no_final_newline = stream(&TEXT[..4], false);
    no_final_newline.extend_from_slice(b"data: [DONE]");
    let mut half_event = stream(&TEXT[..2], false);
    half_event.extend_from_slice(b"data: {\"choices\":[{\"delta\":{\"cont");
    vec![
        ("text", stream(TEXT, true)),
        ("calls", stream(CALLS, true)),
        ("reasoning", stream(REASONING, true)),
        ("error event", with_error),
        ("cut with no finish", stream(&TEXT[..2], false)),
        ("finish with no [DONE]", stream(&TEXT[..4], false)),
        ("[DONE] with no final newline", no_final_newline),
        ("body ends inside an event", half_event),
        ("[DONE] before a finish", stream(&TEXT[..2], true)),
        (
            "not JSON",
            stream(&[TEXT[1], "this is not json", TEXT[2]], true),
        ),
        (
            "CRLF stream",
            String::from_utf8(stream(TEXT, true))
                .expect("text")
                .replace('\n', "\r\n")
                .into_bytes(),
        ),
    ]
}

#[test]
fn where_the_chunks_are_cut_changes_neither_the_answer_nor_a_delta() {
    for (name, bytes) in cases() {
        let whole = run(&[&bytes]);
        for cut in 0..=bytes.len() {
            let (head, tail) = bytes.split_at(cut);
            assert_eq!(run(&[head, tail]), whole, "{name}: split at byte {cut}");
        }
        let singles: Vec<&[u8]> = bytes.chunks(1).collect();
        assert_eq!(run(&singles), whole, "{name}: fed byte by byte");
    }
}

#[test]
fn a_text_answer_is_its_pieces_joined_and_the_empty_role_chunk_says_nothing() {
    let run = run(&[&stream(TEXT, true)]);
    let done = completed(&run);
    assert_eq!(
        done.answer.text, "It is blue \"x\"\n",
        "the text, unescaped"
    );
    assert_eq!(
        done.answer.finish.as_deref(),
        Some("stop"),
        "the finish reason as sent"
    );
    assert!(
        done.answer.calls.is_empty() && done.answer.reasoning.is_empty(),
        "nothing else"
    );
    assert_eq!(
        run.deltas,
        ["text It is ", "text blue \"x\"\n"],
        "one delta a piece, none for the empty content of the role chunk"
    );
}

#[test]
fn reasoning_arrives_apart_from_the_text_in_both_spellings() {
    let run1 = run(&[&stream(REASONING, true)]);
    let done = completed(&run1);
    assert_eq!(done.answer.reasoning, "Let me think.", "the reasoning");
    assert_eq!(done.answer.text, "Done.", "the text");
    assert_eq!(
        run1.deltas,
        ["reasoning Let me ", "reasoning think.", "text Done."],
        "reasoning pieces are their own deltas"
    );

    let other = stream(
        &[
            r#"{"choices":[{"delta":{"reasoning":"vLLM spelling"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"A","reasoning":"A"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"","reasoning":"B"}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ],
        true,
    );
    let run2 = run(&[&other]);
    assert_eq!(
        completed(&run2).answer.reasoning,
        "vLLM spellingAB",
        "a delta that says one piece in both spellings is read once; an empty one yields to the other"
    );
}

#[test]
fn tool_calls_are_assembled_by_index_and_their_arguments_stay_one_string() {
    let run = run(&[&stream(CALLS, true)]);
    let done = completed(&run);
    assert_eq!(
        done.answer.calls,
        [
            Call {
                id: "call_a".into(),
                name: "read".into(),
                arguments: "{\"path\":\"a\"}".into()
            },
            Call {
                id: "call_b".into(),
                name: "write".into(),
                arguments: "{}".into()
            },
        ],
        "two calls, arguments pieces joined as received, in the order they began"
    );
    assert_eq!(
        done.answer.finish.as_deref(),
        Some("tool_calls"),
        "finish reason"
    );
    assert_eq!(
        run.deltas,
        [
            "call 0 call_a read",
            "args 0 {\"pa",
            "call 1 call_b write",
            "args 1 {}",
            "args 0 th\":\"a\"}"
        ],
        "a start for each call, a delta for each non-empty arguments piece, interleaved as they came"
    );
}

#[test]
fn a_call_with_no_id_and_name_at_its_start_or_a_changed_one_later_is_refused() {
    let cases = [
        (
            r#"{"choices":[{"delta":{"tool_calls":[{"function":{"name":"f","arguments":"{}"}}]}}]}"#,
            "a tool call fragment has no index",
        ),
        (
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{}"}}]}}]}"#,
            "tool call 0 begins without an id and a name",
        ),
        (
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"arguments":"{}"}}]}}]}"#,
            "tool call 0 begins without an id and a name",
        ),
    ];
    for (event, why) in cases {
        let run = run(&[&stream(&[event], true)]);
        assert_eq!(faulted(&run).0, Fault::Malformed(why.to_owned()), "{event}");
    }
    let changed = stream(
        &[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"f"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c2","function":{"arguments":"{}"}}]}}]}"#,
        ],
        true,
    );
    assert_eq!(
        faulted(&run(&[&changed])).0,
        Fault::Malformed("tool call 0 changed its id or name after it began".to_owned()),
        "another id on a later fragment of one index"
    );
}

#[test]
fn counts_come_from_usage_then_timings_and_are_reported_only_when_both_are_there() {
    let finish = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    let reported = |prompt, cached| Reused::Reported {
        prompt: Tokens::new(prompt),
        cached: Tokens::new(cached),
    };
    let table: [(&str, Vec<&str>, Reused, Option<u64>); 7] = [
        (
            "usage",
            vec![
                finish,
                r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":4}}}"#,
            ],
            reported(10, 4),
            Some(3),
        ),
        (
            "timings only: the prompt is prompt_n + cache_n",
            vec![
                r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"timings":{"prompt_n":3,"cache_n":97,"predicted_n":5}}"#,
            ],
            reported(100, 97),
            Some(5),
        ),
        (
            "usage wins over timings",
            vec![
                r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"timings":{"prompt_n":1,"cache_n":1,"predicted_n":9}}"#,
                r#"{"choices":[],"usage":{"prompt_tokens":50,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":40}}}"#,
            ],
            reported(50, 40),
            Some(2),
        ),
        (
            "usage with no cached count falls to timings",
            vec![
                r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"timings":{"prompt_n":2,"cache_n":8,"predicted_n":4}}"#,
                r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":4}}"#,
            ],
            reported(10, 8),
            Some(4),
        ),
        (
            "usage with no cached count and no timings reports nothing, not zero cached",
            vec![
                finish,
                r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":4}}"#,
            ],
            Reused::NotReported,
            Some(4),
        ),
        ("no counts at all", vec![finish], Reused::NotReported, None),
        (
            "a null usage on a later chunk does not wipe the counts",
            vec![
                finish,
                r#"{"choices":[],"usage":{"prompt_tokens":6,"completion_tokens":1,"prompt_tokens_details":{"cached_tokens":2}}}"#,
                r#"{"choices":[],"usage":null}"#,
            ],
            reported(6, 2),
            Some(1),
        ),
    ];
    for (name, events, reused, completion) in table {
        let run = run(&[&stream(&events, true)]);
        let done = completed(&run);
        assert_eq!(done.reused, reused, "{name}: reused");
        assert_eq!(
            done.completion,
            completion.map(Tokens::new),
            "{name}: completion tokens"
        );
    }
}

#[test]
fn a_prompt_count_that_overflows_is_refused_not_wrapped() {
    let events = stream(
        &[
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"timings":{"prompt_n":18446744073709551615,"cache_n":1}}"#,
        ],
        true,
    );
    let run = run(&[&events]);
    let (fault, partial) = faulted(&run);
    assert!(
        matches!(fault, Fault::Malformed(what) if what.contains("do not fit a count")),
        "prompt_n + cache_n overflows: {fault:?}"
    );
    assert_eq!(
        partial.finish.as_deref(),
        Some("stop"),
        "the answer that arrived is kept"
    );
}

#[test]
fn the_cache_refusal_is_kept_as_sent() {
    for (sent, kept) in [
        (r#""slot busy""#, "slot busy"),
        (r#"{"why":"evicted"}"#, r#"{"why":"evicted"}"#),
    ] {
        let event = format!(
            r#"{{"choices":[{{"delta":{{}},"finish_reason":"stop"}}],"timings":{{"prompt_n":1,"cache_n":0,"cache_refused":{sent}}}}}"#
        );
        let run = run(&[&stream(&[&event], true)]);
        assert_eq!(
            completed(&run).cache_refused.as_deref(),
            Some(kept),
            "{sent}"
        );
    }
    let run = run(&[&stream(TEXT, true)]);
    assert_eq!(
        completed(&run).cache_refused,
        None,
        "a server that sends none has none"
    );
}

// 2026-12-12: the model a response names is carried to the finished answer, as sent.
#[test]
fn the_model_the_first_chunk_names_is_the_answer_s_and_none_named_is_none() {
    let named = stream(
        &[
            r#"{"model":"served-as","choices":[{"delta":{"content":"a"}}]}"#,
            r#"{"model":"served-as-later","choices":[{"delta":{"content":"b"},"finish_reason":"stop"}]}"#,
        ],
        true,
    );
    let done = run(&[&named]);
    assert_eq!(
        completed(&done).model.as_deref(),
        Some("served-as"),
        "the first name a chunk gives; a server sends the same one on each"
    );
    for (what, event) in [
        (
            "absent",
            r#"{"choices":[{"delta":{"content":"a"},"finish_reason":"stop"}]}"#,
        ),
        (
            "null",
            r#"{"model":null,"choices":[{"delta":{"content":"a"},"finish_reason":"stop"}]}"#,
        ),
        (
            "empty",
            r#"{"model":"","choices":[{"delta":{"content":"a"},"finish_reason":"stop"}]}"#,
        ),
    ] {
        let run = run(&[&stream(&[event], true)]);
        assert_eq!(
            completed(&run).model,
            None,
            "{what}: a server that names none has none"
        );
    }
}

#[test]
fn an_error_event_ends_the_stream_with_what_arrived_and_nothing_after_it_is_read() {
    let (_, bytes) = cases()
        .into_iter()
        .find(|(name, _)| *name == "error event")
        .expect("case");
    let run = run(&[&bytes]);
    let (fault, partial) = faulted(&run);
    assert_eq!(
        *fault,
        Fault::Server(ServerError {
            kind: Some("server_error".into()),
            code: Some("503".into()),
            message: "boom".into()
        }),
        "the error object, its numeric code as text"
    );
    assert_eq!(
        partial.text, "It is ",
        "the text that arrived before the error"
    );
    assert_eq!(
        run.deltas,
        ["text It is "],
        "the event after the error is never read"
    );
}

#[test]
fn a_bare_string_error_is_an_error_too() {
    let run = run(&[b"data: {\"error\":\"overloaded\"}\n\n"]);
    assert_eq!(
        faulted(&run).0,
        Fault::Server(ServerError {
            kind: None,
            code: None,
            message: "overloaded".into()
        }),
        "a string error is its message"
    );
}

#[test]
fn a_body_that_ends_without_both_a_finish_and_done_is_a_cut_that_keeps_what_arrived() {
    let table = [
        (
            "neither",
            stream(&TEXT[..2], false),
            "the body ended with neither a finish reason nor [DONE]",
            "It is ",
        ),
        (
            "a finish but no [DONE]",
            stream(&TEXT[..4], false),
            "the body ended after the finish reason but before [DONE]",
            "It is blue \"x\"\n",
        ),
        (
            "[DONE] but no finish",
            stream(&TEXT[..2], true),
            "[DONE] arrived before a finish reason",
            "It is ",
        ),
        (
            "an empty body",
            Vec::new(),
            "the body ended with neither a finish reason nor [DONE]",
            "",
        ),
    ];
    for (name, bytes, why, text) in table {
        let run = run(&[&bytes]);
        let (fault, partial) = faulted(&run);
        assert_eq!(*fault, Fault::Cut(why.to_owned()), "{name}");
        assert_eq!(partial.text, text, "{name}: the partial answer");
    }
}

#[test]
fn a_broken_connection_is_a_cut_with_its_cause() {
    let run = run_inputs(&[
        Input::Chunk(&stream(&TEXT[..2], false)),
        Input::Broken("connection reset"),
    ]);
    let (fault, partial) = faulted(&run);
    assert_eq!(
        *fault,
        Fault::Cut("the connection broke mid-stream: connection reset".to_owned()),
        "the cause is kept"
    );
    assert_eq!(partial.text, "It is ", "and so is the text");
}

#[test]
fn a_last_done_with_no_newline_still_ends_the_stream() {
    let (_, bytes) = cases()
        .into_iter()
        .find(|(name, _)| *name == "[DONE] with no final newline")
        .expect("case");
    let run = run(&[&bytes]);
    assert_eq!(
        completed(&run).answer.text,
        "It is blue \"x\"\n",
        "the answer is complete"
    );
}

#[test]
fn a_body_that_ends_inside_an_event_is_a_cut_but_a_whole_bad_event_is_not_the_protocol() {
    let (_, half) = cases()
        .into_iter()
        .find(|(name, _)| *name == "body ends inside an event")
        .expect("case");
    let cut = run(&[&half]);
    assert!(
        matches!(&faulted(&cut).0, Fault::Cut(why) if why.starts_with("the body ended inside an event")),
        "half an event at the end of the body: {:?}",
        faulted(&cut).0
    );
    assert_eq!(
        faulted(&cut).1.text,
        "It is ",
        "what arrived before the half event is kept"
    );

    let (_, bad) = cases()
        .into_iter()
        .find(|(name, _)| *name == "not JSON")
        .expect("case");
    let malformed = run(&[&bad]);
    let (fault, partial) = faulted(&malformed);
    assert!(
        matches!(fault, Fault::Malformed(what) if what.contains("this is not json")),
        "a terminated event that is not JSON quotes itself: {fault:?}"
    );
    assert_eq!(partial.text, "It is ", "the text before it is kept");
}

#[test]
fn bytes_after_done_in_the_same_chunk_are_not_read() {
    let mut bytes = stream(TEXT, true);
    bytes.extend_from_slice(b"data: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n\n");
    let run = run(&[&bytes]);
    assert_eq!(
        completed(&run).answer.text,
        "It is blue \"x\"\n",
        "nothing after [DONE]"
    );
}

#[test]
fn a_chunk_that_is_not_the_shape_of_a_chat_chunk_is_not_the_protocol() {
    for event in [
        r#"{"choices":"nope"}"#,
        r"[1,2]",
        r#"{"usage":{"prompt_tokens":-1}}"#,
    ] {
        let run = run(&[&stream(&[event], true)]);
        assert!(
            matches!(&faulted(&run).0, Fault::Malformed(what) if what.contains(event)),
            "{event}: {:?}",
            faulted(&run).0
        );
    }
}

#[test]
fn an_event_of_an_unknown_kind_is_skipped() {
    let events = stream(
        &[
            r#"{"object":"ping"}"#,
            TEXT[1],
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ],
        true,
    );
    let run = run(&[&events]);
    assert_eq!(
        completed(&run).answer.text,
        "It is ",
        "an event with nothing this layer reads changes nothing"
    );
}

/// A stream of about `size` bytes of realistic chunk events, finished and `[DONE]`.
fn big_stream(size: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(size + 1024);
    let mut n = 0_usize;
    while bytes.len() < size {
        let event = format!(
            "data: {{\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"m\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"word{n} \"}},\"finish_reason\":null}}]}}\n\n"
        );
        bytes.extend_from_slice(event.as_bytes());
        n += 1;
    }
    bytes.extend_from_slice(&stream(&[TEXT[3]], true));
    bytes
}

/// Throughput of the framing alone and of the whole machine on a 1 MiB stream, to read with `--release --ignored
/// --nocapture`. It asserts nothing about speed: the report quotes the numbers, and a loose bound here would be a guess.
#[test]
#[ignore = "a measurement: run with --release --ignored --nocapture"]
fn throughput_of_the_decoder_and_the_machine() {
    use std::time::Instant;

    const PASSES: usize = 40;
    // PIN(2026-12-09): a TCP segment of a standard Ethernet path; events straddle it the way they do on a socket.
    const CHUNK: usize = 1448;
    let bytes = big_stream(1024 * 1024);
    let mib = f64::from(u32::try_from(bytes.len()).expect("a 1 MiB fixture")) / (1024.0 * 1024.0);

    let mut framing = Vec::new();
    let mut events = 0_usize;
    for _ in 0..PASSES {
        let mut decoder = SseDecoder::default();
        let started = Instant::now();
        events = 0;
        for chunk in bytes.chunks(CHUNK) {
            decoder
                .feed(chunk, &mut |_| {
                    events += 1;
                    ControlFlow::Continue(())
                })
                .expect("short events");
        }
        framing.push(started.elapsed().as_secs_f64());
    }

    let mut whole = Vec::new();
    let mut deltas = 0_usize;
    for _ in 0..PASSES {
        let mut machine = Machine::default();
        let mut sink = Count(0);
        let started = Instant::now();
        let mut done = None;
        for chunk in bytes.chunks(CHUNK) {
            if let Some(completion) = machine
                .step(Input::Chunk(chunk), &mut sink)
                .expect("a clean stream")
            {
                done = Some(completion);
                break;
            }
        }
        whole.push(started.elapsed().as_secs_f64());
        deltas = sink.0;
        assert!(done.is_some(), "the stream completes");
    }

    let rate = |mut seconds: Vec<f64>| {
        seconds.sort_by(f64::total_cmp);
        let median = seconds[seconds.len() / 2];
        (mib / median, mib / seconds[0])
    };
    let (frame_median, frame_best) = rate(framing);
    let (whole_median, whole_best) = rate(whole);
    eprintln!(
        "fixture {mib:.2} MiB, {events} events, {deltas} deltas, {CHUNK}-byte chunks, {PASSES} passes\n  framing only: median {frame_median:.0} MiB/s, best {frame_best:.0} MiB/s\n  framing + typed decode + answer: median {whole_median:.0} MiB/s, best {whole_best:.0} MiB/s"
    );
}

/// What a sink was told, in order: `heard` for each read of the body and `delta` for each piece of the answer.
#[derive(Default)]
struct Told(Vec<&'static str>);

impl Sink for Told {
    fn delta(&mut self, _delta: Delta<'_>) {
        self.0.push("delta");
    }

    fn heard(&mut self) {
        self.0.push("heard");
    }
}

/// Added 2026-12-13: a read of the body is told to the sink whatever it holds, so a client that watches for a silent
/// connection hears a server that sends only comments, keep-alive lines, empty deltas and usage chunks. FAIL-first: the
/// sink was told of deltas alone, so a server that kept a long tool call alive with comments looked silent.
#[test]
fn every_read_of_the_body_is_told_to_the_sink_before_the_deltas_in_it_and_the_end_is_not() {
    let mut machine = Machine::default();
    let mut sink = Told::default();
    let chunks: [&[u8]; 5] = [
        br#"data: {"choices":[{"delta":{"content":"a"}}]}"#,
        b": keep-alive",
        br#"data: {"choices":[{"delta":{}}]}"#,
        br#"data: {"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#,
        br#"data: {"choices":[{"delta":{"content":"b"},"finish_reason":"stop"}]}"#,
    ];
    for chunk in chunks {
        let framed = [chunk, b"\n\n".as_slice()].concat();
        assert!(machine.step(Input::Chunk(&framed), &mut sink).is_ok());
    }
    assert_eq!(
        sink.0,
        [
            "heard", "delta", "heard", "heard", "heard", "heard", "delta"
        ],
        "one `heard` a read, ahead of the deltas in it; the comment, the empty delta and the usage chunk are reads too"
    );
    let before = sink.0.len();
    assert!(machine.step(Input::End, &mut sink).is_err());
    assert_eq!(sink.0.len(), before, "the end of the body is no read");
}

/// A sink that counts its deltas.
struct Count(usize);

impl Sink for Count {
    fn delta(&mut self, _delta: Delta<'_>) {
        self.0 += 1;
    }
}

/// What the wait after `[DONE]` is worth, on the clock a test pauses: [`ended_within`] takes the body's end as a future,
/// so no socket is involved (a socket and a paused clock do not mix: with the runtime idle on I/O the clock jumps to the
/// nearest timer, which is some other wait's limit).
mod the_drain {
    use std::time::Duration;

    use tokio::time::{Instant, sleep};

    use super::super::ended_within;
    use crate::engine::openai::Timeouts;

    fn millis(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// The most the paused clock rounds a timer up by: tokio's timer ticks in whole milliseconds.
    const TICK: Duration = Duration::from_millis(1);

    /// Waits `end` out under `grace` and returns whether it came in time and the virtual time that passed.
    async fn waited(end: Duration, grace: Duration) -> (bool, Duration) {
        let started = Instant::now();
        let in_time = ended_within(sleep(end), grace).await;
        (in_time, started.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_that_ends_inside_the_product_grace_is_in_time() {
        let (in_time, passed) = waited(millis(50), Timeouts::default().drain).await;
        assert!(
            in_time,
            "an end at 50 ms is inside the product's grace (a body that closes a beat after [DONE] keeps its connection)"
        );
        assert!(
            passed < Timeouts::default().drain,
            "the wait ended with the body ({passed:?}), not with the limit"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_that_ends_after_the_product_grace_is_not_and_the_wait_is_the_grace() {
        let grace = Timeouts::default().drain;
        let (in_time, passed) = waited(millis(150), grace).await;
        assert!(
            !in_time,
            "an end at 150 ms is past the product's grace, and a wait with no limit would hold the answer back"
        );
        assert!(
            passed >= grace && passed <= grace + TICK,
            "the wait lasted the grace ({grace:?}) and no longer, to the timer's tick: {passed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_grace_is_the_one_given_and_not_the_product_default() {
        // The two cases above hold for a drain that ignores its argument and waits the default; these two do not.
        let (short_in_time, short_passed) = waited(millis(50), millis(20)).await;
        assert!(
            !short_in_time && short_passed >= millis(20) && short_passed <= millis(20) + TICK,
            "a 20 ms grace gives up at 20 ms on a body ending at 50 ms: in time {short_in_time}, after {short_passed:?}"
        );
        let (long_in_time, long_passed) = waited(millis(150), millis(500)).await;
        assert!(
            long_in_time && long_passed < millis(500),
            "a 500 ms grace waits out a body ending at 150 ms: in time {long_in_time}, after {long_passed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_zero_grace_waits_for_nothing() {
        let (in_time, passed) = waited(millis(1), Duration::ZERO).await;
        assert!(
            !in_time && passed <= TICK,
            "no grace, no wait: in time {in_time}, after {passed:?}"
        );
    }
}

/// What a real server sent for one step of `tests/shapes`, byte for byte.
fn shape(set: &str, file: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/shapes")
        .join(set)
        .join(file);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A finish chunk and a closing `timings` chunk holding `timings`, as the servers send them.
fn with_timings(timings: &str) -> Vec<u8> {
    stream(
        &[
            r#"{"choices":[{"delta":{"content":"hi"}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            &format!(r#"{{"choices":[],"timings":{timings}}}"#),
        ],
        true,
    )
}

fn figures(tokens: u64, micros: Option<u64>, milli_per_second: Option<u64>) -> Figures {
    Figures {
        tokens: Some(Tokens::new(tokens)),
        micros,
        milli_per_second,
    }
}

#[test]
fn what_a_real_llama_server_and_a_real_bloomery_server_say_of_their_speed_is_read_whole() {
    // Read from the files: llama-server `prompt_n` 18 at `prompt_per_second` 149.85139736428044 over `prompt_ms` 120.119,
    // `predicted_n` 5 at 52.40884137153938 over 76.323 ms; bloomery 17 at 247.6957158956948 over 68.632596 ms, 5 at
    // 73.19023529840916 over 68.315124 ms. A rate is kept in thousandths, rounded to the nearest, a time in microseconds.
    let llama = run(&[&shape("llama", "11-chat-stream-extend.body")]);
    assert_eq!(
        completed(&llama).timed,
        Timed {
            prompt: figures(18, Some(120_119), Some(149_851)),
            predicted: figures(5, Some(76_323), Some(52_409)),
        },
        "llama-server: the prompt tokens it computed (18 of 70, the other 52 cached) and the 5 it wrote"
    );
    let bloomery = run(&[&shape("bloomery", "11-chat-stream-extend.body")]);
    assert_eq!(
        completed(&bloomery).timed,
        Timed {
            prompt: figures(17, Some(68_633), Some(247_696)),
            predicted: figures(5, Some(68_315), Some(73_190)),
        },
        "bloomery: 17 computed (53 cached), 5 written"
    );
}

#[test]
fn a_server_that_sends_times_and_no_rates_gives_times_alone_and_one_that_sends_neither_gives_only_counts()
 {
    let times = run(&[&with_timings(
        r#"{"prompt_n":18,"prompt_ms":120.119,"predicted_n":5,"predicted_ms":76.323}"#,
    )]);
    assert_eq!(
        completed(&times).timed,
        Timed {
            prompt: figures(18, Some(120_119), None),
            predicted: figures(5, Some(76_323), None),
        },
        "times without rates: the rate is the adapter's to make"
    );
    let counts = run(&[&with_timings(
        r#"{"prompt_n":3,"cache_n":97,"predicted_n":5}"#,
    )]);
    assert_eq!(
        completed(&counts).timed,
        Timed {
            prompt: figures(3, None, None),
            predicted: figures(5, None, None),
        },
        "counts and no timing"
    );
    let none = run(&[&stream(TEXT, true)]);
    assert_eq!(
        completed(&none).timed,
        Timed::default(),
        "a stream with no `timings` at all says nothing of speed"
    );
}

#[test]
fn a_timing_figure_that_is_not_a_number_is_no_figure_and_does_not_fault_the_answer() {
    let odd = run(&[&with_timings(
        r#"{"prompt_n":3,"prompt_ms":null,"prompt_per_second":"fast","predicted_n":5,"predicted_ms":-4.0,"predicted_per_second":[1]}"#,
    )]);
    assert_eq!(
        completed(&odd).timed,
        Timed {
            prompt: figures(3, None, None),
            predicted: figures(5, None, None),
        },
        "null, a string, a negative time and an array are each no measurement; the answer is whole"
    );
    assert_eq!(
        completed(&odd).answer.text,
        "hi",
        "the answer arrived in spite of them"
    );
}

/// A captured stream as one run: its body fed whole, then its end.
fn captured_run(set: &str, file: &str) -> Run {
    let body = shape(set, file);
    run(&[&body])
}

#[test]
fn the_report_keeps_which_counts_came_and_the_prompt_rate_of_each_captured_server() {
    let llama = captured_run("llama", "12-chat-stream-repeat.body");
    let report = completed(&llama).report;
    assert_eq!(
        report.usage_prompt,
        Some(Tokens::new(70)),
        "usage.prompt_tokens"
    );
    assert_eq!(
        report.usage_completion,
        Some(Tokens::new(5)),
        "usage.completion_tokens"
    );
    assert_eq!(
        report.usage_cached,
        Some(Tokens::new(66)),
        "prompt_tokens_details.cached_tokens"
    );
    assert_eq!(
        report.timings,
        Some(TimingsReport {
            prompt_read: Some(Tokens::new(4)),
            cache: Some(Tokens::new(66)),
            prompt_rate: Some(Tokens::new(86)),
        }),
        "timings.prompt_n, cache_n and prompt_per_second 86.74 as whole tokens a second"
    );

    let bloomery = captured_run("bloomery", "12-chat-stream-repeat.body");
    let report = completed(&bloomery).report;
    assert_eq!(report.usage_cached, Some(Tokens::new(69)));
    assert_eq!(
        report.timings.and_then(|timings| timings.prompt_rate),
        Some(Tokens::new(24)),
        "prompt_per_second 24.31 on one token read again"
    );
}

#[test]
fn a_server_that_sends_usage_alone_has_no_timings_and_one_that_sends_no_cached_count_has_none() {
    let with_cached = run(&[&stream(TEXT, true)]);
    let report = completed(&with_cached).report;
    assert_eq!(
        (report.usage_prompt, report.usage_cached, report.timings),
        (Some(Tokens::new(10)), Some(Tokens::new(4)), None),
        "usage with a cached count, no timings"
    );
    let bare_usage = stream(
        &[
            TEXT[1],
            TEXT[3],
            r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":3}}"#,
        ],
        true,
    );
    let report = completed(&run(&[&bare_usage])).report;
    assert_eq!(
        (
            report.usage_prompt,
            report.usage_completion,
            report.usage_cached
        ),
        (Some(Tokens::new(10)), Some(Tokens::new(3)), None),
        "a server that counts tokens and not cached ones"
    );
    let nothing = stream(&[TEXT[1], TEXT[3]], true);
    assert_eq!(
        completed(&run(&[&nothing])).report,
        Report::default(),
        "no usage and no timings reports nothing, not zeros"
    );
}

#[test]
fn the_rate_is_the_servers_own_or_the_read_tokens_over_the_read_time_and_never_a_guess() {
    let rate = |timings: &str| {
        let body = stream(
            &[
                TEXT[1],
                TEXT[3],
                &format!(r#"{{"choices":[],"timings":{timings}}}"#),
            ],
            true,
        );
        completed(&run(&[&body]))
            .report
            .timings
            .and_then(|timings| timings.prompt_rate)
    };
    assert_eq!(
        rate(r#"{"prompt_n":200,"prompt_per_second":909.5}"#),
        Some(Tokens::new(909))
    );
    assert_eq!(
        rate(r#"{"prompt_n":200,"prompt_ms":400.0}"#),
        Some(Tokens::new(500)),
        "200 tokens in 400 ms, when no rate is given"
    );
    assert_eq!(rate(r#"{"prompt_n":200}"#), None, "neither: no rate");
    assert_eq!(
        rate(r#"{"prompt_n":200,"prompt_ms":0.0,"prompt_per_second":0.0}"#),
        None,
        "a zero is no measure"
    );
}
