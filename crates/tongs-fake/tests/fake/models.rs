//! `GET /v1/models`: the list by default, and the two answers of a server that has none, so a client's handling of a
//! hosted API without a model list is tested against a server that really answers so.

use serde_json::Value;
use tongs_fake::{FakeServer, ModelsRoute, Profile};

use crate::support::{Res, call};

#[tokio::test]
async fn the_list_is_served_until_a_test_asks_for_none() -> Res<()> {
    let server = FakeServer::builder(Profile::Hosted)
        .models(["a", "b"])
        .start()
        .await?;
    let answer = call(server.addr(), "GET", "/v1/models", "").await?;
    let body = answer.json()?;
    let ids: Vec<&str> = body
        .get("data")
        .and_then(Value::as_array)
        .map(|data| data.iter().filter_map(|m| m["id"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(answer.status, 200, "the default route lists the models");
    assert_eq!(ids, ["a", "b"], "the builder's ids, in order");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_absent_route_is_a_404_for_every_method_and_the_chat_route_is_untouched() -> Res<()> {
    let server = FakeServer::builder(Profile::Hosted)
        .models_route(ModelsRoute::Absent)
        .start()
        .await?;
    for method in ["GET", "POST"] {
        let answer = call(server.addr(), method, "/v1/models", "").await?;
        assert_eq!(
            answer.status, 404,
            "{method}: a hosted API without a model list answers not found, not method not allowed"
        );
    }
    let chat = call(
        server.addr(),
        "POST",
        "/v1/chat/completions",
        r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await?;
    assert_ne!(
        chat.status, 404,
        "the chat route is served whether the list is: {}",
        chat.status
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_unreadable_route_answers_200_with_an_array_that_is_no_list() -> Res<()> {
    let server = FakeServer::builder(Profile::Hosted)
        .models_route(ModelsRoute::Unreadable)
        .start()
        .await?;
    let answer = call(server.addr(), "GET", "/v1/models", "").await?;
    assert_eq!(answer.status, 200, "the route answers");
    assert_eq!(
        answer.json()?,
        Value::Array(Vec::new()),
        "an array, where the list is an object with a `data` array"
    );
    server.shutdown().await?;
    Ok(())
}
