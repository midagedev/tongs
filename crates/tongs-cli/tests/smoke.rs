#![cfg(test)]
//! The smoke run of a release archive (`tools/release/package.sh`, `.github/workflows/release.yml`): the binary that was
//! packed, not the one this test build made, prints the version it was built as and plays one script against the fake
//! server. It is `#[ignore]`d and refuses by name without `TONGS_SMOKE_BIN`, so the default suite never depends on a
//! release build (AGENTS.md: the default suite reaches no engine and no network, and builds nothing it was not asked to).
//!
//! `TONGS_SMOKE_BIN` is the binary; `TONGS_SMOKE_VERSION` the version it must say (this crate's own when unset).
//! `TONGS_SMOKE_COMMIT` and `TONGS_SMOKE_TARGET`, when both are given, make the line exact: `tongs <version> (<first 9
//! hex digits of the commit> <target>)`; without them it is `tongs <version>` or that with any commit and target.

use std::error::Error;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::timeout;
use tongs_fake::{FakeServer, Reply, ToolCallReply};

type Res<T> = Result<T, Box<dyn Error>>;

/// How long one run of the binary may take: a hung binary fails the smoke run in a minute, not at the job's limit.
// PIN(2026-12-11): the same bound as the tests of the binary in `common` (DEADLINE).
const DEADLINE: Duration = Duration::from_secs(60);

/// A variable of the smoke run's own environment, `None` when unset or empty.
#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place this release test reads the environment"
)]
fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|text| !text.is_empty())
}

/// A variable the run cannot go on without, refused by name when it is not set.
fn required(name: &str) -> Res<String> {
    var(name).ok_or_else(|| {
        format!(
            "smoke_gate_closed: {name} is not set — tools/release/package.sh runs this test with it"
        )
        .into()
    })
}

/// Runs `binary` with `args` in `dir` (or a fresh unique temporary folder when `None`), with the variables it reads
/// cleared, and returns its exit code, standard output and standard error.
async fn run_in(
    binary: &Path,
    dir: Option<&Path>,
    args: &[&OsStr],
) -> Res<(Option<i32>, String, String)> {
    let mut command = Command::new(binary);
    command.args(args);
    for name in [
        "HOME",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "TONGS_ENDPOINT",
        "TONGS_CONFIG",
    ] {
        command.env_remove(name);
    }
    let own_folder = if dir.is_none() {
        let folder = std::env::temp_dir().join(format!("tongs-smoke-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        Some(folder)
    } else {
        None
    };
    let cwd = dir.or(own_folder.as_deref()).ok_or("missing working dir")?;
    command
        .current_dir(cwd)
        .env("TONGS_ASK_BUDGET", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let out = timeout(DEADLINE, command.spawn()?.wait_with_output())
        .await
        .map_err(|_| format!("the binary ran past {DEADLINE:?}: it was killed"))??;
    if let Some(folder) = own_folder {
        std::fs::remove_dir_all(&folder).ok();
    }
    Ok((
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// Runs `binary` with `args` in a folder of its own.
async fn run(binary: &Path, args: &[&OsStr]) -> Res<(Option<i32>, String, String)> {
    run_in(binary, None, args).await
}

#[tokio::test]
#[ignore = "release smoke: set TONGS_SMOKE_BIN (tools/release/package.sh and the release CI job do)"]
async fn the_packed_binary_prints_its_version_and_answers_a_run() -> Res<()> {
    let binary = PathBuf::from(required("TONGS_SMOKE_BIN")?);
    let version =
        var("TONGS_SMOKE_VERSION").unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

    // `--version` is the tag's version, and names the commit and the target when the build was given them.
    let (code, out, err) = run(&binary, &[OsStr::new("--version")]).await?;
    assert_eq!((code, err.as_str()), (Some(0), ""), "--version: {out:?}");
    let named = match (var("TONGS_SMOKE_COMMIT"), var("TONGS_SMOKE_TARGET")) {
        (Some(commit), Some(target)) => {
            let shown = commit
                .chars()
                .take(9)
                .collect::<String>()
                .to_ascii_lowercase();
            Some(format!("tongs {version} ({shown} {target})\n"))
        }
        _ => None,
    };
    match named {
        Some(line) => assert_eq!(out, line, "the version line names the build"),
        None => assert!(
            out == format!("tongs {version}\n") || out.starts_with(&format!("tongs {version} (")),
            "the version line starts with the version: {out:?}"
        ),
    }

    // One script against the fake server: the binary answers with one outcome line and ends 0.
    let server = FakeServer::start([Reply::text("ok")]).await?;
    let folder = std::env::temp_dir().join(format!("tongs-smoke-state-{}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let script = folder.join("script.txt");
    std::fs::write(&script, "user hi\n")?;
    let state = folder.join("state");
    let url = server.url();
    let args = [
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(&url),
        OsStr::new("--script"),
        script.as_os_str(),
        OsStr::new("--state-dir"),
        state.as_os_str(),
    ];
    let (code, out, err) = run(&binary, &args).await?;
    let asked = server.requests().len();
    server.shutdown().await?;
    std::fs::remove_dir_all(&folder).ok();
    assert_eq!(code, Some(0), "tongs run: stderr {err:?}");
    assert_eq!(out.lines().count(), 1, "one outcome line: {out:?}");
    assert!(
        out.trim_end().ends_with(" stop"),
        "the turn ended `stop`: {out:?}"
    );
    assert!(asked >= 1, "the fake server was asked");
    Ok(())
}

/// Runs one `grep` call through `binary` in `work` and returns the tool message sent back to `FakeServer`.
async fn smoke_grep(binary: &Path, work: &Path, state: &Path, pattern: &str) -> Res<String> {
    let server = FakeServer::start([
        Reply::tool_call(ToolCallReply::new(
            "g1",
            "grep",
            json!({ "pattern": pattern }).to_string(),
        )),
        Reply::text("done"),
    ])
    .await?;
    let url = server.url();
    let state_text = state.display().to_string();
    let args = [
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(&url),
        OsStr::new("--state-dir"),
        OsStr::new(&state_text),
        OsStr::new("--mode"),
        OsStr::new("plan"),
        OsStr::new("search"),
    ];
    let (code, _out, err) = run_in(binary, Some(work), &args).await?;
    let chats: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|req| req.path.ends_with("/chat/completions"))
        .collect();
    server.shutdown().await?;
    assert_eq!(code, Some(0), "smoke grep `{pattern}` stderr: {err}");
    assert!(
        chats.len() >= 2,
        "smoke grep `{pattern}` expected follow-up request with tool result, got {}",
        chats.len()
    );
    let body: Value = serde_json::from_str(&chats[1].body)?;
    let tool = body["messages"]
        .as_array()
        .ok_or("missing messages array")?
        .iter()
        .find(|message| message["role"] == "tool")
        .ok_or("missing tool message")?;
    Ok(tool["content"]
        .as_str()
        .ok_or("tool content is not a string")?
        .to_owned())
}

#[tokio::test]
#[ignore = "release smoke: set TONGS_SMOKE_BIN (tools/release/package.sh and the release CI job do)"]
async fn the_packed_binary_keeps_b1_unicode_classes_and_fails_dropped_classes_by_name() -> Res<()> {
    let binary = PathBuf::from(required("TONGS_SMOKE_BIN")?);
    let root = std::env::temp_dir().join(format!("tongs-smoke-regex-{}", std::process::id()));
    let work = root.join("work");
    std::fs::create_dir_all(&work)?;
    std::fs::write(
        work.join("sample.txt"),
        "alpha_7 beta\n12 34\nFooBar\ncafé 99\n한글 text\n",
    )?;

    let res: Res<()> = async {
        for (idx, (pattern, expected)) in [
            (r"^\w+_\d\b", "sample.txt:1: alpha_7 beta"),
            (r"^\d+\s\d+$", "sample.txt:2: 12 34"),
            (r"(?i)^foobar$", "sample.txt:3: FooBar"),
            (r"^\p{L}+\s99$", "sample.txt:4: café 99"),
            (r"\p{Hangul}+ text", "sample.txt:5: 한글 text"),
        ]
        .into_iter()
        .enumerate()
        {
            let got = smoke_grep(&binary, &work, &root.join(format!("kept-{idx}")), pattern).await?;
            assert!(
                got.contains(expected),
                "release binary must keep `{pattern}` matching `{expected}`:\n{got}"
            );
        }

        for (idx, pattern) in [
            r"\p{Age:15.0}",
            r"\p{Emoji}",
            r"\p{Grapheme_Cluster_Break:Extend}",
        ]
        .into_iter()
        .enumerate()
        {
            let got =
                smoke_grep(&binary, &work, &root.join(format!("drop-{idx}")), pattern).await?;
            assert!(
                got.starts_with("bad_pattern:"),
                "release binary must fail dropped class `{pattern}` by name as `bad_pattern`:\n{got}"
            );
            assert!(
                !got.contains("no matches"),
                "release binary must not silently return `no matches` for `{pattern}`:\n{got}"
            );
        }
        Ok(())
    }
    .await;

    std::fs::remove_dir_all(&root).ok();
    res
}
