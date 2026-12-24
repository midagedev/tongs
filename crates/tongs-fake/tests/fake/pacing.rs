use std::time::{Duration, Instant};

use tongs_fake::{Profile, Reply, StatusCode};

use crate::support::{
    Live, Res, chat, chat_on_a_paused_clock, request, start, start_as, streaming, user,
};

// PIN(2026-12-21): design values; each is a lower bound a sleep cannot undercut, so no run is too slow to pass.
const THINKING: Duration = Duration::from_millis(250);
const GAP: Duration = Duration::from_millis(60);

const FOUR_DELTAS: &str = "0123456701234567012345670123456";

#[tokio::test]
async fn a_streamed_reply_scripted_after_a_delay_sends_its_first_event_no_sooner() -> Res<()> {
    let server = start([Reply::text("ok").after(THINKING)]).await?;
    let asked = Instant::now();
    let mut live = Live::open(server.addr(), &streaming(&[user("hi")], false)).await?;
    live.events(1).await?;

    assert!(
        asked.elapsed() >= THINKING,
        "the first event came {:?} after the request, sooner than the {THINKING:?} scripted",
        asked.elapsed()
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_whole_reply_and_a_scripted_error_wait_the_same_delay_before_their_head() -> Res<()> {
    let refusal = Reply::error(StatusCode::SERVICE_UNAVAILABLE, "overloaded").after(THINKING);
    let server = start([Reply::text("ok").after(THINKING), refusal]).await?;
    for (status, what) in [(200, "a whole reply"), (503, "a scripted error")] {
        let asked = Instant::now();
        let answer = chat(server.addr(), &request(&[user("hi")])).await?;
        assert_eq!(answer.status, status, "{what}: {}", answer.body);
        assert!(
            asked.elapsed() >= THINKING,
            "{what} was whole {:?} after the request, sooner than the {THINKING:?} scripted",
            asked.elapsed()
        );
    }
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_paced_stream_takes_its_delay_and_a_gap_between_each_two_deltas() -> Res<()> {
    let server = start([Reply::text(FOUR_DELTAS).after(THINKING).paced(GAP)]).await?;
    let answer = chat(server.addr(), &streaming(&[user("hi")], true)).await?;
    assert!(
        answer.complete,
        "a paced stream ends as an unpaced one does"
    );

    let recorded = server.requests();
    let [only] = recorded.as_slice() else {
        return Err(format!("one request expected, got {}", recorded.len()).into());
    };
    assert_eq!(
        only.deltas_sent, 4,
        "the text is four deltas of eight characters, so three gaps"
    );
    let took = only
        .answer_last_byte_at
        .ok_or("the answer has no last byte")?
        .duration_since(only.first_byte_at);
    assert!(
        took >= THINKING + GAP * 3,
        "the server sent its last byte {took:?} after the request, sooner than the delay and three gaps"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_pace_changes_no_byte_of_a_stream_and_does_nothing_to_a_whole_reply() -> Res<()> {
    let replies = [
        Reply::text(FOUR_DELTAS),
        Reply::text(FOUR_DELTAS).paced(GAP),
        Reply::text(FOUR_DELTAS).paced(Duration::from_secs(3600)),
    ];
    let server = start_as(Profile::Plain, |builder| builder, replies).await?;
    let plain = chat(server.addr(), &streaming(&[user("hi")], true)).await?;
    let paced = chat(server.addr(), &streaming(&[user("hi")], true)).await?;
    let numbered = |body: &str, id: &str| body.replace(id, "chatcmpl-fake-N");
    assert_eq!(
        numbered(&paced.body, "chatcmpl-fake-2"),
        numbered(&plain.body, "chatcmpl-fake-1"),
        "but for the request's number, the paced stream is the unpaced one byte for byte"
    );

    let whole = chat(server.addr(), &request(&[user("hi")])).await?;
    assert_eq!(
        whole.status, 200,
        "a whole reply has no deltas to pace, so an hour's gap is never waited: {}",
        whole.body
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_client_reads_each_delta_of_a_paced_stream_when_it_is_sent_not_all_at_the_end() -> Res<()>
{
    let gap = Duration::from_millis(500);
    let server = start([Reply::text(FOUR_DELTAS).paced(gap)]).await?;
    let mut live = Live::open(server.addr(), &streaming(&[user("hi")], false)).await?;
    live.events(2).await?;
    assert!(
        live.silent_for(Duration::from_millis(100)).await?,
        "the role and the first delta are read at once, and the second delta is not there a fifth of a gap later"
    );
    live.events(3).await?;
    Ok(server.shutdown().await?)
}

#[tokio::test(start_paused = true)]
async fn on_a_paused_clock_hours_of_pacing_pass_at_once_and_to_the_millisecond() -> Res<()> {
    const HOUR: Duration = Duration::from_secs(3600);
    let paced = Reply::text(FOUR_DELTAS).after(HOUR).paced(HOUR);
    let refusal = Reply::error(StatusCode::SERVICE_UNAVAILABLE, "overloaded").after(HOUR);
    let server = start([paced.clone(), paced, refusal]).await?;
    let cases = [
        (streaming(&[user("hi")], true), 200, HOUR * 4, "a stream"),
        (request(&[user("hi")]), 200, HOUR, "a whole reply"),
        (request(&[user("hi")]), 503, HOUR, "a scripted error"),
    ];
    for (body, status, scripted, what) in cases {
        let asked = tokio::time::Instant::now();
        let answer = chat_on_a_paused_clock(server.addr(), &body).await?;
        assert_eq!(answer.status, status, "{what}: {}", answer.body);
        assert!(answer.complete, "{what} ends");
        assert_eq!(
            asked.elapsed(),
            scripted,
            "{what} takes its delay, and a stream its three gaps too, on tokio's clock and no other"
        );
    }
    Ok(server.shutdown().await?)
}
