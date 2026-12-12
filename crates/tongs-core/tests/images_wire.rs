#![cfg(test)]
//! Images on the wire (the vision design §b): where a tool's images go in a request, how a user entry's image is
//! rendered, and what a path whose image cannot be had does.
//!
//! The expected bytes are written out here, the base64 of the fixtures from a standard encoder (Python's `base64`), so a
//! mistake in tongs's own encoder or in the order of the parts cannot agree with itself:
//!
//! - a tool message carries text only; the images of one assistant turn's calls follow its last tool message, once, as the
//!   first parts of a user message, each after its stored label, and a typed user entry after them joins that message;
//! - a run of texts only is the string it always was, and a run with an image is an array of parts: the texts between two
//!   images joined by a blank line into one text part, one `image_url` part an image, no `detail`;
//! - the projection built entry by entry is the one built from scratch, and its digest is the chain over the bytes sent;
//! - an image whose bytes cannot be had refuses a path built for sending, and a path opened from a journal still opens
//!   and is not sent.

mod common;

use std::path::Path;
use std::sync::Arc;

use common::{PathBuilder, assistant, header, tool, user};
use ring::digest::{Context, SHA256};
use tongs_core::digest::PrefixDigest;
use tongs_core::engine::{CallId, ModelName};
use tongs_core::entry::{Entry, EntryBody, Origin, ToolEntry, ToolResult, UserEntry};
use tongs_core::ids::EntryId;
use tongs_core::image::{
    CheckedImage, ImageLimits, ImageSource, ImageUnavailable, ToolImage, Unavailability,
};
use tongs_core::projection::{Projection, ProjectionError};
use tongs_core::wire::RequestFields;

/// `px_red_8x6.png` as a standard encoder writes it.
const RED_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAGCAIAAABxZ0isAAAAEUlEQVR42mM4ISeHFTEMpAQAaYgwwRlqPfwAAAAASUVORK5CYII=";
/// `px_green_6x8.png` as a standard encoder writes it.
const GREEN_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAYAAAAICAIAAABVpBlvAAAAEUlEQVR42mOQW2CDhhgGgxAA5jsu4YrzJtkAAAAASUVORK5CYII=";

fn fixture(name: &str) -> CheckedImage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images")
        .join(name);
    let bytes = std::fs::read(&path).unwrap();
    CheckedImage::check(bytes, &ImageLimits::default()).unwrap()
}

/// The two fixtures, held.
fn source(images: &[&CheckedImage]) -> ImageSource {
    let mut source = ImageSource::new();
    for image in images {
        source.hold(image);
    }
    source
}

/// A tool entry whose output holds `images`, each under its label.
fn tool_with(call: &str, text: &str, images: &[(&str, &CheckedImage)]) -> EntryBody {
    EntryBody::Tool(ToolEntry {
        call: CallId::new(call),
        result: ToolResult::Output {
            check: None,
            text: text.into(),
            exit: None,
            images: images
                .iter()
                .map(|(label, image)| ToolImage::new(*label, image.image_ref()))
                .collect(),
        },
    })
}

/// An attachment: a user entry whose text is the label of its image.
fn attachment(label: &str, image: &CheckedImage) -> EntryBody {
    EntryBody::User(UserEntry {
        text: label.into(),
        origin: Origin::Attachment,
        image: Some(image.image_ref()),
    })
}

fn fields() -> RequestFields {
    RequestFields::model(ModelName::new("m"))
}

/// The bytes of every message a request sends, as text.
fn sent(projection: &Projection) -> Vec<String> {
    projection
        .request(fields())
        .unwrap()
        .messages()
        .iter()
        .map(|message| String::from_utf8(message.as_bytes().to_vec()).unwrap())
        .collect()
}

fn text_part(text: &str) -> String {
    format!(r#"{{"type":"text","text":"{text}"}}"#)
}

fn image_part(media: &str, base64: &str) -> String {
    format!(r#"{{"type":"image_url","image_url":{{"url":"data:{media};base64,{base64}"}}}}"#)
}

fn user_array(parts: &[String]) -> String {
    format!(r#"{{"role":"user","content":[{}]}}"#, parts.join(","))
}

/// The path `header`, `user`, an assistant entry with `calls`, and `answers` for them, with the entries made.
fn turn(system: &str, calls: &[&str], answers: Vec<EntryBody>) -> (PathBuilder, Vec<Entry>) {
    let mut p = PathBuilder::new();
    let mut entries = vec![p.path(header(system)), p.path(user("Look."))];
    entries.push(p.path(assistant("", calls)));
    for answer in answers {
        entries.push(p.path(answer));
    }
    (p, entries)
}

fn path_of(entries: &[Entry]) -> Vec<Arc<Entry>> {
    entries.iter().cloned().map(Arc::new).collect()
}

const LABEL_RED: &str = "Image returned by read red.png: png 8×6";
const LABEL_GREEN: &str = "Image returned by read green.png: png 6×8";

#[test]
fn the_images_of_a_turn_follow_its_tool_message_as_the_first_parts_of_a_user_message() {
    let (red, green) = (fixture("px_red_8x6.png"), fixture("px_green_6x8.png"));
    let (_, entries) = turn(
        "S",
        &["c1"],
        vec![tool_with(
            "c1",
            "read red.png",
            &[(LABEL_RED, &red), (LABEL_GREEN, &green)],
        )],
    );
    let projection = Projection::with_images(path_of(&entries), &source(&[&red, &green])).unwrap();
    assert_eq!(
        sent(&projection),
        [
            r#"{"role":"system","content":"S"}"#.to_owned(),
            r#"{"role":"user","content":"Look."}"#.to_owned(),
            r#"{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\":\"c1.txt\"}"}}]}"#.to_owned(),
            r#"{"role":"tool","content":"read red.png","tool_call_id":"c1"}"#.to_owned(),
            user_array(&[
                text_part(LABEL_RED),
                image_part("image/png", RED_B64),
                text_part(LABEL_GREEN),
                image_part("image/png", GREEN_B64),
            ]),
        ],
        "the tool message is text; the images follow it as a user message, each after its label"
    );
}

#[test]
fn two_calls_that_return_images_make_one_user_message_after_both_tool_messages() {
    let (red, green) = (fixture("px_red_8x6.png"), fixture("px_green_6x8.png"));
    let images = source(&[&red, &green]);
    let mut p = PathBuilder::new();
    let path = [
        p.path(header("S")),
        p.path(user("Look at both.")),
        p.path(assistant("", &["c1", "c2"])),
        p.path(tool_with("c1", "one", &[(LABEL_RED, &red)])),
        p.path(tool_with("c2", "two", &[(LABEL_GREEN, &green)])),
    ];

    // Built entry by entry, a request after the first answer is refused (a call waits), and after the second it holds the
    // two tool messages and then one user message with both images.
    let mut projection = Projection::with_images(path_of(&path[..3]), &images).unwrap();
    projection
        .push_with(Arc::new(path[3].clone()), &images)
        .unwrap();
    assert!(
        matches!(
            projection.request(fields()),
            Err(ProjectionError::CallsPending { .. })
        ),
        "with a call still waiting nothing is sent, and no image is emitted for the first call alone"
    );
    projection
        .push_with(Arc::new(path[4].clone()), &images)
        .unwrap();
    let messages = sent(&projection);
    assert_eq!(
        messages.len(),
        6,
        "system, user, assistant, two tool messages and one user message: {messages:#?}"
    );
    assert_eq!(
        messages.get(3).map(String::as_str),
        Some(r#"{"role":"tool","content":"one","tool_call_id":"c1"}"#),
        "the first tool message is text only"
    );
    assert_eq!(
        messages.get(4).map(String::as_str),
        Some(r#"{"role":"tool","content":"two","tool_call_id":"c2"}"#),
        "and so is the second"
    );
    assert_eq!(
        messages.last(),
        Some(&user_array(&[
            text_part(LABEL_RED),
            image_part("image/png", RED_B64),
            text_part(LABEL_GREEN),
            image_part("image/png", GREEN_B64),
        ])),
        "both images once, in call order, after the last tool message"
    );

    let scratch = Projection::with_images(path_of(&path), &images).unwrap();
    assert_eq!(
        projection.messages(),
        scratch.messages(),
        "built entry by entry or from scratch, the closed messages are equal"
    );
    let (built, whole) = (
        projection.request(fields()).unwrap(),
        scratch.request(fields()).unwrap(),
    );
    assert_eq!(
        built.digest(),
        whole.digest(),
        "and so is the digest of the request"
    );
}

#[test]
fn a_typed_prompt_after_the_images_joins_their_message_and_a_user_run_merges_as_ever() {
    let red = fixture("px_red_8x6.png");
    let mut p = PathBuilder::new();
    let path = [
        p.path(header("S")),
        p.path(user("Look.")),
        p.path(assistant("", &["c1"])),
        p.path(tool_with("c1", "ok", &[(LABEL_RED, &red)])),
        p.path(user("Is it red?")),
        p.path(user("Answer in one word.")),
    ];
    let projection = Projection::with_images(path_of(&path), &source(&[&red])).unwrap();
    assert_eq!(
        sent(&projection).last(),
        Some(&user_array(&[
            text_part(LABEL_RED),
            image_part("image/png", RED_B64),
            text_part(r"Is it red?\n\nAnswer in one word."),
        ])),
        "the label, the image, and the typed texts after it as one part, joined by a blank line (D12)"
    );
}

#[test]
fn an_attachment_is_its_label_then_its_image_in_the_run_it_joins() {
    let green = fixture("px_green_6x8.png");
    let mut p = PathBuilder::new();
    let path = [
        p.path(header("S")),
        p.path(user("Here is a screenshot.")),
        p.path(attachment("[image green.png: png 6×8]", &green)),
        p.path(user("What colour is it?")),
    ];
    let projection = Projection::with_images(path_of(&path), &source(&[&green])).unwrap();
    assert_eq!(
        sent(&projection),
        [
            r#"{"role":"system","content":"S"}"#.to_owned(),
            user_array(&[
                text_part(r"Here is a screenshot.\n\n[image green.png: png 6×8]"),
                image_part("image/png", GREEN_B64),
                text_part("What colour is it?"),
            ]),
        ],
        "texts before the image are one part, the image one part, the texts after it one part"
    );
}

#[test]
fn a_run_of_texts_only_is_the_string_it_always_was() {
    let mut p = PathBuilder::new();
    let path = [
        p.path(header("S")),
        p.path(user("a")),
        p.path(user("b")),
        p.path(assistant("", &["c1"])),
        p.path(tool("c1", "text")),
        p.path(user("c")),
    ];
    let projection = Projection::with_images(path_of(&path), &ImageSource::new()).unwrap();
    let messages = sent(&projection);
    assert_eq!(
        messages.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            r#"{"role":"system","content":"S"}"#,
            r#"{"role":"user","content":"a\n\nb"}"#,
            r#"{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\":\"c1.txt\"}"}}]}"#,
            r#"{"role":"tool","content":"text","tool_call_id":"c1"}"#,
            r#"{"role":"user","content":"c"}"#,
        ],
        "no array without an image: user content is a string, as before"
    );
}

/// The label the entry stored is what is sent, not one made when the request is rendered: another label on the same
/// image is another message.
#[test]
fn the_label_sent_is_the_one_stored() {
    let red = fixture("px_red_8x6.png");
    let render = |label: &str| {
        let (_, entries) = turn("S", &["c1"], vec![tool_with("c1", "ok", &[(label, &red)])]);
        sent(&Projection::with_images(path_of(&entries), &source(&[&red])).unwrap())
            .last()
            .cloned()
            .unwrap()
    };
    assert_eq!(
        render("a label of the tool's own"),
        user_array(&[
            text_part("a label of the tool's own"),
            image_part("image/png", RED_B64)
        ]),
        "the tool's own words, as stored"
    );
    assert_ne!(
        render("one label"),
        render("another"),
        "the same image under another stored label is another message"
    );
}

/// SHA-256 of the concatenated parts, with `ring` called directly: an independent statement of the chain.
fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut context = Context::new(&SHA256);
    for part in parts {
        context.update(part);
    }
    context.finish().as_ref().try_into().unwrap()
}

/// The chain over `messages` from scratch, for a request with no tools and no render settings: `d₀` over the domain,
/// version 1 and the empty header; then each message's length and bytes.
fn chain(messages: &[Vec<u8>]) -> Vec<[u8; 32]> {
    let mut digest = sha256(&[b"tongs-wire", &1u32.to_be_bytes(), b""]);
    let mut out = vec![digest];
    for bytes in messages {
        digest = sha256(&[&digest, &(bytes.len() as u64).to_be_bytes(), bytes]);
        out.push(digest);
    }
    out
}

#[test]
fn the_digest_is_the_chain_over_the_bytes_sent() {
    let red = fixture("px_red_8x6.png");
    let (_, entries) = turn(
        "S",
        &["c1"],
        vec![tool_with("c1", "ok", &[(LABEL_RED, &red)])],
    );
    let projection = Projection::with_images(path_of(&entries), &source(&[&red])).unwrap();
    let request = projection.request(fields()).unwrap();
    let bytes: Vec<Vec<u8>> = request
        .messages()
        .iter()
        .map(|message| message.as_bytes().to_vec())
        .collect();
    let expected = chain(&bytes);
    assert_eq!(
        request.digest().to_bytes(),
        *expected.last().unwrap(),
        "the request's digest is the chain over its message bytes, the image message included"
    );
    for (len, digest) in expected.iter().enumerate() {
        assert_eq!(
            projection.digest_at(len).map(PrefixDigest::to_bytes),
            Some(*digest),
            "digest_at({len}) is the chain after {len} messages"
        );
    }
}

// ---- an image whose bytes cannot be had ------------------------------------------------------------------------

/// A path whose tool entry names `red`, with `images` as what is held of it.
fn named_path(red: &CheckedImage) -> Vec<Arc<Entry>> {
    let (_, entries) = turn(
        "S",
        &["c1"],
        vec![tool_with("c1", "ok", &[(LABEL_RED, red)])],
    );
    path_of(&entries)
}

fn unavailable(red: &CheckedImage, why: Unavailability, entry: EntryId) -> ProjectionError {
    ProjectionError::ImageUnavailable {
        entry,
        sha256: red.sha256(),
        why,
    }
}

#[test]
fn a_path_built_for_sending_is_refused_for_an_image_it_cannot_have() {
    let red = fixture("px_red_8x6.png");
    let path = named_path(&red);
    let tool_entry = path.last().map(|entry| entry.id).unwrap();
    assert_eq!(
        Projection::with_images(path.clone(), &ImageSource::new()).map(|_| ()),
        Err(unavailable(&red, Unavailability::NotLoaded, tool_entry)),
        "bytes nothing holds are not loaded, and the entry that names them is named"
    );
    let mut lost = ImageSource::new();
    lost.lose(red.sha256(), Unavailability::Damaged);
    assert_eq!(
        Projection::with_images(path.clone(), &lost).map(|_| ()),
        Err(unavailable(&red, Unavailability::Damaged, tool_entry)),
        "a blob a store found damaged is damaged"
    );
    let mut wrong = ImageSource::new();
    wrong.offer(red.sha256(), fixture("px_green_6x8.png").bytes().to_vec());
    assert_eq!(
        Projection::with_images(path, &wrong).map(|_| ()),
        Err(unavailable(&red, Unavailability::Damaged, tool_entry)),
        "other bytes offered under the hash are damaged, whatever store they came from"
    );
}

#[test]
fn a_path_opened_from_a_journal_opens_without_the_image_and_is_not_sent() {
    let red = fixture("px_red_8x6.png");
    let path = named_path(&red);
    let tool_entry = path.last().map(|entry| entry.id).unwrap();
    let projection = Projection::open(path.clone(), &ImageSource::new()).unwrap();
    assert_eq!(
        projection.path().len(),
        path.len(),
        "the path is the path: it opens"
    );
    let refusal = unavailable(&red, Unavailability::NotLoaded, tool_entry);
    assert_eq!(
        projection.request(fields()).map(|_| ()),
        Err(refusal.clone()),
        "no request is built from it"
    );
    assert_eq!(
        projection.sendable(),
        Err(refusal),
        "and it says so before anything is written"
    );
    assert_eq!(
        projection.digest_at(2),
        None,
        "a digest of what would have been sent does not exist"
    );
    assert!(
        projection.waiting().is_none(),
        "the rest of the projection reads as it does"
    );

    let held = Projection::open(path, &source(&[&red])).unwrap();
    assert_eq!(held.sendable(), Ok(()), "with the bytes it is sendable");
}

#[test]
fn an_entry_whose_image_cannot_be_had_is_not_added() {
    let red = fixture("px_red_8x6.png");
    let mut p = PathBuilder::new();
    let path = [
        p.path(header("S")),
        p.path(user("Look.")),
        p.path(assistant("", &["c1"])),
        p.path(tool_with("c1", "ok", &[(LABEL_RED, &red)])),
    ];
    let mut projection = Projection::new(path_of(&path[..3])).unwrap();
    let (len, tip) = (projection.len(), projection.path().len());
    let refused = projection.push_with(Arc::new(path[3].clone()), &ImageSource::new());
    assert!(
        matches!(
            refused,
            Err(ProjectionError::ImageUnavailable {
                why: Unavailability::NotLoaded,
                ..
            })
        ),
        "the entry is refused by name: {refused:?}"
    );
    assert_eq!(
        (projection.len(), projection.path().len()),
        (len, tip),
        "and the projection is as it was"
    );
    assert!(
        projection.waiting().is_some(),
        "the call is still waiting for its result"
    );
    projection
        .push_with(Arc::new(path[3].clone()), &source(&[&red]))
        .unwrap();
    assert_eq!(
        projection.len(),
        len + 2,
        "with the bytes, the same entry is added: its tool message and the image message"
    );
}

#[test]
fn a_hash_names_its_blob_and_unknown_hashes_are_not_loaded() {
    let red = fixture("px_red_8x6.png");
    let green = fixture("px_green_6x8.png");
    assert_ne!(
        red.sha256(),
        green.sha256(),
        "two images, two names: {}",
        red.sha256()
    );
    let held = source(&[&red]);
    assert_eq!(
        held.verified(&green.image_ref()).map(|_| ()),
        Err(ImageUnavailable {
            sha256: green.sha256(),
            why: Unavailability::NotLoaded
        }),
        "only what was held is had"
    );
}
