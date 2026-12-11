//! Image parts: read in the roles a dialect reads them in, decoded by the fake's own decoder, counted as a fixed number
//! of tokens, and refused in the words of the server without image input.
//!
//! The payloads are RFC 4648 vectors and a byte string whose base64 and hash a standard tool gave, written into the test:
//! the fake's decoder is checked against numbers it did not produce.

use serde_json::{Value, json};
use tongs_fake::{FakeError, FakeServer, ImageInput, Profile, Reply, SeenImage};

use crate::support::{Res, chat, cost, request, start, start_as, text, usage, user};

/// `foobar`, RFC 4648 §10, and its SHA-256 from `sha256sum`.
const FOOBAR: &str = "Zm9vYmFy";
const FOOBAR_SHA256: &str = "c3ab8ff13720e8ad9047dd39466b3c8974e592c2fa383d4a3960714caef0c4f2";

/// A user message of one text and one image of `payload` (a base64 text) as `media`.
fn with_image(text: &str, media: &str, payload: &str) -> Value {
    json!({"role": "user", "content": [
        {"type": "text", "text": text},
        {"type": "image_url", "image_url": {"url": format!("data:{media};base64,{payload}")}},
    ]})
}

/// An image part in a message of `role`.
fn image_in(role: &str) -> Value {
    json!({"role": role, "content": [
        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{FOOBAR}")}},
    ]})
}

/// The `error.message` of a refused answer.
fn message_of(answer: &crate::support::Raw) -> Res<String> {
    Ok(text(&answer.json()?, "/error/message")?.to_owned())
}

#[tokio::test]
async fn an_echo_says_what_the_fakes_own_decoder_read() -> Res<()> {
    let server = start([Reply::EchoImages, Reply::EchoImages]).await?;
    let answer = chat(
        server.addr(),
        &request(&[with_image("look", "image/png", FOOBAR)]),
    )
    .await?;
    assert_eq!(
        answer.status, 200,
        "an image in a user message is read: {}",
        answer.body
    );
    assert_eq!(
        text(&answer.json()?, "/choices/0/message/content")?,
        format!("images: 1\nimage/png 6 bytes sha256 {FOOBAR_SHA256}"),
        "the length and the SHA-256 are those of `foobar`, which the fake decoded from `{FOOBAR}`"
    );
    let none = chat(server.addr(), &request(&[user("no image")])).await?;
    assert_eq!(
        text(&none.json()?, "/choices/0/message/content")?,
        "images: 0",
        "a request with no image is answered so"
    );
    let record = server.requests();
    assert_eq!(
        record.first().map(|r| r.images.clone()),
        Some(vec![SeenImage {
            media: "image/png".to_owned(),
            bytes: b"foobar".to_vec()
        }]),
        "the record holds the decoded bytes and the media type"
    );
    assert_eq!(
        record.get(1).map(|r| r.images.len()),
        Some(0),
        "and none for a request that carried none"
    );
    Ok(())
}

#[tokio::test]
async fn an_image_costs_a_fixed_number_of_tokens_whatever_its_size() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b")]).await?;
    // 768 bytes, 1,024 base64 characters: the bytes 0 to 255 three times, from a standard encoder (Python's base64).
    let big = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+P0BBQkNERUZHSElKS0xNTk9QUVJTVFVWV1hZWltcXV5fYGFiY2RlZmdoaWprbG1ub3BxcnN0dXZ3eHl6e3x9fn+AgYKDhIWGh4iJiouMjY6PkJGSk5SVlpeYmZqbnJ2en6ChoqOkpaanqKmqq6ytrq+wsbKztLW2t7i5uru8vb6/wMHCw8TFxsfIycrLzM3Oz9DR0tPU1dbX2Nna29zd3t/g4eLj5OXm5+jp6uvs7e7v8PHy8/T19vf4+fr7/P3+/wABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj9AQUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVpbXF1eX2BhYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ent8fX5/gIGCg4SFhoeIiYqLjI2Oj5CRkpOUlZaXmJmam5ydnp+goaKjpKWmp6ipqqusra6vsLGys7S1tre4ubq7vL2+v8DBwsPExcbHyMnKy8zNzs/Q0dLT1NXW19jZ2tvc3d7f4OHi4+Tl5ufo6err7O3u7/Dx8vP09fb3+Pn6+/z9/v8AAQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4/QEFCQ0RFRkdISUpLTE1OT1BRUlNUVVZXWFlaW1xdXl9gYWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXp7fH1+f4CBgoOEhYaHiImKi4yNjo+QkZKTlJWWl5iZmpucnZ6foKGio6SlpqeoqaqrrK2ur7CxsrO0tba3uLm6u7y9vr/AwcLDxMXGx8jJysvMzc7P0NHS09TV1tfY2drb3N3e3+Dh4uPk5ebn6Onq6+zt7u/w8fLz9PX29/j5+vv8/f7/";
    let one = chat(
        server.addr(),
        &request(&[with_image("x", "image/png", FOOBAR)]),
    )
    .await?;
    let other = chat(
        server.addr(),
        &request(&[with_image("x", "image/png", big)]),
    )
    .await?;
    let (small, large) = (usage(&one.json()?)?.0, usage(&other.json()?)?.0);
    // The message's canonical render with the image's URL left empty, keys sorted, written by hand.
    let bare = r#"{"content":[{"text":"x","type":"text"},{"image_url":{"url":""},"type":"image_url"}],"role":"user"}"#;
    // PIN(2026-12-11): the fake's fixed cost of one image, 64 tokens [u]; the crate docs and `image.rs` say the same.
    let expected = cost(bare) + 64;
    assert_eq!(
        (small, large),
        (expected, expected),
        "6 bytes and 768 bytes of image both cost {expected}: the render's own tokens and 64 for the image"
    );
    Ok(())
}

#[tokio::test]
async fn two_images_are_the_same_prompt_only_when_their_bytes_are() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let (one, two) = ("Zm9vYmFy", "Zm9vYmFx");
    let first = chat(
        server.addr(),
        &request(&[with_image("x", "image/png", one)]),
    )
    .await?;
    let swapped = chat(
        server.addr(),
        &request(&[with_image("x", "image/png", two)]),
    )
    .await?;
    let again = chat(
        server.addr(),
        &request(&[with_image("x", "image/png", two)]),
    )
    .await?;
    let (first, swapped, again) = (
        usage(&first.json()?)?,
        usage(&swapped.json()?)?,
        usage(&again.json()?)?,
    );
    assert_eq!(
        swapped.1, 0,
        "an image whose bytes differ by one is another prompt: nothing of the first is reused"
    );
    assert!(
        again.1 > 0,
        "the same image again is the same prompt, and is reused: {again:?} after {first:?}"
    );
    Ok(())
}

#[tokio::test]
async fn bloomery_reads_images_in_user_messages_only_and_says_so_in_its_words() -> Res<()> {
    let server = start([Reply::text("a")]).await?;
    for role in ["tool", "assistant", "system"] {
        let answer = chat(server.addr(), &request(&[image_in(role)])).await?;
        assert_eq!(
            answer.status, 400,
            "an image part in a {role} message is refused"
        );
        let body = answer.json()?;
        assert_eq!(
            text(&body, "/error/message")?,
            format!("an image part in a {role} message: only user messages carry images"),
            "bloomery's words (`crates/serve/src/media.rs`), with the role"
        );
        assert_eq!(
            text(&body, "/error/param")?,
            "messages",
            "bloomery names the field at fault"
        );
    }
    assert!(
        server.requests().iter().all(|r| r.images.is_empty()),
        "a refused request records no image"
    );
    let outcome = chat(server.addr(), &request(&[image_in("user")])).await?;
    assert_eq!(
        outcome.status, 200,
        "the same part in a user message is read: {}",
        outcome.body
    );
    Ok(())
}

#[tokio::test]
async fn llama_server_reads_an_image_in_any_role_and_the_openai_wire_only_in_a_user_message()
-> Res<()> {
    let slot = start_as(Profile::Slot, |b| b, [Reply::text("a")]).await?;
    let answer = chat(slot.addr(), &request(&[image_in("tool")])).await?;
    assert_eq!(
        answer.status, 200,
        "llama-server's parser reads an image part wherever it finds one: {}",
        answer.body
    );
    let plain = start_as(Profile::Plain, |b| b, [Reply::text("a")]).await?;
    let refused = chat(plain.addr(), &request(&[image_in("assistant")])).await?;
    assert_eq!(
        refused.status, 400,
        "the OpenAI wire carries images in user messages only [u]"
    );
    assert_eq!(
        message_of(&refused)?,
        "an image part in a assistant message: only user messages carry images",
        "the fake says it in bloomery's words there"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_without_image_input_refuses_in_the_words_of_the_server_it_imitates() -> Res<()> {
    // The statuses differ and both are the real servers': llama-server throws a `std::runtime_error` its handler answers
    // as 500 `server_error` [m: build 12774, 2026-12-11]; bloomery's request reader answers 400 `invalid_request_error`.
    for (profile, status, kind, words, param) in [
        (
            Profile::Slot,
            500,
            "server_error",
            "image input is not supported - hint: if this is unexpected, you may need to provide the mmproj",
            None,
        ),
        (
            Profile::Bloomery,
            400,
            "invalid_request_error",
            "image input is not supported: this server reads text only",
            Some("messages"),
        ),
    ] {
        let blind = start_as(
            profile,
            |builder| builder.images(ImageInput::Refused),
            [Reply::text("a"), Reply::text("b")],
        )
        .await?;
        let answer = chat(
            blind.addr(),
            &request(&[with_image("x", "image/png", FOOBAR)]),
        )
        .await?;
        assert_eq!(
            answer.status, status,
            "{profile:?}: an image is refused with the server's own status"
        );
        let body = answer.json()?;
        assert_eq!(
            text(&body, "/error/message")?,
            words,
            "{profile:?}: the server's own words"
        );
        assert_eq!(
            text(&body, "/error/type")?,
            kind,
            "{profile:?}: the server's own error type"
        );
        assert_eq!(
            body.pointer("/error/param").and_then(Value::as_str),
            param,
            "{profile:?}: the field at fault is named where the server names one"
        );
        let text_only = chat(blind.addr(), &request(&[user("plain text")])).await?;
        assert_eq!(
            text_only.status, 200,
            "{profile:?}: a request of text only is served: {}",
            text_only.body
        );
    }
    for profile in [Profile::Plain, Profile::Hosted] {
        let refused = FakeServer::builder(profile)
            .images(ImageInput::Refused)
            .start()
            .await;
        assert!(
            matches!(refused, Err(FakeError::NoRefusalWords)),
            "{profile:?} has no captured refusal, so it does not start as one"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_url_that_is_not_a_base64_image_is_refused_naming_the_part() -> Res<()> {
    let server = start([Reply::text("a")]).await?;
    for (url, why) in [
        (
            "https://example.invalid/a.png".to_owned(),
            "not a data: URL",
        ),
        ("data:image/png,Zm9v".to_owned(), "no ';base64,'"),
        (
            "data:text/plain;base64,Zm9v".to_owned(),
            "is not image/<subtype>",
        ),
        (
            format!("data:image/png;base64,{}", &FOOBAR[..7]),
            "not a multiple of four",
        ),
        (
            "data:image/png;base64,Zm9v\n".to_owned(),
            "not a multiple of four",
        ),
    ] {
        let body = request(&[json!({"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": url}},
        ]})]);
        let answer = chat(server.addr(), &body).await?;
        assert_eq!(answer.status, 400, "{url:?} is refused");
        let message = message_of(&answer)?;
        assert!(
            message.contains("messages[0].content[0].image_url.url") && message.contains(why),
            "{url:?}: the message names the part and says why ({why}): {message}"
        );
    }
    let no_url =
        request(&[json!({"role": "user", "content": [{"type": "image_url", "image_url": {}}]})]);
    let answer = chat(server.addr(), &no_url).await?;
    assert_eq!(
        (answer.status, message_of(&answer)?),
        (
            400,
            "messages[0].content[0].image_url.url must be a string".to_owned()
        ),
        "a part with no url is refused by name"
    );
    Ok(())
}
