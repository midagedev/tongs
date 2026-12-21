use std::net::{Ipv4Addr, TcpListener};

use tongs_fake::{FakeBuilder, FakeError, Profile, Reply, StatusCode};

use crate::support::{Res, chat, request, start_as, text, user};

#[tokio::test]
async fn a_looped_script_starts_again_at_its_first_reply_and_is_never_exhausted() -> Res<()> {
    let replies = [
        Reply::text("one"),
        Reply::error(StatusCode::SERVICE_UNAVAILABLE, "two"),
    ];
    let server = start_as(Profile::Plain, FakeBuilder::looped, replies).await?;
    let mut seen = Vec::new();
    for _ in 0..3 {
        let said = chat(server.addr(), &request(&[user("hi")])).await?;
        let refused = chat(server.addr(), &request(&[user("hi")])).await?;
        seen.push((
            said.status,
            text(&said.json()?, "/choices/0/message/content")?.to_owned(),
            refused.status,
            text(&refused.json()?, "/error/message")?.to_owned(),
        ));
    }
    assert_eq!(
        seen,
        vec![(200, "one".to_owned(), 503, "two".to_owned()); 3],
        "six requests on a script of two are the two replies three times over, in order"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_looped_script_with_no_reply_is_still_exhausted() -> Res<()> {
    let server = start_as(Profile::Plain, FakeBuilder::looped, []).await?;
    let answer = chat(server.addr(), &request(&[user("hi")])).await?;
    assert_eq!(
        (
            answer.status,
            text(&answer.json()?, "/error/code")?.to_owned()
        ),
        (500, "script_exhausted".to_owned()),
        "there is nothing to repeat, and the fake does not invent a reply"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_server_given_a_port_listens_on_it_and_a_second_one_is_refused_by_that_port() -> Res<()> {
    let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
    let server = start_as(Profile::Plain, |builder| builder.port(free), []).await?;
    assert_eq!(
        server.url(),
        format!("http://127.0.0.1:{free}"),
        "the address is the port asked for"
    );
    let second = start_as(Profile::Plain, |builder| builder.port(free), []).await;
    let refused = second
        .err()
        .ok_or("a second server started on a taken port")?;
    let refused = refused
        .downcast_ref::<FakeError>()
        .ok_or("the refusal is not a FakeError")?;
    assert!(
        matches!(refused, FakeError::BindPort { port, .. } if *port == free),
        "the refusal names the port that was asked for: {refused}"
    );
    Ok(server.shutdown().await?)
}
