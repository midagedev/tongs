//! The wire: chat completions streamed and not, reasoning, calls, the counts a server reports, the model list.

use serde_json::{Value, json};
use tongs_fake::{Answer, CountsMode, Finish, Profile, Reply, Spoken, StatusCode, ToolCallReply};

use crate::support::{
    Res, assistant, call, chat, cost, count, echoed, field, request, start, start_as, streaming,
    text, unit, usage, user,
};

/// RE-PIN(2026-12-09): the first fake counted the answer's text ("hello there", 11 bytes, 3 tokens, total 11). Design
/// §15.1 and §4.3: the next prompt is the last one plus the answer's unit, so an answer costs its unit, 11 tokens
/// (derived below), and the total is 19.
#[tokio::test]
async fn a_text_reply_is_a_chat_completion_with_usage_and_timings() -> Res<()> {
    let server = start([Reply::text("hello there")]).await?;
    let sent = request(&[user("hi")]).to_string();
    let answer = call(server.addr(), "POST", "/v1/chat/completions", &sent).await?;

    assert_eq!(answer.status, 200, "a scripted text reply is a 200");
    // RE-PIN(2026-12-09): the first fake sent `application/json`. Both captured servers append the charset
    // (`tests/shapes/*/10-chat-cold.headers`), and this server writes like bloomery.
    assert_eq!(
        answer.header("content-type"),
        Some("application/json; charset=utf-8"),
        "a non-stream answer is JSON, as the captured servers write it"
    );
    assert!(
        answer.complete,
        "a whole answer ends the way HTTP says it does"
    );
    let body = answer.json()?;
    assert_eq!(
        text(&body, "/object")?,
        "chat.completion",
        "the object kind is OpenAI's"
    );
    assert_eq!(
        text(&body, "/model")?,
        "m1",
        "the answer echoes the requested model"
    );
    assert_eq!(
        text(&body, "/choices/0/message/role")?,
        "assistant",
        "the answer is an assistant message"
    );
    assert_eq!(
        text(&body, "/choices/0/message/content")?,
        "hello there",
        "the scripted text is the content"
    );
    assert_eq!(
        text(&body, "/choices/0/finish_reason")?,
        "stop",
        "a text answer finishes with stop"
    );
    assert!(
        body.pointer("/choices/0/message/reasoning_content")
            .is_none(),
        "an answer with no reasoning has no reasoning_content: {body}"
    );
    // Derived: the user message renders as {"content":"hi","role":"user"}, 30 bytes, 8 tokens; nothing is held yet. The
    // answer is the unit {"content":"hello there","role":"assistant"}, 44 bytes, 11 tokens: what the next prompt
    // charges for it.
    let answer_tokens = cost(&unit("assistant", "hello there"));
    assert_eq!(answer_tokens, 11, "the answer's unit is 44 bytes");
    assert_eq!(
        usage(&body)?,
        (8, 0),
        "prompt_tokens follows the one-token-per-four-bytes rule and nothing is cached"
    );
    assert_eq!(
        count(&body, "/usage/completion_tokens")?,
        answer_tokens,
        "completion_tokens is what the answer's unit costs in the next prompt"
    );
    assert_eq!(
        count(&body, "/usage/total_tokens")?,
        8 + answer_tokens,
        "total_tokens is prompt plus completion"
    );
    assert_eq!(
        (
            count(&body, "/timings/prompt_n")?,
            count(&body, "/timings/cache_n")?,
            count(&body, "/timings/predicted_n")?
        ),
        (8, 0, answer_tokens),
        "a slot server also reports timings: prompt_n is what it read again"
    );

    let recorded = server.requests();
    let [only] = recorded.as_slice() else {
        return Err(format!("one request expected, got {}", recorded.len()).into());
    };
    assert_eq!(
        (
            only.method.as_str(),
            only.path.as_str(),
            only.body.as_str(),
            only.status
        ),
        (
            "POST",
            "/v1/chat/completions",
            sent.as_str(),
            StatusCode::OK
        ),
        "the request is recorded as sent"
    );
    assert_eq!(
        (
            only.prompt_tokens.map(tongs_fake::Tokens::get),
            only.cached_tokens.map(tongs_fake::Tokens::get)
        ),
        (Some(8), Some(0)),
        "and with the counts it was answered with"
    );
    Ok(server.shutdown().await?)
}

/// The next prompt is the last one plus its answer's unit plus what is new, so the counts of two requests add up.
#[tokio::test]
async fn the_next_prompt_is_the_last_prompt_plus_the_completion_plus_what_is_new() -> Res<()> {
    let server = start([Reply::text("hello there"), Reply::text("next")]).await?;
    let first = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
    let second = chat(
        server.addr(),
        &request(&[user("hi"), assistant("hello there"), user("more")]),
    )
    .await?
    .json()?;

    assert_eq!(
        count(&second, "/usage/prompt_tokens")?,
        count(&first, "/usage/prompt_tokens")?
            + count(&first, "/usage/completion_tokens")?
            + cost(&unit("user", "more")),
        "the second prompt is the first prompt, the first completion and the new message"
    );
    assert_eq!(
        count(&second, "/usage/prompt_tokens_details/cached_tokens")?,
        count(&first, "/usage/prompt_tokens")? + count(&first, "/usage/completion_tokens")?,
        "and everything but the new message is cached"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_stream_is_events_that_end_in_done_and_carry_the_counts_the_mode_says() -> Res<()> {
    let server = start([
        Reply::text("hello there, friend"),
        Reply::text("hello again"),
    ])
    .await?;
    let asked = chat(server.addr(), &streaming(&[user("hi")], true)).await?;

    assert_eq!(asked.status, 200, "a scripted text reply is a 200");
    assert_eq!(
        asked.header("content-type"),
        Some("text/event-stream"),
        "a stream is server-sent events"
    );
    assert!(
        asked.complete,
        "a finished stream ends with HTTP's closing chunk"
    );
    let events = asked.events()?;
    assert_eq!(
        events.last(),
        Some(&"[DONE]"),
        "a finished stream ends with the [DONE] event"
    );
    let chunks = asked.chunks()?;
    let first = chunks.first().ok_or("no chunk")?;
    assert_eq!(
        text(first, "/choices/0/delta/role")?,
        "assistant",
        "the first chunk carries the role"
    );
    let mut content = String::new();
    for chunk in &chunks {
        if let Some(piece) = chunk
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            content.push_str(piece);
        }
    }
    assert_eq!(
        content, "hello there, friend",
        "the content deltas add up to the scripted text"
    );
    assert!(
        chunks.len() >= 5,
        "19 characters in pieces of 8 plus role, finish and usage is at least five chunks, got {}",
        chunks.len()
    );
    let finish = chunks.iter().rev().nth(1).ok_or("no finish chunk")?;
    assert_eq!(
        text(finish, "/choices/0/finish_reason")?,
        "stop",
        "the chunk before the usage chunk finishes the answer"
    );
    assert!(
        finish.get("timings").is_none() && finish.get("usage").is_none(),
        "with a usage chunk to follow, the finish chunk carries neither: {finish}"
    );
    let last = chunks.last().ok_or("no usage chunk")?;
    assert_eq!(
        field(last, "/choices")?,
        &json!([]),
        "the usage chunk has no choices, as OpenAI's has none"
    );
    assert_eq!(
        usage(last)?,
        (8, 0),
        "the stream reports the same counts a non-stream answer does"
    );
    assert_eq!(
        count(last, "/timings/prompt_n")? + count(last, "/timings/cache_n")?,
        8,
        "the last chunk carries the timings, and the prompt is prompt_n + cache_n"
    );

    let quiet = chat(server.addr(), &streaming(&[user("hi")], false)).await?;
    assert!(
        !quiet.body.contains("\"usage\""),
        "a stream not asked for usage carries none: {}",
        quiet.body
    );
    assert!(
        quiet.complete,
        "a finished stream ends with HTTP's closing chunk"
    );
    let quiet_chunks = quiet.chunks()?;
    let quiet_last = quiet_chunks.last().ok_or("no chunk")?;
    assert_eq!(
        text(quiet_last, "/choices/0/finish_reason")?,
        "stop",
        "with no usage chunk the finish chunk is the last"
    );
    assert!(
        quiet_last.get("timings").is_some(),
        "and it carries the timings, which a slot server sends whether or not usage was asked for: {quiet_last}"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_tool_call_keeps_its_argument_string_whole_in_both_forms() -> Res<()> {
    let arguments = r#"{"command": "ls  -la", "n":1.0}"#;
    let call = ToolCallReply::new("call_1", "shell", arguments);
    let server = start([Reply::tool_call(call.clone()), Reply::tool_call(call)]).await?;

    let plain = chat(server.addr(), &request(&[user("list")]))
        .await?
        .json()?;
    // RE-PIN(2026-12-09): the first fake sent `null`. Both captured servers send `""` for a non-stream answer of calls
    // with no text (`tests/shapes/*/20-tool-call.body`); OpenAI's own wire sends `null` (`shapes.rs` and
    // `validation.rs` hold that profile's side).
    assert_eq!(
        field(&plain, "/choices/0/message/content")?,
        &json!(""),
        "calls without text have an empty content on the captured servers"
    );
    assert_eq!(
        text(&plain, "/choices/0/message/tool_calls/0/id")?,
        "call_1",
        "the call keeps its id"
    );
    assert_eq!(
        text(&plain, "/choices/0/message/tool_calls/0/function/name")?,
        "shell",
        "the call keeps its tool name"
    );
    assert_eq!(
        text(&plain, "/choices/0/message/tool_calls/0/function/arguments")?,
        arguments,
        "arguments stay the server's string"
    );
    assert_eq!(
        text(&plain, "/choices/0/finish_reason")?,
        "tool_calls",
        "an answer with calls finishes with tool_calls"
    );

    let streamed = chat(server.addr(), &streaming(&[user("list")], false)).await?;
    let mut joined = String::new();
    let mut header_seen = false;
    for chunk in streamed.chunks()? {
        if let Some(name) = chunk.pointer("/choices/0/delta/tool_calls/0/function/name") {
            assert_eq!(name, "shell", "the call's header delta names the tool");
            assert_eq!(
                text(&chunk, "/choices/0/delta/tool_calls/0/id")?,
                "call_1",
                "the header delta carries the id"
            );
            header_seen = true;
        }
        if let Some(piece) = chunk
            .pointer("/choices/0/delta/tool_calls/0/function/arguments")
            .and_then(Value::as_str)
        {
            joined.push_str(piece);
        }
    }
    assert!(header_seen, "the stream carries the call's header delta");
    assert_eq!(
        joined, arguments,
        "the argument deltas add up to the scripted string, byte for byte"
    );
    assert!(
        streamed.body.contains("\"finish_reason\":\"tool_calls\""),
        "the stream finishes with tool_calls"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn parallel_calls_each_have_their_own_index_in_a_stream() -> Res<()> {
    let answer = Answer::text("go")
        .with_call(ToolCallReply::new("a", "read", "{\"p\":1}"))
        .with_call(ToolCallReply::new("b", "list", "{}"));
    let server = start([Reply::Answer(answer)]).await?;
    let streamed = chat(server.addr(), &streaming(&[user("two")], false)).await?;

    let mut starts = Vec::new();
    for chunk in streamed.chunks()? {
        if let Some(name) = chunk.pointer("/choices/0/delta/tool_calls/0/function/name") {
            starts.push((
                count(&chunk, "/choices/0/delta/tool_calls/0/index")?,
                name.as_str().unwrap_or_default().to_owned(),
            ));
        }
    }
    assert_eq!(
        starts,
        [(0, "read".to_owned()), (1, "list".to_owned())],
        "each call's header delta carries the call's own place among the calls"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn reasoning_streams_before_the_text_and_is_a_field_of_a_json_body() -> Res<()> {
    let reply = Reply::Answer(Answer::text("It is blue.").with_reasoning("Light scatters in air."));
    let server = start([reply.clone(), reply]).await?;

    let streamed = chat(server.addr(), &streaming(&[user("why")], false)).await?;
    let mut kinds = String::new();
    let mut reasoning = String::new();
    let mut content = String::new();
    for chunk in streamed.chunks()? {
        if let Some(piece) = chunk
            .pointer("/choices/0/delta/reasoning_content")
            .and_then(Value::as_str)
        {
            kinds.push('r');
            reasoning.push_str(piece);
        } else if let Some(piece) = chunk
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
            .filter(|piece| !piece.is_empty())
        {
            kinds.push('t');
            content.push_str(piece);
        }
    }
    assert_eq!(
        kinds, "rrrtt",
        "22 characters of reasoning are three deltas and 11 of text are two, reasoning first"
    );
    assert_eq!(
        reasoning, "Light scatters in air.",
        "the reasoning deltas add up to the scripted reasoning"
    );
    assert_eq!(
        content, "It is blue.",
        "the text deltas add up to the scripted text, without the reasoning"
    );

    let plain = chat(server.addr(), &request(&[user("why")]))
        .await?
        .json()?;
    assert_eq!(
        text(&plain, "/choices/0/message/reasoning_content")?,
        "Light scatters in air.",
        "a JSON body carries the reasoning as its own field"
    );
    assert_eq!(
        text(&plain, "/choices/0/message/content")?,
        "It is blue.",
        "and the content stays the text"
    );
    Ok(server.shutdown().await?)
}

/// The answer unit is the message a client sends back for the answer, built here from the stream's own bytes by hand;
/// the expected cost is the hand-written render's. A unit that differs (a missing `reasoning_content`, another key set)
/// would not match what the client echoes, and the answer would not be held.
#[tokio::test]
async fn the_answer_unit_is_the_message_a_client_echoes() -> Res<()> {
    let call = ToolCallReply::new("call_1", "read", r#"{"path":"a"}"#);
    let cases = [
        (Answer::text("hello there"), unit("assistant", "hello there")),
        (
            Answer::text("It is blue.").with_reasoning("Light scatters."),
            r#"{"content":"It is blue.","reasoning_content":"Light scatters.","role":"assistant"}"#
                .to_owned(),
        ),
        (
            Answer::tool_call(call),
            r#"{"content":"","role":"assistant","tool_calls":[{"function":{"arguments":"{\"path\":\"a\"}","name":"read"},"id":"call_1","type":"function"}]}"#
                .to_owned(),
        ),
    ];
    for (answer, rendered) in cases {
        let server = start([Reply::Answer(answer), Reply::text("next")]).await?;
        let streamed = chat(server.addr(), &streaming(&[user("hi")], true)).await?;
        let message = echoed(&streamed.chunks()?)?;
        let second = chat(
            server.addr(),
            &request(&[user("hi"), message.clone(), user("more")]),
        )
        .await?
        .json()?;

        let held = cost(&unit("user", "hi")) + cost(&rendered);
        assert_eq!(
            usage(&second)?,
            (held + cost(&unit("user", "more")), held),
            "the answer {message} is held whole as the unit {rendered}"
        );
        server.shutdown().await?;
    }
    Ok(())
}

/// The same, for a body that is not a stream: the message the client takes from `choices[0].message` and sends back is
/// the answer's unit, whichever form delivered it. (The wire and the unit write the message in one place; this holds
/// them to it.)
#[tokio::test]
async fn the_non_stream_answer_is_held_as_the_message_a_client_echoes() -> Res<()> {
    let call = ToolCallReply::new("call_1", "read", r#"{"path":"a"}"#);
    let answers = [
        Answer::text("hello there"),
        Answer::text("It is blue.").with_reasoning("Light scatters."),
        Answer::tool_call(call),
    ];
    for answer in answers {
        let server = start([Reply::Answer(answer), Reply::text("next")]).await?;
        let plain = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
        let message = field(&plain, "/choices/0/message")?.clone();
        let second = chat(
            server.addr(),
            &request(&[user("hi"), message.clone(), user("more")]),
        )
        .await?
        .json()?;
        let held = usage(&plain)?.0 + count(&plain, "/usage/completion_tokens")?;
        assert_eq!(
            usage(&second)?,
            (held + cost(&unit("user", "more")), held),
            "the message {message} the client took from the body is held whole: the prompt and the answer's own tokens"
        );
        server.shutdown().await?;
    }
    Ok(())
}

/// Design §3.4 tells a client to write `null` for calls with no text, and both captured servers send `""`. A chat
/// template reads the two the same [u: from the templates' handling of a missing content; no capture sends a null one
/// back], so the answer is held as one unit whichever the client sends. The cases differ only in that field.
#[tokio::test]
async fn a_null_content_and_an_empty_one_are_the_same_unit() -> Res<()> {
    let call = ToolCallReply::new("call_1", "read", r#"{"path":"a"}"#);
    let held = cost(&unit("user", "hi"))
        + cost(
            r#"{"content":"","role":"assistant","tool_calls":[{"function":{"arguments":"{\"path\":\"a\"}","name":"read"},"id":"call_1","type":"function"}]}"#,
        );
    for (content, written) in [(json!(""), "an empty string"), (Value::Null, "null")] {
        let server = start([Reply::tool_call(call.clone()), Reply::text("next")]).await?;
        let streamed = chat(server.addr(), &streaming(&[user("hi")], true)).await?;
        let mut message = echoed(&streamed.chunks()?)?;
        message["content"] = content;
        let second = chat(
            server.addr(),
            &request(&[user("hi"), message, user("more")]),
        )
        .await?
        .json()?;
        assert_eq!(
            usage(&second)?,
            (held + cost(&unit("user", "more")), held),
            "a client that writes {written} for the content of its calls holds the same prompt"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn counts_modes_say_which_counts_reach_the_client() -> Res<()> {
    let table = [
        (CountsMode::Usage, true, false),
        (CountsMode::UsageAndTimings, true, true),
        (CountsMode::TimingsOnly, false, true),
        (CountsMode::Unreported, false, false),
    ];
    for (mode, has_usage, has_timings) in table {
        let replies = [Reply::text("a"), Reply::text("b"), Reply::text("c")];
        let server = start_as(Profile::Bloomery, |builder| builder.counts(mode), replies).await?;

        let plain = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
        assert_eq!(
            plain.get("usage").is_some(),
            has_usage,
            "{mode:?}: usage in a JSON body: {plain}"
        );
        assert_eq!(
            plain.get("timings").is_some(),
            has_timings,
            "{mode:?}: timings in a JSON body: {plain}"
        );

        for include_usage in [true, false] {
            // An exact repeat of the first request: the slot re-reads its last token, so 7 of 8 tokens are cached.
            let streamed = chat(server.addr(), &streaming(&[user("hi")], include_usage)).await?;
            let chunks = streamed.chunks()?;
            let with_usage: Vec<&Value> = chunks
                .iter()
                .filter(|chunk| chunk.get("usage").is_some())
                .collect();
            let with_timings: Vec<&Value> = chunks
                .iter()
                .filter(|chunk| chunk.get("timings").is_some())
                .collect();
            assert_eq!(
                with_usage.len(),
                usize::from(has_usage && include_usage),
                "{mode:?}, include_usage {include_usage}: usage rides in one chunk, and only when asked for"
            );
            assert_eq!(
                with_timings.len(),
                usize::from(has_timings),
                "{mode:?}, include_usage {include_usage}: timings ride in one chunk, whether or not usage was asked for"
            );
            if let Some(timed) = with_timings.first() {
                assert_eq!(
                    chunks.last(),
                    Some(*timed),
                    "{mode:?}: the timings are in the last chunk before [DONE]"
                );
                assert_eq!(
                    (
                        count(timed, "/timings/prompt_n")?,
                        count(timed, "/timings/cache_n")?
                    ),
                    (1, 7),
                    "{mode:?}: the prompt is prompt_n + cache_n: one token read again, seven cached"
                );
            }
            if let Some(counted) = with_usage.first() {
                assert_eq!(
                    usage(counted)?,
                    (8, 7),
                    "{mode:?}: usage reports the same prompt and cached counts"
                );
            }
        }
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_model_list_names_the_configured_models_and_uses_no_reply() -> Res<()> {
    let server = start([Reply::text("only")]).await?;
    let listed = call(server.addr(), "GET", "/v1/models", "").await?;
    assert_eq!(listed.status, 200, "the model list is served");
    let body = listed.json()?;
    assert_eq!(text(&body, "/object")?, "list", "it is a list");
    assert_eq!(
        text(&body, "/data/0/id")?,
        "tongs-fake",
        "the default model is the fake's own name"
    );
    assert_eq!(
        text(&body, "/data/0/object")?,
        "model",
        "each entry is a model"
    );
    let wrong_method = call(server.addr(), "POST", "/v1/models", "{}").await?;
    assert_eq!(wrong_method.status, 405, "the list takes GET only");
    assert_eq!(
        wrong_method.header("allow"),
        Some("GET"),
        "a 405 names the method that is allowed"
    );
    let used = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
    assert_eq!(
        text(&used, "/choices/0/message/content")?,
        "only",
        "listing models used none of the script"
    );
    server.shutdown().await?;

    let tuned = start_as(
        Profile::Slot,
        |builder| builder.models(["alpha", "beta"]),
        [],
    )
    .await?;
    let body = call(tuned.addr(), "GET", "/v1/models", "").await?.json()?;
    assert_eq!(
        (text(&body, "/data/0/id")?, text(&body, "/data/1/id")?),
        ("alpha", "beta"),
        "the configured ids are listed in order"
    );
    Ok(tuned.shutdown().await?)
}

#[tokio::test]
async fn the_model_name_defaults_when_the_request_has_none() -> Res<()> {
    let server = start([Reply::text("ok")]).await?;
    let answer = chat(server.addr(), &json!({"messages": [user("hi")]}))
        .await?
        .json()?;
    assert_eq!(
        text(&answer, "/model")?,
        "tongs-fake",
        "a request without a model gets the fake's own name"
    );
    Ok(server.shutdown().await?)
}

/// The profiles that write OpenAI's wire (`Plain`, `Hosted`) differ from the captured servers where OpenAI's documented
/// shape does [u: no capture of such an endpoint exists]: a role chunk with an empty content, `null` for the content of
/// calls with no text, an error that always has a `param`, a plain `application/json`, no `/health`, and `timings` only
/// as the counts.
#[tokio::test]
async fn the_openai_profiles_write_openai_s_wire_where_it_differs_from_the_captured_servers()
-> Res<()> {
    for profile in [Profile::Plain, Profile::Hosted] {
        let call = ToolCallReply::new("call_1", "shell", "{}");
        let server = start_as(
            profile,
            |builder| builder.counts(CountsMode::UsageAndTimings),
            [Reply::tool_call(call.clone()), Reply::tool_call(call)],
        )
        .await?;
        let plain = chat(server.addr(), &request(&[user("list")])).await?;
        assert_eq!(
            plain.header("content-type"),
            Some("application/json"),
            "{profile:?}: OpenAI's JSON has no charset"
        );
        let body = plain.json()?;
        assert_eq!(
            field(&body, "/choices/0/message/content")?,
            &Value::Null,
            "{profile:?}: calls with no text have a null content"
        );
        assert!(
            body.get("system_fingerprint").is_none(),
            "{profile:?}: only llama-server writes a fingerprint: {body}"
        );
        let keys: Vec<&str> = body
            .get("timings")
            .and_then(Value::as_object)
            .map(|timings| timings.keys().map(String::as_str).collect())
            .ok_or("no timings")?;
        assert_eq!(
            keys,
            ["cache_n", "predicted_n", "prompt_n"],
            "{profile:?}: the three counts and no times"
        );

        let streamed = chat(server.addr(), &streaming(&[user("list")], false)).await?;
        let first = streamed.chunks()?;
        assert_eq!(
            field(first.first().ok_or("no chunk")?, "/choices/0/delta/content")?,
            &json!(""),
            "{profile:?}: the role chunk has an empty content"
        );

        let missing = call_path(&server, "GET", "/health").await?;
        assert_eq!(
            (
                missing.status,
                field(&missing.json()?, "/error/param")?.clone()
            ),
            (404, Value::Null),
            "{profile:?}: no /health, and an error has a null param"
        );
        server.shutdown().await?;
    }
    Ok(())
}

async fn call_path(
    server: &tongs_fake::FakeServer,
    method: &str,
    path: &str,
) -> Res<crate::support::Raw> {
    call(server.addr(), method, path, "").await
}

/// `/health` is `llama-server`'s `{"status":"ok"}` or bloomery's with its slots; a POST to it is a 405, as the other
/// routes are.
#[tokio::test]
async fn health_is_the_captured_body_of_each_server_and_takes_get_only() -> Res<()> {
    for (profile, expected) in [
        (Profile::Slot, json!({"status": "ok"})),
        (
            Profile::Bloomery,
            json!({"status": "ok", "slots_idle": 1, "slots_processing": 0}),
        ),
    ] {
        let server = start_as(profile, |builder| builder, []).await?;
        let health = call_path(&server, "GET", "/health").await?;
        assert_eq!(
            (health.status, health.json()?),
            (200, expected),
            "{profile:?}: the body the capture holds"
        );
        let wrong = call_path(&server, "POST", "/health").await?;
        assert_eq!(
            (wrong.status, wrong.header("allow")),
            (405, Some("GET")),
            "{profile:?}: /health takes GET only"
        );
        server.shutdown().await?;
    }
    Ok(())
}

/// A token limit that cuts an answer ends it with `length`, in the JSON body and in the stream's finish chunk.
#[tokio::test]
async fn an_answer_a_limit_cut_finishes_with_length() -> Res<()> {
    let cut = || Answer::text("a long answer, cut").with_finish(Finish::Length);
    let server = start([Reply::Answer(cut()), Reply::Answer(cut())]).await?;
    let plain = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
    assert_eq!(
        text(&plain, "/choices/0/finish_reason")?,
        "length",
        "a JSON body says why the answer ended"
    );
    let streamed = chat(server.addr(), &streaming(&[user("hi")], false)).await?;
    let chunks = streamed.chunks()?;
    let finish = chunks.iter().rev().find_map(|chunk| {
        chunk
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
    });
    assert_eq!(
        finish,
        Some("length"),
        "so does the finish chunk of a stream"
    );
    Ok(server.shutdown().await?)
}

/// A server's `timings` carry the times a test scripted, in the keys of the profile's dialect: `Rates` with the rates they
/// make, `Times` alone, and nothing scripted as zeros. Derived: "hello there" costs 11 tokens (the test above), so 11
/// tokens in 400 ms is 27.5 a second and 36.363… ms a token; the prompt is 8 tokens read in 120 ms.
#[tokio::test]
async fn scripted_times_reach_timings_in_the_keys_of_the_dialect() -> Res<()> {
    for profile in [Profile::Slot, Profile::Bloomery] {
        let sent = request(&[user("hi")]);
        let rates = start_as(
            profile,
            |builder| {
                builder.spoken(Spoken::Rates {
                    prompt_ms: 120,
                    predicted_ms: 400,
                })
            },
            [Reply::text("hello there")],
        )
        .await?;
        let body = chat(rates.addr(), &sent).await?.json()?;
        assert_eq!(
            (
                field(&body, "/timings/prompt_ms")?,
                field(&body, "/timings/predicted_ms")?,
                field(&body, "/timings/predicted_per_second")?,
            ),
            (&json!(120.0), &json!(400.0), &json!(27.5)),
            "{profile:?}: the scripted times and the rate they make"
        );
        rates.shutdown().await?;

        let times = start_as(
            profile,
            |builder| {
                builder.spoken(Spoken::Times {
                    prompt_ms: 120,
                    predicted_ms: 400,
                })
            },
            [Reply::text("hello there")],
        )
        .await?;
        let body = chat(times.addr(), &sent).await?.json()?;
        let timings = body.get("timings").ok_or("no timings")?;
        assert_eq!(
            (
                timings.get("prompt_ms"),
                timings.get("predicted_ms"),
                timings.get("prompt_per_second"),
                timings.get("predicted_per_second"),
                timings.get("predicted_per_token_ms"),
            ),
            (Some(&json!(120.0)), Some(&json!(400.0)), None, None, None),
            "{profile:?}: times with no rate keys"
        );
        times.shutdown().await?;

        let zeros = start_as(profile, |builder| builder, [Reply::text("hello there")]).await?;
        let body = chat(zeros.addr(), &sent).await?.json()?;
        assert_eq!(
            (
                field(&body, "/timings/prompt_ms")?,
                field(&body, "/timings/predicted_per_second")?,
            ),
            (&json!(0.0), &json!(0.0)),
            "{profile:?}: nothing scripted is the zeros of a server that did no work"
        );
        zeros.shutdown().await?;
    }
    Ok(())
}
