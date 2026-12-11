//! Which engine a server is, from the model lists and `/props` documents two real servers answered, and from the
//! lists and refusals a server that declares less would send.

use serde_json::{Value, json};

use super::{IdentityError, identify, identify_unlisted};
use crate::engine::ModelName;
use crate::engine::openai::props::Props;
use crate::engine::openai::tests::shapes::read;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The ids a captured `/v1/models` lists.
fn listed(set: &str) -> Res<Vec<String>> {
    let document: Value = serde_json::from_slice(&read(set, "02-models.body")?)?;
    let data = document["data"].as_array().ok_or("no data array")?;
    Ok(data
        .iter()
        .filter_map(|model| model["id"].as_str().map(str::to_owned))
        .collect())
}

fn props(set: &str) -> Res<Props> {
    Ok(Props::parse(&read(set, "03-props.body")?)?)
}

fn name(text: &str) -> ModelName {
    ModelName::new(text)
}

fn is_hex_64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[test]
fn bloomery_is_identified_by_its_alias_its_software_and_its_fingerprint() -> Res<()> {
    for (set, model) in [
        ("bloomery", "Qwen4-35B-A3B"),
        ("bloomery-inkling2", "Inkling-2-Mini"),
    ] {
        let id = identify(None, &listed(set)?, Some(&props(set)?))?;
        assert_eq!(id.served_model.as_str(), model, "{set}: the served model");
        assert_eq!(id.backend, "bloomery", "{set}: the backend");
        assert!(is_hex_64(&id.fingerprint), "{set}: {}", id.fingerprint);
    }
    Ok(())
}

#[test]
fn llama_server_is_identified_by_its_listed_model_with_no_backend_declared() -> Res<()> {
    let id = identify(None, &listed("llama")?, Some(&props("llama")?))?;
    assert_eq!(
        id.served_model.as_str(),
        "<model-path>",
        "the one id /v1/models lists"
    );
    assert_eq!(id.backend, "unknown", "llama-server declares no software");
    assert!(is_hex_64(&id.fingerprint), "{}", id.fingerprint);
    Ok(())
}

#[test]
fn the_three_captured_servers_are_three_engines() -> Res<()> {
    let mut ids = Vec::new();
    for set in ["bloomery", "llama", "bloomery-inkling2"] {
        ids.push(identify(None, &listed(set)?, Some(&props(set)?))?);
    }
    for (one, other) in [(0, 1), (0, 2), (1, 2)] {
        assert_ne!(ids[one], ids[other], "sets {one} and {other}");
    }
    Ok(())
}

#[test]
fn a_server_without_props_is_the_baseline_engine() -> Res<()> {
    let id = identify(None, &["m".to_owned()], None)?;
    assert_eq!(id.served_model.as_str(), "m");
    assert_eq!(id.backend, "unknown");
    assert_eq!(id.fingerprint, "unknown");
    Ok(())
}

#[test]
fn a_props_that_declares_nothing_is_the_baseline_engine_too() -> Res<()> {
    let empty = Props::parse(b"{}")?;
    let id = identify(None, &["m".to_owned()], Some(&empty))?;
    assert_eq!(
        (id.backend.as_str(), id.fingerprint.as_str()),
        ("unknown", "unknown")
    );
    Ok(())
}

#[test]
fn the_same_model_after_a_relaunch_is_the_same_engine() -> Res<()> {
    let listed = listed("bloomery")?;
    let before = identify(None, &listed, Some(&props("bloomery")?))?;
    let mut document: Value = serde_json::from_slice(&read("bloomery", "03-props.body")?)?;
    document["engine"]["args"] = json!(["bloomery-serve", "--port", "1"]);
    document["engine"]["server_pid"] = json!(42);
    let after = identify(
        None,
        &listed,
        Some(&Props::parse(document.to_string().as_bytes())?),
    )?;
    assert_eq!(
        before, after,
        "the key facts and floors hang on survives a relaunch"
    );
    Ok(())
}

#[test]
fn another_template_or_quant_is_another_engine() -> Res<()> {
    let listed = listed("bloomery")?;
    let before = identify(None, &listed, Some(&props("bloomery")?))?;
    for (pointer, value) in [
        ("/chat_template", json!("x")),
        ("/engine/model/quant", json!("q2_K")),
    ] {
        let mut document: Value = serde_json::from_slice(&read("bloomery", "03-props.body")?)?;
        *document.pointer_mut(pointer).ok_or("no such field")? = value;
        let after = identify(
            None,
            &listed,
            Some(&Props::parse(document.to_string().as_bytes())?),
        )?;
        assert_ne!(before, after, "{pointer}");
        assert_eq!(
            before.served_model, after.served_model,
            "{pointer}: the name is the same"
        );
    }
    Ok(())
}

#[test]
fn a_named_model_must_be_one_the_server_lists() -> Res<()> {
    let listed = vec!["a".to_owned(), "b".to_owned()];
    let id = identify(Some(&name("b")), &listed, None)?;
    assert_eq!(id.served_model.as_str(), "b");
    let refused = identify(Some(&name("c")), &listed, None);
    assert_eq!(
        refused,
        Err(IdentityError::NotServed {
            asked: "c".to_owned(),
            served: listed
        })
    );
    Ok(())
}

#[test]
fn a_named_model_is_taken_as_it_is_when_the_server_lists_none() -> Res<()> {
    let id = identify(Some(&name("m")), &[], None)?;
    assert_eq!(id.served_model.as_str(), "m");
    Ok(())
}

#[test]
fn a_model_with_no_list_is_the_engine_of_the_name_given_and_what_props_declares() -> Res<()> {
    let bare = identify_unlisted(&name("m"), None);
    assert_eq!(
        (
            bare.backend.as_str(),
            bare.served_model.as_str(),
            bare.fingerprint.as_str()
        ),
        ("unknown", "m", "unknown"),
        "no list and no /props: the name, and `unknown` for what nothing declared"
    );
    assert_eq!(
        bare,
        identify(Some(&name("m")), &[], None)?,
        "the same engine as a server that lists none and declares nothing"
    );
    let declared = identify_unlisted(&name("m"), Some(&props("bloomery")?));
    assert_eq!(declared.backend, "bloomery", "the software /props declares");
    assert_ne!(declared.fingerprint, "unknown", "and its fingerprint");
    assert_eq!(declared.served_model.as_str(), "m", "under the name given");
    Ok(())
}

#[test]
fn a_named_model_beats_the_one_a_server_declares() -> Res<()> {
    let listed = vec!["Qwen4-35B-A3B".to_owned(), "other".to_owned()];
    let id = identify(Some(&name("other")), &listed, Some(&props("bloomery")?))?;
    assert_eq!(id.served_model.as_str(), "other");
    assert_eq!(
        id.backend, "bloomery",
        "the software is still the one declared"
    );
    Ok(())
}

#[test]
fn no_model_named_and_none_settled_is_a_refusal_for_each_case() -> Res<()> {
    assert_eq!(
        identify(None, &[], None),
        Err(IdentityError::NoModels),
        "nothing listed"
    );
    let several = vec!["a".to_owned(), "b".to_owned()];
    assert_eq!(
        identify(None, &several, None),
        Err(IdentityError::Ambiguous {
            served: several.clone()
        }),
        "two listed, none declared"
    );
    let llama = props("llama")?;
    assert_eq!(
        identify(None, &several, Some(&llama)),
        Err(IdentityError::Ambiguous { served: several }),
        "llama-server's alias is its path, which is not a declaration of the served name here"
    );
    let bloomery = props("bloomery")?;
    let id = identify(
        None,
        &["x".to_owned(), "Qwen4-35B-A3B".to_owned()],
        Some(&bloomery),
    )?;
    assert_eq!(
        id.served_model.as_str(),
        "Qwen4-35B-A3B",
        "bloomery says which it serves"
    );
    Ok(())
}

#[test]
fn each_refusal_says_what_is_wrong_and_what_to_type() {
    let served: Vec<String> = ["a", "b"].map(str::to_owned).into();
    let cases = [
        (
            IdentityError::NoModels,
            "no_model: the server lists no model — name the model to ask for (tongs run --model NAME)",
        ),
        (
            IdentityError::NotServed {
                asked: "c".to_owned(),
                served: served.clone(),
            },
            "model_not_served: the server serves a, b, not c — pick one of them (tongs run --model NAME)",
        ),
        (
            IdentityError::Ambiguous { served },
            "model_ambiguous: the server serves a, b and does not say which to use — pick one (tongs run --model NAME)",
        ),
    ];
    for (error, text) in cases {
        assert_eq!(error.to_string(), text);
    }
}

#[test]
fn a_long_list_is_cut_to_six_names_and_a_count() {
    let served: Vec<String> = (1..=10).map(|n| format!("m{n}")).collect();
    let text = IdentityError::Ambiguous { served }.to_string();
    assert!(text.contains("m1, m2, m3, m4, m5, m6 and 4 more"), "{text}");
}
