#![cfg(any(target_os = "linux", target_os = "macos"))]
//! What a command of the model can learn of the environment `tongs` was started with, through the real binary against
//! the fake server (SECURITY.md, "The environment"). The model's `shell` command gets a cleared environment, but its
//! parent is `tongs`, and a process of the same user can read its parent's own environment through the operating
//! system: `/proc/PID/environ` on Linux, `sysctl(KERN_PROCARGS2)` (what `ps eww` shows) on macOS. So `tongs` starts
//! itself a second time with a small environment and keeps the rest in memory (`launch`).
//!
//! The commands the fake model sends are this file's own, run in a temporary work folder with `--sandbox off` (a `ps` of
//! another process is refused by the macOS profile, and the point here is the environment, not the sandbox).

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::fs;
use std::process::Stdio;

use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::timeout;
use tongs_fake::{Answer, FakeServer, Profile, Reply, ToolCallReply};

use common::{DEADLINE, Res, Tmp};

/// The exit code of a refused setting, `sysexits.h`'s `EX_CONFIG`.
const CONFIG: i32 = 78;
/// The exit code of a failure inside, `EX_SOFTWARE`.
const INTERNAL: i32 = 70;

/// What a run of the binary left behind.
struct Run {
    /// The exit code.
    code: Option<i32>,
    /// The standard error.
    stderr: String,
    /// The process id the binary was started as.
    pid: u32,
}

/// A work folder and a state directory in a temporary folder.
struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        Ok(Self { tmp })
    }

    /// `tongs run --mode all --sandbox off FLAGS PROMPT` against `url`, with `vars` added to its environment.
    async fn run(&self, url: &str, flags: &[&str], vars: &[(&str, &str)]) -> Res<Run> {
        let state = self.tmp.path().join("state");
        let mut command = Command::new(env!("CARGO_BIN_EXE_tongs"));
        command
            .args(["run", "--endpoint", url, "--state-dir"])
            .arg(&state)
            .args(["--mode", "all", "--sandbox", "off"])
            .args(flags)
            .arg("probe")
            .env_remove("HOME")
            .env_remove("TONGS_ENDPOINT")
            .env_remove("TONGS_CONFIG")
            .envs(vars.iter().copied())
            .current_dir(self.tmp.path().join("work"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = command.spawn()?;
        let pid = child.id().ok_or("the child has no pid")?;
        let out = timeout(DEADLINE, child.wait_with_output())
            .await
            .map_err(|_| "tongs ran past its deadline: it was killed")??;
        Ok(Run {
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            pid,
        })
    }
}

/// A fake server that answers `command` as a `shell` call and then says `done`, and refuses a request that does not
/// carry `Authorization: Bearer <key>` when a key is given.
async fn fake(command: &str, key: Option<&str>) -> Res<FakeServer> {
    let arguments = json!({"command": command, "timeout_s": 30}).to_string();
    let replies = vec![
        Reply::Answer(Answer::text("").with_call(ToolCallReply::new("c1", "shell", arguments))),
        Reply::text("done"),
    ];
    let mut builder = FakeServer::builder(Profile::Slot).replies(replies);
    if let Some(key) = key {
        builder = builder.requires_key(key);
    }
    Ok(builder.start().await?)
}

/// What the model read as the result of its call: the last `tool` message of the second chat request.
fn tool_result(server: &FakeServer) -> Res<String> {
    let chats: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect();
    let body: Value = serde_json::from_str(&chats.get(1).ok_or("no second request")?.body)?;
    let last = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or("no messages")?
        .iter()
        .rev()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        .ok_or("no tool message")?;
    Ok(last
        .get("content")
        .and_then(Value::as_str)
        .ok_or("no content")?
        .to_owned())
}

/// The value of the line `name=` in `text`, or none.
fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        line.strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
    })
}

/// What the command reads of its parent: the pid, its parent's pid, and the environment as the system shows it (Linux:
/// `/proc/PID/environ`; macOS: `ps eww`), the owner of its `environ` file, its name and the descriptors it has
/// open beyond the standard streams.
const PROBE: &str = r#"echo "ppid=$PPID"
if [ -r /proc/$PPID/status ]; then
  echo "grandparent=$(sed -n 's/^PPid:[[:space:]]*//p' /proc/$PPID/status)"
  echo "comm=$(cat /proc/$PPID/comm)"
  echo "owner=$(stat -c %u /proc/$PPID/environ)"
  echo "uid=$(id -u)"
  echo "--environ"
  cat /proc/$PPID/environ 2>&1 | tr '\000' '\n'
else
  echo "grandparent=$(ps -o ppid= -p $PPID | tr -d ' ')"
  echo "--environ"
  ps eww -p $PPID 2>&1
fi
echo "--fds"
for n in 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19; do [ -e /dev/fd/$n ] && echo "open-fd=$n"; done
echo "--end""#;

#[tokio::test]
async fn a_command_of_the_model_cannot_read_the_key_or_any_variable_tongs_was_started_with()
-> Res<()> {
    let rig = Rig::new()?;
    let (key, canary) = (
        format!("sk-probe-key-{}", std::process::id()),
        format!("canary-probe-value-{}", std::process::id()),
    );
    // The server refuses a request without the key, so a run that ends well is the proof that the key still works.
    let server = fake(PROBE, Some(&key)).await?;
    let ran = rig
        .run(
            &server.url(),
            &["--key-env", "TONGS_PROBE_KEY"],
            &[("TONGS_PROBE_KEY", &key), ("TONGS_PROBE_CANARY", &canary)],
        )
        .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "the key still reaches the server (it answers 401 without it): {}",
        ran.stderr
    );
    let seen = tool_result(&server)?;
    assert!(
        seen.contains("--end"),
        "the probe ran to its end, so what it printed is the whole of what it read: {seen}"
    );
    for (what, value) in [
        ("the key", &key),
        ("a variable of the launching shell", &canary),
    ] {
        assert!(
            !seen.contains(value.as_str()),
            "{what} is not readable from the process the command's parent is: {seen}"
        );
    }
    let environ = seen
        .split_once("--environ")
        .and_then(|(_, rest)| rest.split_once("--fds"))
        .map(|(environ, _)| environ)
        .ok_or("the probe's environment section")?;
    // The read must have been tried on something real: either the system showed the environment, and it holds the marker
    // of the second start and nothing else of ours, or (Linux, a user who is not root) it refused to show it.
    let shown = environ.contains("TONGS_LAUNCH=");
    let refused =
        environ.contains("Permission denied") || environ.contains("Operation not permitted");
    if cfg!(target_os = "linux") {
        assert!(
            shown || refused,
            "the read either shows the small environment or is refused, and was neither: {environ}"
        );
        // A process that is not dumpable keeps the same user out of its /proc files, whose owner becomes root. Root itself
        // may get past that (it does on the machine this was written on even without CAP_SYS_PTRACE), so only a user who
        // is not root is held to being refused.
        if field(&seen, "uid") != Some("0") {
            assert!(
                refused && !shown,
                "a user who is not root cannot read it, because the process gave up its dump rights: {seen}"
            );
            assert_eq!(
                field(&seen, "owner"),
                Some("0"),
                "and its environ file belongs to root, which is what not being dumpable looks like: {seen}"
            );
        }
        assert_eq!(
            field(&seen, "comm"),
            Some("tongs"),
            "the second start keeps the program's name, for `pgrep tongs`: {seen}"
        );
    } else {
        assert!(
            shown,
            "`ps eww` showed the second start's environment (the control for the canary being absent): {environ}"
        );
    }
    // exec, not spawn: the command's parent is the process the test started, whose own parent is this test.
    assert_eq!(
        field(&seen, "ppid"),
        Some(ran.pid.to_string().as_str()),
        "the shell's parent is the pid the binary was started as, so no launcher process stands between: {seen}"
    );
    assert_eq!(
        field(&seen, "grandparent"),
        Some(std::process::id().to_string().as_str()),
        "and that process's parent is the one that started it: {seen}"
    );
    let fds = seen.split_once("--fds").map_or("", |(_, rest)| rest);
    assert!(
        !fds.contains("open-fd="),
        "the descriptor the environment came on is closed before a command is started: {fds}"
    );
    Ok(())
}

#[tokio::test]
async fn a_variable_named_by_shell_env_still_reaches_the_command_through_the_second_start()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake(
        r#"echo "named=[$TONGS_PROBE_NAMED] withheld=[$TONGS_PROBE_WITHHELD]""#,
        None,
    )
    .await?;
    let ran = rig
        .run(
            &server.url(),
            &["--shell-env", "TONGS_PROBE_NAMED"],
            &[
                ("TONGS_PROBE_NAMED", "named-value"),
                ("TONGS_PROBE_WITHHELD", "withheld-value"),
            ],
        )
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let seen = tool_result(&server)?;
    assert!(
        seen.contains("named=[named-value] withheld=[]"),
        "the documented contract is unchanged: the named variable is there and the other is not: {seen}"
    );
    Ok(())
}

#[tokio::test]
async fn a_launch_variable_that_somebody_set_is_refused_by_name_and_nothing_is_read_from_it()
-> Res<()> {
    let rig = Rig::new()?;
    let server = fake("true", None).await?;
    for (value, code, name) in [
        ("banana", CONFIG, "launch_marker_bad"),
        ("0", CONFIG, "launch_marker_bad"),
        ("9", INTERNAL, "launch_receive_failed"),
    ] {
        let ran = rig
            .run(&server.url(), &[], &[("TONGS_LAUNCH", value)])
            .await?;
        assert_eq!(
            ran.code,
            Some(code),
            "TONGS_LAUNCH={value} is refused with its exit: {}",
            ran.stderr
        );
        assert!(
            ran.stderr.starts_with(&format!("tongs: {name}: "))
                && ran.stderr.contains("TONGS_LAUNCH")
                && ran.stderr.contains("unset"),
            "TONGS_LAUNCH={value} is refused as {name}, and the line says what to do: {}",
            ran.stderr
        );
    }
    assert!(
        server.requests().is_empty(),
        "a refused start sends nothing to the engine"
    );
    Ok(())
}

#[tokio::test]
async fn a_large_environment_is_handed_over_whole_on_both_systems() -> Res<()> {
    let rig = Rig::new()?;
    let server = fake(r#"echo "len=${#TONGS_PROBE_LAST}""#, None).await?;
    let big = "x".repeat(100_000);
    let ran = rig
        .run(
            &server.url(),
            &["--shell-env", "TONGS_PROBE_LAST"],
            &[
                ("TONGS_PROBE_A", &big),
                ("TONGS_PROBE_B", &big),
                ("TONGS_PROBE_C", &big),
                ("TONGS_PROBE_LAST", &big),
            ],
        )
        .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        tool_result(&server)?.contains("len=100000"),
        "400,000 bytes of environment, over what a pipe takes (65,536 on macOS, and the default on Linux), arrive whole"
    );
    Ok(())
}
