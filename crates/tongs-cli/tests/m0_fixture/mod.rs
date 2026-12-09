#![cfg(test)]
//! The M0 script on the fake: its scripted replies, one a model turn, and one function that starts a fake, runs the
//! binary against it with the script and returns what the binary printed and what the fake recorded. Shared by the
//! tests of the outcome lines and of the request bytes; every test binary that declares this module uses all of it.

use std::ffi::OsStr;

use tongs_fake::{CountsMode, Echo, FakeServer, Profile, RecordedRequest, Reply, ReuseModel};

use crate::common::{DEADLINE, Ran, Res, Tmp, script, tongs};

/// The script's file name under `tests/scripts/`.
pub(crate) const SCRIPT: &str = "m0.txt";

/// The model the fake serves: named here, so the goldens do not depend on a profile's default id.
pub(crate) const MODEL: &str = "tongs-fake";

/// The path chat requests are posted to.
pub(crate) const CHAT: &str = "/v1/chat/completions";

/// The replies the script's five runs get, one each. The third is the one the script cancels: it sends its pieces
/// and goes silent, so the run's token fires on a stream still open.
pub(crate) fn replies() -> Vec<Reply> {
    vec![
        Reply::text("Red is a primary colour."),
        Reply::text("Blue is a second one."),
        Reply::stall("The sea is a wide blue expanse that rolls and breathes under the sky."),
        Reply::text("The sea is wide, blue and deep, and it never rests."),
        Reply::text("You are welcome."),
    ]
}

/// What one run of the script did.
pub(crate) struct Played {
    pub(crate) ran: Ran,
    /// The chat requests the fake recorded, in order.
    pub(crate) chats: Vec<RecordedRequest>,
}

/// Runs the M0 script with `args` after `--script`, against a fake of `model` that counts as `counts` and answers
/// with `replies`.
pub(crate) async fn play_with(
    model: ReuseModel,
    counts: CountsMode,
    replies: Vec<Reply>,
    script_name: &str,
    args: &[&str],
) -> Res<Played> {
    // The profile and the echo are named, not defaulted: the expected lines are derived for a server that caches an
    // answer sent back whole (`Echo::default()`, the echo fact `--reuse` declares), whatever a profile's default is.
    let server = FakeServer::builder(Profile::Bloomery)
        .reuse(model)
        .counts(counts)
        .echo(Echo::default())
        .models([MODEL])
        .replies(replies)
        .start()
        .await?;
    let state = Tmp::new()?;
    let url = server.url();
    let script_path = script(script_name);
    let mut line: Vec<&OsStr> = vec![
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(&url),
        OsStr::new("--script"),
        script_path.as_os_str(),
        OsStr::new("--state-dir"),
        state.path().as_os_str(),
    ];
    line.extend(args.iter().map(OsStr::new));
    let ran = tongs(DEADLINE, &line, &[]).await?;
    let chats = server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path == CHAT)
        .collect();
    server.shutdown().await?;
    Ok(Played { ran, chats })
}

/// The M0 script against a fake of `model`, with `args` (the `--reuse` fact and the rest).
pub(crate) async fn play(model: ReuseModel, args: &[&str]) -> Res<Played> {
    play_with(model, CountsMode::UsageAndTimings, replies(), SCRIPT, args).await
}
