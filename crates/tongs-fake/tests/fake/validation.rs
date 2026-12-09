//! The requests the fake refuses, and how it words the refusal: a 400 in the captured error shape.
//!
//! Two sets of refusals (see `request.rs`): the ones every profile makes (the captured `40-bad-messages` and
//! `41-bad-json`, and the type checks bloomery's source makes), and the ones only the OpenAI-wire profiles make
//! (`Plain`, `Hosted`: a tool spec, a tool call's arguments, a tool result), which no captured server makes.

use serde_json::{Value, json};
use tongs_fake::{ErrorCode, ErrorObject, Profile, Reply, StatusCode};

use crate::support::{
    Res, assistant, call, chat, cost, field, request, start_as, text, unit, usage, user,
};

const ALL: [Profile; 4] = [
    Profile::Plain,
    Profile::Slot,
    Profile::Hosted,
    Profile::Bloomery,
];

/// What `param` an error of this profile carries for a refusal that names `field`: bloomery and OpenAI's wire name it,
/// `llama-server` never does.
fn expected_param(profile: Profile, field: Option<&str>) -> Option<Value> {
    match (profile, field) {
        (Profile::Slot, _) | (Profile::Bloomery, None) => None,
        (_, Some(field)) => Some(json!(field)),
        (_, None) => Some(Value::Null),
    }
}

fn call_of(id: &str) -> Value {
    json!({"id": id, "type": "function", "function": {"name": "f", "arguments": "{}"}})
}

/// Each malformed request, the field it names, and a word of why it is refused.
fn refusals() -> Vec<(&'static str, String, Option<&'static str>)> {
    let hi = json!([{"role": "user", "content": "hi"}]);
    vec![
        ("a body that is not JSON", "not json".to_owned(), None),
        ("a body that is not an object", "[1]".to_owned(), None),
        (
            "no messages",
            json!({"model": "m"}).to_string(),
            Some("messages"),
        ),
        (
            "messages that are not a list",
            json!({"messages": "not a list"}).to_string(),
            Some("messages"),
        ),
        (
            "an empty message list",
            json!({"messages": []}).to_string(),
            Some("messages"),
        ),
        (
            "a message that is not an object",
            json!({"messages": ["hi"]}).to_string(),
            Some("messages"),
        ),
        (
            "a message with no role",
            json!({"messages": [{"content": "hi"}]}).to_string(),
            Some("messages"),
        ),
        (
            "a content that is a number",
            json!({"messages": [{"role": "user", "content": 5}]}).to_string(),
            Some("messages"),
        ),
        (
            "tools that are not a list",
            json!({"messages": hi, "tools": "x"}).to_string(),
            Some("tools"),
        ),
        (
            "a stream flag that is not a boolean",
            json!({"messages": hi, "stream": "yes"}).to_string(),
            Some("stream"),
        ),
        (
            "stream options that are not an object",
            json!({"messages": hi, "stream_options": true}).to_string(),
            Some("stream_options"),
        ),
    ]
}

#[tokio::test]
async fn every_profile_refuses_a_malformed_request_with_a_400_in_the_captured_shape() -> Res<()> {
    for profile in ALL {
        let server = start_as(profile, |builder| builder, [Reply::text("served")]).await?;
        for (what, body, named) in refusals() {
            let answer = call(server.addr(), "POST", "/v1/chat/completions", &body).await?;
            assert_eq!(
                answer.status, 400,
                "{profile:?}: {what} is refused, got: {}",
                answer.body
            );
            let error = answer.json()?;
            assert_eq!(
                text(&error, "/error/type")?,
                "invalid_request_error",
                "{profile:?}: {what} has the type both captured servers use"
            );
            assert_eq!(
                field(&error, "/error/code")?,
                &json!(400),
                "{profile:?}: {what} carries its status as a number code"
            );
            assert_eq!(
                error.pointer("/error/param").cloned(),
                expected_param(profile, named),
                "{profile:?}: {what} writes `param` as its dialect does (bloomery names the field at fault, llama-server \
                 never, OpenAI's wire always)"
            );
        }
        let next = chat(server.addr(), &request(&[user("hi")])).await?;
        assert_eq!(
            text(&next.json()?, "/choices/0/message/content")?,
            "served",
            "{profile:?}: no refusal used up the scripted reply"
        );
        assert!(
            server
                .requests()
                .iter()
                .take(refusals().len())
                .all(|entry| entry.prompt_tokens.is_none()),
            "{profile:?}: a refused request reads no prompt, so it holds nothing"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_openai_wire_also_holds_a_request_to_openai_s_tool_schema() -> Res<()> {
    let hi = json!({"role": "user", "content": "hi"});
    let cases = [
        (
            "a tool spec with no type and no function",
            json!({"messages": [hi], "tools": [{"name": "f"}]}),
            "tools",
        ),
        (
            "tool-call arguments that are an object",
            json!({"messages": [hi, {"role": "assistant", "content": "", "tool_calls": [
                {"id": "c1", "type": "function", "function": {"name": "f", "arguments": {"a": 1}}}
            ]}]}),
            "messages",
        ),
        (
            "a tool message with no tool_call_id",
            json!({"messages": [hi, {"role": "tool", "content": "ok"}]}),
            "messages",
        ),
        (
            "a tool message that answers no call",
            json!({"messages": [hi, {"role": "assistant", "content": "", "tool_calls": [call_of("c1")]},
                {"role": "tool", "tool_call_id": "other", "content": "ok"}]}),
            "messages",
        ),
    ];
    for (what, body, named) in cases {
        for profile in [Profile::Plain, Profile::Hosted] {
            let server = start_as(profile, |builder| builder, [Reply::text("served")]).await?;
            let answer = chat(server.addr(), &body).await?;
            assert_eq!(
                (
                    answer.status,
                    answer.json()?.pointer("/error/param").cloned()
                ),
                (400, Some(json!(named))),
                "{profile:?}: {what} is refused, naming `{named}`: {}",
                answer.body
            );
            server.shutdown().await?;
        }
        // The captured servers' sources do not refuse these, so their profiles take them.
        for profile in [Profile::Slot, Profile::Bloomery] {
            let server = start_as(profile, |builder| builder, [Reply::text("served")]).await?;
            let answer = chat(server.addr(), &body).await?;
            assert_eq!(
                answer.status, 200,
                "{profile:?}: {what} is not refused by the captured servers: {}",
                answer.body
            );
            server.shutdown().await?;
        }
    }

    // And a well-formed exchange passes on every profile.
    let whole = json!({"messages": [hi,
        {"role": "assistant", "content": "", "tool_calls": [call_of("c1")]},
        {"role": "tool", "tool_call_id": "c1", "content": "ok"}],
        "tools": [{"type": "function", "function": {"name": "f", "parameters": {"type": "object"}}}]});
    for profile in ALL {
        let server = start_as(profile, |builder| builder, [Reply::text("served")]).await?;
        assert_eq!(
            chat(server.addr(), &whole).await?.status,
            200,
            "{profile:?}: a call and its result, with a tool spec, is a valid request"
        );
        server.shutdown().await?;
    }
    Ok(())
}

/// A chat template reads an empty tool list as no tools [u: the Qwen templates test `tools` for truth; no capture sends
/// one], so `tools: []` and no `tools` are one prompt and share a prefix. Before, the empty list made a header unit of
/// its own and the two requests shared nothing.
#[tokio::test]
async fn an_empty_tool_list_is_no_tools() -> Res<()> {
    let server = start_as(
        Profile::Bloomery,
        |builder| builder,
        [Reply::text("a"), Reply::text("b")],
    )
    .await?;
    let mut with_empty = request(&[user("hi")]);
    with_empty["tools"] = json!([]);
    let first = chat(server.addr(), &with_empty).await?.json()?;
    let second = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
    let prompt = cost(&unit("user", "hi"));
    assert_eq!(
        (usage(&first)?, usage(&second)?),
        ((prompt, 0), (prompt, prompt - 1)),
        "the second request is the first one's exact repeat: it re-reads the one token every request does"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_scripted_error_names_its_field_where_the_dialect_writes_one() -> Res<()> {
    let refusal = || Reply::Error {
        status: StatusCode::BAD_REQUEST,
        error: ErrorObject::new("invalid_request_error", "bad field")
            .with_code(ErrorCode::Number(400))
            .with_param("tools"),
        retry_after: None,
    };
    for profile in ALL {
        let server = start_as(profile, |builder| builder, [refusal()]).await?;
        let error = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
        assert_eq!(
            error.pointer("/error/param").cloned(),
            expected_param(profile, Some("tools")),
            "{profile:?}: a scripted error that names a field is written as the dialect writes it"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_refused_request_leaves_the_held_sequence_alone() -> Res<()> {
    let server = start_as(
        Profile::Bloomery,
        |builder| builder,
        [Reply::text("a"), Reply::text("b")],
    )
    .await?;
    chat(server.addr(), &request(&[user("hi")])).await?;
    let refused = chat(
        server.addr(),
        &json!({"messages": [{"role": "user", "content": 5}]}),
    )
    .await?;
    assert_eq!(
        refused.status, 400,
        "a content of the wrong type is refused"
    );
    let held = chat(
        server.addr(),
        &request(&[user("hi"), assistant("a"), user("more")]),
    )
    .await?
    .json()?;
    assert_eq!(
        usage(&held)?.1,
        cost(&unit("user", "hi")) + cost(&unit("assistant", "a")),
        "the refusal between did not take the slot: the first request's prompt and answer are held"
    );
    Ok(server.shutdown().await?)
}
