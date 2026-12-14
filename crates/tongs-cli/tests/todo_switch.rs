#![cfg(test)]
#![cfg(unix)]

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use common::{DEADLINE, Res, Setup, Tmp, tongs_with};
use tongs_fake::{FakeServer, Reply};

const OFF: &str = r#"{"todo": "off"}"#;

const ON: &str = "{}";

const WORK: &str = "<work>";

fn generalised(body: &str, lead: &str, stop: impl Fn(char) -> bool, mark: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(at) = rest.find(lead) {
        let (head, tail) = rest.split_at(at + lead.len());
        out.push_str(head);
        let word: String = tail.chars().take_while(|c| !stop(*c)).collect();
        rest = &tail[word.len()..];
        out.push_str(if word.is_empty() { "" } else { mark });
    }
    out.push_str(rest);
    out
}

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("golden")
        .join("tools")
        .join("01.request.json")
}

#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place this test reads the environment"
)]
fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

async fn first_request(config: &str) -> Res<String> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    fs::write(work.join("a.txt"), "alpha\n")?;
    let file = tmp.path().join("tongs.json");
    fs::write(&file, config)?;
    let server = FakeServer::start(vec![Reply::text("done.")]).await?;
    let words = [
        "run",
        "--endpoint",
        &server.url(),
        "--state-dir",
        &tmp.path().join("state").display().to_string(),
        "--config",
        &file.display().to_string(),
        "look around",
    ];
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    let ran = tongs_with(
        DEADLINE,
        &args,
        &[],
        Setup {
            dir: Some(&work),
            stdin: None,
        },
    )
    .await?;
    assert_eq!(ran.code, Some(0), "the run ends well: {}", ran.stderr);
    let body = server
        .requests()
        .into_iter()
        .find(|request| request.path.ends_with("/chat/completions"))
        .map(|request| request.body)
        .ok_or("no chat request")?;
    let real = fs::canonicalize(&work)?;
    let body = body
        .replace(&real.display().to_string(), WORK)
        .replace(&work.display().to_string(), WORK);
    let body = generalised(&body, "the system is ", |c| c == ';', "<system>");
    Ok(generalised(
        &body,
        "today is ",
        |c| !c.is_ascii_digit() && c != '-',
        "<date>",
    ))
}

fn tools_span(body: &str) -> Res<(usize, usize)> {
    let start = body
        .find(r#""tools":["#)
        .map(|at| at + r#""tools":"#.len())
        .ok_or("the body has no tools array")?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (at, byte) in body.bytes().enumerate().skip(start) {
        match (in_string, byte) {
            (true, b'"') if !escaped => in_string = false,
            (true, b'\\') if !escaped => escaped = true,
            (true, _) => escaped = false,
            (false, b'"') => in_string = true,
            (false, b'[') => depth += 1,
            (false, b']') => {
                depth -= 1;
                if depth == 0 {
                    return Ok((start, at + 1));
                }
            }
            (false, _) => {}
        }
    }
    Err("the tools array does not end".into())
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_tool_off_the_request_is_the_one_the_build_before_the_tool_sent() -> Res<()> {
    let body = first_request(OFF).await?;
    let path = golden_path();
    if flag("TONGS_RECORD") {
        assert!(
            !flag("CI"),
            "record_in_ci: TONGS_RECORD=1 and CI are both set — re-record on a machine of your own, where CI is not set"
        );
        fs::create_dir_all(path.parent().ok_or("the golden's folder")?)?;
        fs::write(&path, &body)?;
        return Ok(());
    }
    let golden = fs::read_to_string(&path).map_err(|error| {
        format!(
            "{} cannot be read ({error}): it is recorded with TONGS_RECORD=1 on a build that has no todo tool",
            path.display()
        )
    })?;
    assert_eq!(
        body, golden,
        "todo: off leaves every byte of the request as the build before the tool sent it"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_tool_on_the_request_is_the_golden_and_the_definition_and_nothing_else() -> Res<()>
{
    let golden = fs::read_to_string(golden_path()).map_err(|error| {
        format!(
            "{} cannot be read ({error}): it is recorded with TONGS_RECORD=1 on a build that has no todo tool",
            golden_path().display()
        )
    })?;
    let body = first_request(ON).await?;
    let (off_start, off_end) = tools_span(&golden)?;
    let (on_start, on_end) = tools_span(&body)?;
    assert_eq!(
        (&golden[..off_start], &golden[off_end..]),
        (&body[..on_start], &body[on_end..]),
        "the tool changes no byte outside the tools array"
    );
    let (off, on) = (&golden[off_start..off_end], &body[on_start..on_end]);
    let definition = on
        .strip_prefix(off.strip_suffix(']').ok_or("the array ends")?)
        .and_then(|rest| rest.strip_prefix(','))
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or(
            "the tools with todo are the tools without it, then a comma, the definition and the bracket",
        )?;
    let bytes = definition.len();
    let parsed: serde_json::Value = serde_json::from_str(definition)?;
    assert_eq!(
        parsed["type"], "function",
        "a tool definition is a function: {definition}"
    );
    assert_eq!(
        parsed["function"]["name"], "todo",
        "the one tool added is todo: {definition}"
    );
    println!(
        "todo definition on the wire: {bytes} bytes, about {} tokens at four bytes a token; {definition}",
        bytes.div_ceil(4)
    );
    // PIN(2026-12-13): the definition's bytes as the wire sends it, measured by this test when the tool was added. The
    // description is bounded in words (`tools_suite`'s todo tests) and the schema is the tool's; a byte more is seen here.
    assert_eq!(
        bytes, TODO_DEFINITION_BYTES,
        "the definition's bytes, the comma before it and the bracket after it not counted"
    );
    Ok(())
}

// PIN(2026-12-13): measured by the test above when the tool was added, the same 723 `tools_suite`'s
const TODO_DEFINITION_BYTES: usize = 723;
