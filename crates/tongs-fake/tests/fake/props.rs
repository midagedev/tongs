//! `GET /props`, served only when a test asks for it: the keys a client reads, in the captured shape, declaring image
//! input true, false or not at all.

use std::path::Path;

use serde_json::Value;
use tongs_fake::{FakeError, FakeServer, Profile, PropsRoute};

use crate::support::{Res, call};

/// The document `GET /props` answered, as JSON.
async fn props_of(profile: Profile, route: PropsRoute) -> Res<(u16, Value, Option<String>)> {
    let server = FakeServer::builder(profile).props(route).start().await?;
    let answer = call(server.addr(), "GET", "/props", "").await?;
    let content_type = answer.header("content-type").map(str::to_owned);
    let body = answer.json().unwrap_or(Value::Null);
    let status = answer.status;
    server.shutdown().await?;
    Ok((status, body, content_type))
}

#[tokio::test]
async fn the_route_is_absent_until_a_test_asks_for_it() -> Res<()> {
    for profile in [
        Profile::Slot,
        Profile::Bloomery,
        Profile::Plain,
        Profile::Hosted,
    ] {
        let (status, _, _) = props_of(profile, PropsRoute::Absent).await?;
        assert_eq!(
            status, 404,
            "{profile:?}: no such route, as before it existed"
        );
    }
    Ok(())
}

#[tokio::test]
async fn each_captured_profile_declares_image_input_as_the_route_says() -> Res<()> {
    for profile in [Profile::Slot, Profile::Bloomery] {
        for (route, vision) in [
            (PropsRoute::Sees, Some(true)),
            (PropsRoute::NoImages, Some(false)),
            (PropsRoute::Silent, None),
        ] {
            let (status, body, content_type) = props_of(profile, route).await?;
            assert_eq!(status, 200, "{profile:?} {route:?}");
            assert_eq!(
                body.pointer("/modalities/vision").and_then(Value::as_bool),
                vision,
                "{profile:?} {route:?}: {body}"
            );
            assert_eq!(
                body.get("modalities").is_some(),
                vision.is_some(),
                "{profile:?} {route:?}: a silent document has no `modalities` key at all"
            );
            assert_eq!(
                content_type.as_deref(),
                Some("application/json; charset=utf-8"),
                "{profile:?}: the captured servers' content type"
            );
            assert_eq!(
                body.get("model_alias").and_then(Value::as_str),
                Some("tongs-fake"),
                "{profile:?}: the model the fake lists at /v1/models"
            );
        }
    }
    Ok(())
}

/// Every key the fake's document holds is a key of the captured document of the server it imitates, at the top and one
/// level down where the fake nests: the fake sends a subset, never a key a real server does not.
#[tokio::test]
async fn the_documents_keys_are_keys_of_the_captured_ones() -> Res<()> {
    let shapes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/shapes");
    for (profile, set) in [(Profile::Slot, "llama"), (Profile::Bloomery, "bloomery")] {
        let captured: Value =
            serde_json::from_slice(&std::fs::read(shapes.join(set).join("03-props.body"))?)?;
        let (_, ours, _) = props_of(profile, PropsRoute::Sees).await?;
        let keys = |value: &Value| -> Vec<String> {
            value
                .as_object()
                .map(|object| object.keys().cloned().collect())
                .unwrap_or_default()
        };
        for key in keys(&ours) {
            assert!(
                captured.get(&key).is_some(),
                "{set}: `{key}` is not in the captured document"
            );
            let nested = ours.get(&key).map(keys).unwrap_or_default();
            for inner in nested {
                assert!(
                    captured
                        .get(&key)
                        .is_some_and(|value| value.get(&inner).is_some()),
                    "{set}: `{key}.{inner}` is not in the captured document"
                );
            }
        }
        for inner in keys(ours.pointer("/engine/model").unwrap_or(&Value::Null)) {
            assert!(
                captured
                    .pointer("/engine/model")
                    .is_some_and(|value| value.get(&inner).is_some()),
                "{set}: `engine.model.{inner}` is not in the captured document"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_server_of_the_openai_wire_cannot_serve_a_document_no_capture_has() -> Res<()> {
    for profile in [Profile::Plain, Profile::Hosted] {
        let started = FakeServer::builder(profile)
            .props(PropsRoute::Sees)
            .start()
            .await;
        assert!(
            matches!(started, Err(FakeError::NoPropsDocument)),
            "{profile:?}: {:?}",
            started.map(|_| ())
        );
    }
    Ok(())
}

#[tokio::test]
async fn only_a_get_reads_the_route() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .start()
        .await?;
    let answer = call(server.addr(), "POST", "/props", "{}").await?;
    assert_eq!(answer.status, 405, "{}", answer.body);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn the_window_is_declared_only_when_a_test_gives_one() -> Res<()> {
    for profile in [Profile::Slot, Profile::Bloomery] {
        let bare = FakeServer::builder(profile)
            .props(PropsRoute::Sees)
            .start()
            .await?;
        let body = call(bare.addr(), "GET", "/props", "").await?.json()?;
        assert!(
            body.get("default_generation_settings").is_none(),
            "{profile:?}: the fake has no window of its own to declare: {body}"
        );
        bare.shutdown().await?;
        let sized = FakeServer::builder(profile)
            .props(PropsRoute::Silent)
            .props_window(8192)
            .start()
            .await?;
        let body = call(sized.addr(), "GET", "/props", "").await?.json()?;
        assert_eq!(
            body["default_generation_settings"]["n_ctx"], 8192,
            "{profile:?}: the window, where llama-server and bloomery declare it"
        );
        assert!(
            body.get("modalities").is_none(),
            "{profile:?}: and nothing else changed"
        );
        sized.shutdown().await?;
    }
    Ok(())
}
