//! `/props` read from what both servers really answered (`tests/shapes/*/03-props.body`), and from the documents a
//! server that is neither could send.

use serde_json::{Value, json};

use super::{NotProps, Props};
use crate::engine::openai::tests::shapes::read;
use crate::units::Tokens;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The captured `/props` of a set, as JSON.
fn captured(set: &str) -> Res<Value> {
    Ok(serde_json::from_slice(&read(set, "03-props.body")?)?)
}

/// A document as the bytes a server sends.
fn bytes(document: &Value) -> Vec<u8> {
    document.to_string().into_bytes()
}

/// The fingerprint of a document.
fn fingerprint(document: &Value) -> Res<Option<String>> {
    Ok(Props::parse(&bytes(document))?.fingerprint())
}

fn is_hex_64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[test]
fn bloomery_declares_its_software_its_model_and_its_template() -> Res<()> {
    for (set, alias) in [
        ("bloomery", "Qwen4-35B-A3B"),
        ("bloomery-inkling2", "Inkling-2-Mini"),
    ] {
        let props = Props::parse(&read(set, "03-props.body")?)?;
        assert_eq!(props.software(), Some("bloomery"), "{set}: engine.name");
        assert_eq!(props.model_alias(), Some(alias), "{set}: model_alias");
        let print = props.fingerprint().ok_or("no fingerprint")?;
        assert!(is_hex_64(&print), "{set}: a SHA-256 in hex: {print}");
    }
    Ok(())
}

#[test]
fn every_captured_server_declares_no_vision_at_props_and_a_flip_of_it_declares_vision() -> Res<()> {
    for set in ["bloomery", "bloomery-inkling2", "llama"] {
        let mut document = captured(set)?;
        let declared = Props::parse(&bytes(&document))?.vision();
        assert_eq!(
            declared.map(|declared| (declared.vision, declared.route.to_string())),
            Some((false, "/props".to_owned())),
            "{set}: the capture says modalities.vision false, and where it said so"
        );
        // Derived, not captured: the same document with the one field flipped, as a server with an encoder would send it.
        document["modalities"]["vision"] = json!(true);
        assert_eq!(
            Props::parse(&bytes(&document))?
                .vision()
                .map(|declared| declared.vision),
            Some(true),
            "{set}: a vision of true is read as true"
        );
    }
    Ok(())
}

#[test]
fn a_document_with_no_modalities_or_a_vision_that_is_not_a_boolean_declares_nothing() -> Res<()> {
    for document in [
        json!({"model_alias": "m"}),
        json!({"modalities": {}}),
        json!({"modalities": {"vision": "yes"}}),
        json!({"modalities": "vision"}),
    ] {
        assert_eq!(
            Props::parse(&bytes(&document))?.vision(),
            None,
            "{document}: tongs reads no more than the server says"
        );
    }
    Ok(())
}

#[test]
fn llama_server_declares_a_model_path_and_a_template_and_no_software() -> Res<()> {
    let props = Props::parse(&read("llama", "03-props.body")?)?;
    assert_eq!(props.software(), None, "llama-server's engine is null");
    assert_eq!(props.model_alias(), Some("<model-path>"), "model_alias");
    let print = props.fingerprint().ok_or("no fingerprint")?;
    assert!(is_hex_64(&print), "a SHA-256 in hex: {print}");
    Ok(())
}

#[test]
fn the_three_captured_sets_have_three_fingerprints() -> Res<()> {
    let mut prints = Vec::new();
    for set in ["bloomery", "bloomery-inkling2", "llama"] {
        prints.push(Props::parse(&read(set, "03-props.body")?)?.fingerprint());
    }
    assert_eq!(prints.iter().flatten().count(), 3, "each declares enough");
    prints.dedup();
    assert_eq!(prints.len(), 3, "no two sets share a fingerprint");
    Ok(())
}

#[test]
fn what_changes_on_each_launch_does_not_move_the_fingerprint() -> Res<()> {
    let base = captured("bloomery")?;
    let print = fingerprint(&base)?;
    assert!(print.is_some(), "the capture declares a model");
    let mut moved = base;
    moved["engine"]["args"] = json!(["bloomery-serve", "--port", "9999"]);
    moved["engine"]["server_pid"] = json!(1);
    moved["engine"]["version"] = json!("another build");
    moved["engine"]["placement"] = json!({});
    moved["build_info"] = json!("another build");
    moved["total_slots"] = json!(7);
    assert_eq!(
        fingerprint(&moved)?,
        print,
        "launch facts are not the model"
    );
    Ok(())
}

#[test]
fn llama_launch_facts_do_not_move_the_fingerprint_either() -> Res<()> {
    let base = captured("llama")?;
    let mut moved = base.clone();
    moved["build_info"] = json!("b1-aaaaaaaaa");
    moved["total_slots"] = json!(4);
    moved["model_alias"] = json!("another alias");
    assert_eq!(
        fingerprint(&moved)?,
        fingerprint(&base)?,
        "alias, build and slots are not the model"
    );
    Ok(())
}

#[test]
fn each_declared_part_of_the_model_and_the_template_moves_it() -> Res<()> {
    let base = captured("bloomery")?;
    let print = fingerprint(&base)?;
    for (field, other) in [
        ("format", json!("safetensors")),
        ("arch", json!("another")),
        ("quant", json!("q2_K")),
        ("bytes", json!(1)),
        ("files", json!(9)),
    ] {
        let mut changed = base.clone();
        changed["engine"]["model"][field] = other;
        assert_ne!(fingerprint(&changed)?, print, "engine.model.{field}");
    }
    let mut changed = base;
    changed["chat_template"] = json!("{{ another }}");
    assert_ne!(fingerprint(&changed)?, print, "chat_template");

    let llama = captured("llama")?;
    for field in ["model_path", "chat_template"] {
        let mut changed = llama.clone();
        changed[field] = json!("another");
        assert_ne!(
            fingerprint(&changed)?,
            fingerprint(&llama)?,
            "llama {field}"
        );
    }
    Ok(())
}

#[test]
fn a_value_moved_to_another_field_is_another_fingerprint() -> Res<()> {
    let one = json!({"engine": {"model": {"format": "a", "arch": "b"}}});
    let other = json!({"engine": {"model": {"format": "b", "arch": "a"}}});
    assert_ne!(
        fingerprint(&one)?,
        fingerprint(&other)?,
        "format a arch b, and the reverse"
    );
    let joined = json!({"engine": {"model": {"format": "ab"}}});
    let split = json!({"engine": {"model": {"format": "a", "arch": "b"}}});
    assert_ne!(
        fingerprint(&joined)?,
        fingerprint(&split)?,
        "one field of `ab`, two of `a` and `b`"
    );
    Ok(())
}

#[test]
fn engine_model_wins_over_model_path_where_both_are_declared() -> Res<()> {
    let base = captured("bloomery")?;
    assert!(
        base.get("model_path").is_some(),
        "the capture holds a model_path too"
    );
    let mut moved = base.clone();
    moved["model_path"] = json!("/somewhere/else.gguf");
    assert_eq!(
        fingerprint(&moved)?,
        fingerprint(&base)?,
        "a path is where the file was, not what it is"
    );
    Ok(())
}

#[test]
fn a_document_that_declares_nothing_declares_no_fingerprint() -> Res<()> {
    let props = Props::parse(b"{}")?;
    assert_eq!(props, Props::default(), "an empty object");
    assert_eq!(props.fingerprint(), None, "nothing to hash");
    let wrong = json!({"engine": {"name": 5, "model": {"format": 1, "bytes": "many"}}, "model_alias": ["x"], "chat_template": null});
    let props = Props::parse(&bytes(&wrong))?;
    assert_eq!(
        props,
        Props::default(),
        "a field of the wrong type is a field not declared"
    );
    Ok(())
}

#[test]
fn a_body_that_is_not_a_props_object_is_refused_by_name() {
    for body in [
        &b"<html>not here</html>"[..],
        b"[]",
        b"\"props\"",
        b"",
        b"null",
    ] {
        let refused = Props::parse(body);
        assert!(
            matches!(&refused, Err(NotProps(_))),
            "{:?} is not a props document: {refused:?}",
            String::from_utf8_lossy(body)
        );
    }
}

#[test]
fn the_refusal_says_what_the_body_was() {
    let refused = Props::parse(b"<html>").map_err(|why| why.to_string());
    assert!(
        matches!(&refused, Err(text) if text.starts_with("the /props body is not a JSON object (")),
        "{refused:?}"
    );
}

#[test]
fn both_servers_declare_their_context_window_at_the_same_place() -> Res<()> {
    for set in ["bloomery", "bloomery-inkling2", "llama"] {
        let props = Props::parse(&read(set, "03-props.body")?)?;
        assert_eq!(
            props.context().map(Tokens::get),
            Some(16_384),
            "{set}: default_generation_settings.n_ctx of the capture"
        );
    }
    Ok(())
}

#[test]
fn a_window_that_is_not_a_positive_whole_number_is_none_declared() -> Res<()> {
    let window = |value: Value| -> Res<Option<u64>> {
        let document = json!({"default_generation_settings": {"n_ctx": value}});
        Ok(Props::parse(&bytes(&document))?.context().map(Tokens::get))
    };
    assert_eq!(window(json!(4096))?, Some(4096));
    for (what, value) in [
        ("zero", json!(0)),
        ("negative", json!(-1)),
        ("a fraction", json!(1.5)),
        ("text", json!("4096")),
        ("null", Value::Null),
    ] {
        assert_eq!(window(value)?, None, "{what}");
    }
    assert_eq!(
        Props::parse(&bytes(&json!({"model_alias": "m"})))?.context(),
        None,
        "no settings at all"
    );
    Ok(())
}

#[test]
fn the_declaration_of_each_captured_server_is_what_its_document_says() -> Res<()> {
    let llama = Props::parse(&read("llama", "03-props.body")?)?.declaration();
    assert_eq!(llama.software, None, "llama-server names no software");
    assert_eq!(
        llama.build.as_deref(),
        Some("b13129-79fb30779"),
        "build_info"
    );
    assert_eq!(llama.slots, Some(1), "total_slots");
    assert_eq!(llama.tools, Some(true), "chat_template_caps.supports_tools");
    assert_eq!(
        llama.parallel_tools,
        Some(true),
        "supports_parallel_tool_calls"
    );
    assert_eq!(
        llama.preserve_reasoning,
        Some(true),
        "supports_preserve_reasoning"
    );
    assert_eq!(
        llama.reasoning_effort_levels.as_deref(),
        Some(&["low".to_owned(), "high".to_owned(), "xhigh".to_owned()][..]),
        "reasoning_effort_levels, in the order sent"
    );
    assert_eq!(
        llama.thinking_off, None,
        "llama-server declares no thinking_off"
    );

    let bloomery = Props::parse(&read("bloomery", "03-props.body")?)?.declaration();
    assert_eq!(
        bloomery.software.as_deref(),
        Some("bloomery"),
        "engine.name"
    );
    assert_eq!(
        bloomery.build.as_deref(),
        Some("bloomery-serve 0.4.6 (9572620802ce)"),
        "build_info"
    );
    assert_eq!(bloomery.tools, Some(true), "supports_tools");
    assert_eq!(
        bloomery.parallel_tools,
        Some(true),
        "supports_parallel_tool_calls"
    );
    assert_eq!(
        bloomery.preserve_reasoning, None,
        "bloomery's caps hold no supports_preserve_reasoning: not declared, not false"
    );
    assert_eq!(bloomery.reasoning_effort_levels, None, "none declared");
    assert_eq!(
        bloomery.thinking_off.as_deref(),
        Some("switch"),
        "thinking_off"
    );
    Ok(())
}

#[test]
fn a_part_that_is_absent_or_of_another_type_is_not_declared_and_never_guessed() -> Res<()> {
    let declared =
        |document: Value| -> Res<_> { Ok(Props::parse(&bytes(&document))?.declaration()) };
    let none = declared(json!({"model_alias": "m"}))?;
    assert_eq!(
        (
            none.slots,
            none.tools,
            none.parallel_tools,
            none.thinking_off,
            none.build
        ),
        (None, None, None, None, None),
        "a document with no caps, no slots and no build declares none of them"
    );
    let odd = declared(json!({
        "total_slots": "one",
        "build_info": 7,
        "thinking_off": ["switch"],
        "chat_template_caps": {"supports_tools": "yes", "supports_parallel_tool_calls": null,
                               "reasoning_effort_levels": "low"}
    }))?;
    assert_eq!(
        (
            odd.slots,
            odd.build,
            odd.thinking_off,
            odd.tools,
            odd.parallel_tools
        ),
        (None, None, None, None, None),
        "a value of another type is a part the server did not declare"
    );
    assert_eq!(
        odd.reasoning_effort_levels, None,
        "levels that are not a list of words"
    );
    let zero = declared(json!({"total_slots": 0}))?;
    assert_eq!(zero.slots, None, "no slots at all is not a count of slots");
    let off = declared(json!({"chat_template_caps": {"supports_tools": false}}))?;
    assert_eq!(off.tools, Some(false), "a declared false is a declaration");
    Ok(())
}

// 2026-12-12: a harness reads a reasoning budget from `/props` only where a server declares one, and neither captured server
// does: bloomery-serve declares how thinking goes off and llama-server the levels of `reasoning_effort`, and neither names a
// token budget. `tongs doctor` therefore says `not declared` and invents no key. A re-captured document that names a budget
// turns this red: that is the day a key can be read, with the document in hand to name it.
#[test]
fn no_captured_props_names_a_reasoning_budget_so_the_doctor_has_none_to_read() -> Res<()> {
    for set in ["bloomery", "bloomery-inkling2", "llama"] {
        let text = String::from_utf8(read(set, "03-props.body")?)?.to_lowercase();
        assert!(
            !text.contains("budget"),
            "{set}'s /props names a budget: read it in the doctor and write its row"
        );
    }
    Ok(())
}

// 2026-12-12: `reasoning_budget` is read as the server words it, and `request` is the one word that says each request takes an
// integer budget; any other word, and a value that is no text, declares nothing tongs reads.
#[test]
fn a_reasoning_budget_declared_as_request_is_the_one_word_read_and_any_other_is_kept_as_written()
-> Res<()> {
    let declared =
        |document: Value| -> Res<_> { Ok(Props::parse(&bytes(&document))?.declaration()) };
    let request = declared(json!({"reasoning_budget": "request", "thinking_off": "switch"}))?;
    assert_eq!(request.reasoning_budget.as_deref(), Some("request"));
    assert!(request.budget_per_request());
    assert_eq!(
        request.thinking_off.as_deref(),
        Some("switch"),
        "the key sits beside `thinking_off`, in the top object"
    );
    let other = declared(json!({"reasoning_budget": "server"}))?;
    assert_eq!(
        other.reasoning_budget.as_deref(),
        Some("server"),
        "another word is kept as the server wrote it"
    );
    assert!(!other.budget_per_request(), "and is not read as a budget");
    for odd in [
        json!(4096),
        json!(true),
        json!(null),
        json!({"a": "request"}),
    ] {
        let none = declared(json!({ "reasoning_budget": odd }))?;
        assert_eq!(none.reasoning_budget, None, "{odd}: not text, not declared");
        assert!(!none.budget_per_request());
    }
    let nested = declared(json!({"chat_template_caps": {"reasoning_budget": "request"}}))?;
    assert!(
        !nested.budget_per_request(),
        "only the top object's key is read"
    );
    assert!(!declared(json!({"model_alias": "m"}))?.budget_per_request());
    Ok(())
}
