#![cfg(any(target_os = "linux", target_os = "macos"))]

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::fs;
use std::future::Future;
use std::os::fd::AsRawFd;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::timeout;
use tongs_fake::{Answer, FakeServer, Profile, Reply, ToolCallReply};

use common::{DEADLINE, Res, Tmp};

// WHY: macOS marks a new pipe or socket close-on-exec in a second call, so a child another thread forks between holds
// it and `tongs` passes it on (the 2026-12-16 CI run: pipes 42 and 43 in a command); one test at a time leaves none.
fn alone<T: Future<Output = Res<()>>>(test: T) -> Res<()> {
    static ONE: Mutex<()> = Mutex::new(());
    let _held = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(test)
}

const CONFIG: i32 = 78;
const INTERNAL: i32 = 70;

struct Run {
    code: Option<i32>,
    stderr: String,
    pid: u32,
}

struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        Ok(Self { tmp })
    }

    async fn run(&self, url: &str, flags: &[&str], vars: &[(&str, &str)]) -> Res<Run> {
        let state = self.tmp.path().join("state");
        let mut command = Command::new(common::binary());
        command
            .args(["run", "--endpoint", url, "--state-dir"])
            .arg(&state)
            .args(["--mode", "all", "--sandbox", "off"])
            .args(flags)
            .arg("probe")
            .env_remove("HOME")
            .env_remove("TONGS_ENDPOINT")
            .env_remove("TONGS_CONFIG")
            .env("TONGS_ASK_BUDGET", "off")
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

fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        line.strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
    })
}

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
fi"#;

const FDS: &str = r#"echo "--fds"
n=3
while [ "$n" -le 63 ]; do
  if [ -e "/dev/fd/$n" ]; then
    if [ -S "/dev/fd/$n" ]; then kind=socket
    elif [ -p "/dev/fd/$n" ]; then kind=pipe
    elif [ -d "/dev/fd/$n" ]; then kind=directory
    elif [ -c "/dev/fd/$n" ]; then kind=device
    elif [ -f "/dev/fd/$n" ]; then kind=file
    else kind=other; fi
    echo "open-fd=$n kind=$kind target=$(readlink "/dev/fd/$n" 2>/dev/null)"
  fi
  n=$((n + 1))
done"#;

const HANDOVER: &str = r#"echo "--handover"
if [ -d /proc/self/fd ]; then
  for f in /proc/self/fd/*; do
    case "$(readlink "$f" 2>/dev/null)" in
      "/memfd:tongs"*) echo "handover-fd=${f##*/}" ;;
    esac
  done
else
  n=$(ps eww -p $PPID 2>/dev/null | tr ' ' '\n' | sed -n 's/^TONGS_LAUNCH=//p' | head -n 1)
  echo "handover-marker=$n"
  if [ -n "$n" ] && [ -e "/dev/fd/$n" ]; then echo "handover-fd=$n"; fi
fi
echo "--end""#;

fn section<'a>(text: &'a str, from: &str, to: &str) -> Option<&'a str> {
    text.split_once(from)?
        .1
        .split_once(to)
        .map(|(inside, _)| inside)
}

fn descriptor_key(line: &str) -> String {
    line.split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

fn descriptors(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| line.starts_with("open-fd="))
        .collect()
}

async fn handed_to_every_child() -> Res<String> {
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg(FDS)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let out = timeout(DEADLINE, child.wait_with_output())
        .await
        .map_err(|_| "the control shell ran past its deadline: it was killed")??;
    Ok(String::from_utf8(out.stdout)?)
}

#[test]
fn a_command_of_the_model_cannot_read_the_key_or_any_variable_tongs_was_started_with() -> Res<()> {
    alone(async {
        let rig = Rig::new()?;
        let (key, canary) = (
            format!("sk-probe-key-{}", std::process::id()),
            format!("canary-probe-value-{}", std::process::id()),
        );
        let probe = format!("{PROBE}\n{FDS}\n{HANDOVER}");
        let server = fake(&probe, Some(&key)).await?;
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
        let shown = environ.contains("TONGS_LAUNCH=");
        let refused =
            environ.contains("Permission denied") || environ.contains("Operation not permitted");
        if cfg!(target_os = "linux") {
            assert!(
                shown || refused,
                "the read either shows the small environment or is refused, and was neither: {environ}"
            );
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
        let handover =
            section(&seen, "--handover", "--end").ok_or("the probe's hand-over section")?;
        if cfg!(target_os = "macos") {
            assert!(
                field(handover, "handover-marker")
                    .is_some_and(|number| number.parse::<u32>().is_ok()),
                "the second start's marker names the descriptor the environment came on, so it can be looked for: {seen}"
            );
        }
        assert!(
            !handover.contains("handover-fd="),
            "the descriptor the environment came on is closed before a command is started: {seen}"
        );
        let control = handed_to_every_child().await?;
        let known: Vec<String> = descriptors(&control)
            .into_iter()
            .map(descriptor_key)
            .collect();
        let extra: Vec<&str> = section(&seen, "--fds", "--handover")
            .map(descriptors)
            .ok_or("the probe's descriptor section")?
            .into_iter()
            .filter(|line| !known.contains(&descriptor_key(line)))
            .collect();
        assert!(
            extra.is_empty(),
            "a command is started with no descriptor of the program's own: {extra:?} (a plain shell of this test has {known:?})"
        );
        Ok(())
    })
}

#[test]
fn a_variable_named_by_shell_env_still_reaches_the_command_through_the_second_start() -> Res<()> {
    alone(async {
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
    })
}

#[test]
fn a_toolchain_folder_reaches_the_command_unasked_and_an_address_beside_it_does_not() -> Res<()> {
    alone(async {
        let rig = Rig::new()?;
        let server = fake(r#"echo "gopath=[$GOPATH] goproxy=[$GOPROXY]""#, None).await?;
        let ran = rig
            .run(
                &server.url(),
                &[],
                &[
                    ("GOPATH", "/probe/go"),
                    ("GOPROXY", "https://user:secret@proxy.example"),
                ],
            )
            .await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
        let seen = tool_result(&server)?;
        assert!(
            seen.contains("gopath=[/probe/go] goproxy=[]"),
            "the command finds the modules where the person's own shell does, and gets no address: {seen}"
        );
        Ok(())
    })
}

// WHY: no process can hold this number; a small one may be open in the child, handed down by what started the tests.
const NEVER_OPEN: &str = "2147483647";

#[test]
fn a_launch_variable_that_somebody_set_is_refused_by_name_and_nothing_is_read_from_it() -> Res<()> {
    alone(async {
        let rig = Rig::new()?;
        let server = fake("true", None).await?;
        for (value, code, name) in [
            ("banana", CONFIG, "launch_marker_bad"),
            ("0", CONFIG, "launch_marker_bad"),
            (NEVER_OPEN, INTERNAL, "launch_receive_failed"),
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
    })
}

#[test]
fn a_large_environment_is_handed_over_whole_on_both_systems() -> Res<()> {
    alone(async {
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
    })
}

fn inherited_probe(number: i32) -> String {
    format!(
        "for n in 2 {number}; do [ -e /dev/fd/$n ] && echo \"$n open\" || echo \"$n closed\"; done"
    )
}

#[test]
fn a_descriptor_tongs_was_started_with_reaches_no_command_hook_or_mcp_server() -> Res<()> {
    alone(async {
        let rig = Rig::new()?;
        let null = fs::File::open("/dev/null")?;
        let held = rustix::io::fcntl_dupfd_cloexec(&null, 200)?;
        rustix::io::fcntl_setfd(&held, rustix::io::FdFlags::empty())?;
        let number = held.as_raw_fd();
        let probe = inherited_probe(number);
        let control = Command::new("/bin/sh")
            .args(["-c", &probe])
            .stdin(Stdio::null())
            .output()
            .await?;
        assert_eq!(
            String::from_utf8_lossy(&control.stdout),
            format!("2 open\n{number} open\n"),
            "a plain child of this test gets the descriptor, so tongs is started with it"
        );
        let hook = rig.tmp.path().join("hook.txt");
        let mcp = rig.tmp.path().join("mcp.txt");
        let config = rig.tmp.path().join("config.json");
        fs::write(
            &config,
            json!({
                "hooks": {"session_start": [{"name": "probe", "command":
                    ["/bin/sh", "-c", format!("{probe} > '{}'", hook.display())]}]},
                "mcpServers": {"probe": {"command": "/bin/sh", "args":
                    ["-c", format!("{probe} > '{}'", mcp.display())]}},
            })
            .to_string(),
        )?;
        let server = fake(&probe, None).await?;
        let config = config.display().to_string();
        let ran = rig.run(&server.url(), &["--config", &config], &[]).await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
        let wanted = format!("2 open\n{number} closed\n");
        assert!(
            tool_result(&server)?.contains(&wanted),
            "the model's command has its standard streams and not the descriptor: {}",
            tool_result(&server)?
        );
        assert_eq!(
            fs::read_to_string(&hook)?,
            wanted,
            "nor has a hook: {}",
            ran.stderr
        );
        assert_eq!(
            fs::read_to_string(&mcp)?,
            wanted,
            "nor has an MCP server: {}",
            ran.stderr
        );
        Ok(())
    })
}
