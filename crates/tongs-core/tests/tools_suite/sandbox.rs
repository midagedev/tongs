//! The sandbox of `shell` (design "The sandbox", R1): what a command the model runs may write, on a real `sh` and the
//! real operating system. Every command here is a literal in this file.
//!
//! Each clause is a pair: the command succeeds with `Sandbox::Off` and is refused with the sandbox on, so a test that
//! passes with the confinement taken out is a test that proves nothing, and the round's FAIL-first run takes it out.
//!
//! A machine that cannot enforce prints `SKIP <test>: <named reason>` (run with `--nocapture` to read it) and the test
//! returns; `ci_machines_enforce` fails on any machine that sets `CI` and cannot, so a runner that lost its sandbox is
//! red, never green by skipping.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::support::{TEST_GRACE, TEST_PATH, TempDir, cx_with};
use nix::sys::signal::kill;
use nix::unistd::Pid;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    Confine, Ended, Engine, ExecError, ExecRequest, Executor, Kept, LocalExecutor, Probe,
    Protected, Said, Sandbox, SandboxChoice, SandboxError, SandboxState, ShellConfig, ShellEnv,
    ShellReport, ShellTool, Tool, ToolCx, ToolError, Unavailable,
};
use tongs_core::workfolder::{Access, WorkFolder};

/// The refusal phrases a failed command prints (the first is macOS's and Landlock's `EPERM` in some paths, the second
/// is Landlock's `EACCES`).
const DENIED: [&str; 2] = ["Operation not permitted", "Permission denied"];

/// What the hint says for the work-folder level: the one text, read from the type.
fn hint() -> &'static str {
    Sandbox::WorkFolder
        .hint()
        .expect("the work-folder level has a hint")
}

/// A base folder with three folders in it: `work` (the work folder), `outside` (a folder the command may read and not
/// write) and `tmp` (the session's temp folder).
struct Rig {
    base: TempDir,
    cx: ToolCx,
    tool: ShellTool,
}

impl Rig {
    /// A rig under `state` made from the session temp folder.
    fn with(test: &str, state: impl FnOnce(PathBuf) -> SandboxState) -> Self {
        Self::placed(test, |_| Vec::new(), |temp, _| state(temp))
    }

    /// A rig whose work folder holds the places of tongs's own that `places` names in it (the chat's config file, its
    /// state directory), as a chat places them, under `state`, which is given the session temp folder and those places.
    fn placed(
        test: &str,
        places: impl FnOnce(&Path) -> Vec<Kept>,
        state: impl FnOnce(PathBuf, &[Kept]) -> SandboxState,
    ) -> Self {
        let base = TempDir::new(test);
        let work = base.dir("work");
        base.dir("outside");
        let temp = base.dir("tmp");
        let kept = places(&work);
        let cx = cx_over(&work, state(temp, &kept));
        Self {
            base,
            cx,
            tool: ShellTool::for_model().expect("the built-in spec is valid"),
        }
    }

    /// A rig confined to the work folder by this machine, or `None` after printing why not (the test then returns).
    fn confined(test: &str) -> Option<Self> {
        Self::confined_holding(test, |_| Vec::new())
    }

    /// [`Self::confined`] on a work folder that holds the places of tongs's own `places` names in it.
    fn confined_holding(test: &str, places: impl FnOnce(&Path) -> Vec<Kept>) -> Option<Self> {
        let probe = Probe::detect();
        if let Err(why) = probe.answer() {
            println!("SKIP {test}: {why}");
            return None;
        }
        Some(Self::placed(test, places, |temp, kept| {
            SandboxState::resolve(
                SandboxChoice::Named(Sandbox::WorkFolder),
                &probe,
                Some(temp),
                kept,
            )
        }))
    }

    /// The same folders and no sandbox: the control of a FAIL-first pair.
    fn unconfined(test: &str) -> Self {
        Self::placed(
            test,
            |_| Vec::new(),
            |temp, _| {
                SandboxState::resolve(
                    SandboxChoice::Named(Sandbox::Off),
                    &Probe::detect(),
                    Some(temp),
                    &[],
                )
            },
        )
    }

    /// [`Self::unconfined`] on a work folder that holds the places of tongs's own `places` names in it.
    #[cfg(target_os = "macos")]
    fn unconfined_holding(test: &str, places: impl FnOnce(&Path) -> Vec<Kept>) -> Self {
        Self::placed(test, places, |temp, _| {
            SandboxState::resolve(
                SandboxChoice::Named(Sandbox::Off),
                &Probe::detect(),
                Some(temp),
                &[],
            )
        })
    }

    fn work(&self) -> PathBuf {
        self.base.join("work")
    }

    fn outside(&self) -> PathBuf {
        self.base.join("outside")
    }

    fn temp(&self) -> PathBuf {
        self.base.join("tmp")
    }

    /// A context over this rig's work folder under another state.
    fn cx_under(&self, state: SandboxState) -> ToolCx {
        cx_over(&self.work(), state)
    }

    async fn run(&self, command: &str) -> ShellReport {
        self.run_in(&self.cx, command).await
    }

    async fn run_in(&self, cx: &ToolCx, command: &str) -> ShellReport {
        let args = json!({"command": command}).to_string();
        let plan = self.tool.plan(&args, cx).expect("the call plans");
        let cancel = CancellationToken::new();
        tokio::time::timeout(
            Duration::from_secs(30),
            self.tool.execute(&plan, cx, &cancel),
        )
        .await
        .expect("the command was ended within 30 s")
        .expect("the command ran")
    }
}

fn cx_over(work: &Path, sandbox: SandboxState) -> ToolCx {
    let config = ShellConfig {
        env: ShellEnv::new([("PATH", TEST_PATH)]),
        sandbox,
        ..ShellConfig::default()
    };
    cx_with(&[work], config)
}

/// `path` as one word of `sh`.
fn word(path: &Path) -> String {
    let text = path.to_str().expect("a UTF-8 test path");
    assert!(!text.contains('\''), "test paths hold no quote: {text}");
    format!("'{text}'")
}

fn exit_code(report: &ShellReport) -> i32 {
    match report.ended {
        Ended::Exited { code } => code,
        other @ (Ended::Signaled { .. } | Ended::TimedOut | Ended::Cancelled) => {
            panic!("the command was expected to exit, it ended as {other:?}")
        }
    }
}

/// The output names a refusal by one of the phrases the hint is keyed on.
fn says_denied(report: &ShellReport) -> bool {
    let text = report.output_text();
    DENIED.iter().any(|phrase| text.contains(phrase))
}

/// Polls for `path` to exist for up to `seconds`.
async fn appears(path: &Path, seconds: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

// ---- what this machine enforces ----------------------------------------------------------------------------------

#[test]
fn this_machine_reports_what_it_enforces() {
    let probe = Probe::detect();
    println!("sandbox probe: {probe:?}");
    match probe.answer() {
        Ok(Engine::Landlock { abi }) => {
            println!("sandbox probe: landlock ABI {abi}");
            assert!(
                *abi >= 3,
                "the probe takes only ABI 3 or later, it said {abi}"
            );
        }
        Ok(Engine::Seatbelt) => println!("sandbox probe: seatbelt (sandbox-exec)"),
        Err(why) => println!("sandbox probe: unavailable: {why}"),
    }
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "R18: whether this run is a CI run is the one fact the test reads from the environment; a runner that lost its sandbox must be red, not a skip"
)]
fn ci_machines_enforce() {
    if std::env::var_os("CI").is_none() {
        return;
    }
    let probe = Probe::detect();
    assert!(
        probe.answer().is_ok(),
        "a CI runner must enforce the sandbox or every confinement test below skips: {probe:?}"
    );
}

// ---- writes ------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_write_inside_the_work_folder_works_and_one_outside_is_refused() {
    let Some(rig) = Rig::confined("sandbox_write") else {
        return;
    };
    let inside = rig.run("echo in > inside.txt && cat inside.txt").await;
    assert_eq!(exit_code(&inside), 0, "{}", inside.render());
    assert_eq!(
        fs::read_to_string(rig.work().join("inside.txt"))
            .ok()
            .as_deref(),
        Some("in\n")
    );

    let target = rig.outside().join("new.txt");
    let outside = rig.run(&format!("echo out > {}", word(&target))).await;
    assert_ne!(exit_code(&outside), 0, "{}", outside.render());
    assert!(says_denied(&outside), "{}", outside.render());
    assert!(!target.exists(), "the refused write made no file");
}

#[tokio::test]
async fn the_control_without_the_sandbox_writes_outside() {
    let rig = Rig::unconfined("sandbox_write_control");
    let target = rig.outside().join("new.txt");
    let outside = rig.run(&format!("echo out > {}", word(&target))).await;
    assert_eq!(exit_code(&outside), 0, "{}", outside.render());
    assert!(target.exists(), "with the sandbox off the write lands");
}

#[tokio::test]
async fn the_session_temp_folder_is_writable_and_is_tmpdir() {
    let Some(rig) = Rig::confined("sandbox_tmpdir") else {
        return;
    };
    let temp = rig.temp();
    let report = rig
        .run(r#"echo "$TMPDIR" && echo t > "$TMPDIR/made.txt" && cat "$TMPDIR/made.txt""#)
        .await;
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    assert_eq!(
        report.output_text(),
        format!("{}\nt\n", temp.display()),
        "TMPDIR is the session folder, and a write in it works"
    );
    assert_eq!(
        fs::read_to_string(temp.join("made.txt")).ok().as_deref(),
        Some("t\n")
    );
}

#[tokio::test]
async fn the_shared_system_temp_folder_is_not_writable() {
    let Some(rig) = Rig::confined("sandbox_slash_tmp") else {
        return;
    };
    let target = PathBuf::from(format!("/tmp/tongs-sandbox-test-{}", std::process::id()));
    fs::remove_file(&target).ok();
    let report = rig.run(&format!("echo x > {}", word(&target))).await;
    let made = target.exists();
    fs::remove_file(&target).ok();
    assert_ne!(exit_code(&report), 0, "{}", report.render());
    assert!(!made, "the write to /tmp made a file");
}

#[tokio::test]
async fn truncating_an_outside_file_is_refused() {
    let Some(rig) = Rig::confined("sandbox_truncate") else {
        return;
    };
    let victim = rig.base.file("outside/victim.txt", "keep me\n");
    let by_redirect = rig.run(&format!(": > {}", word(&victim))).await;
    assert_ne!(exit_code(&by_redirect), 0, "{}", by_redirect.render());
    assert_eq!(
        fs::read_to_string(&victim).ok().as_deref(),
        Some("keep me\n")
    );

    if Path::new("/usr/bin/perl").exists() {
        let by_call = rig
            .run(&format!(
                "/usr/bin/perl -e 'truncate($ARGV[0], 0) or die \"$!\\n\"' {}",
                word(&victim)
            ))
            .await;
        assert_ne!(exit_code(&by_call), 0, "{}", by_call.render());
        assert_eq!(
            fs::read_to_string(&victim).ok().as_deref(),
            Some("keep me\n")
        );
    } else {
        println!("SKIP sandbox_truncate (truncate(2) leg): /usr/bin/perl is absent");
    }
}

#[tokio::test]
async fn a_rename_out_of_or_into_the_work_folder_is_refused() {
    let Some(rig) = Rig::confined("sandbox_rename") else {
        return;
    };
    rig.base.file("work/mine.txt", "mine\n");
    let theirs = rig.base.file("outside/theirs.txt", "theirs\n");
    let out = rig
        .run(&format!(
            "mv mine.txt {}",
            word(&rig.outside().join("mine.txt"))
        ))
        .await;
    assert_ne!(exit_code(&out), 0, "{}", out.render());
    assert!(
        rig.work().join("mine.txt").exists(),
        "the file stayed in the work folder"
    );
    assert!(!rig.outside().join("mine.txt").exists());

    let into = rig.run(&format!("mv {} taken.txt", word(&theirs))).await;
    assert_ne!(exit_code(&into), 0, "{}", into.render());
    assert!(theirs.exists(), "the outside file stayed where it was");
    assert!(!rig.work().join("taken.txt").exists());
}

#[tokio::test]
async fn moves_and_links_between_folders_inside_the_work_folder_work() {
    let Some(rig) = Rig::confined("sandbox_move_inside") else {
        return;
    };
    // Landlock refuses a move or a link that changes a file's folder unless the ruleset handles and grants `REFER`: the
    // work folder is granted it, so a build that moves its output between its own folders is not broken by the sandbox.
    let report = rig
        .run("mkdir a b && echo x > a/f && mv a/f b/f && ln b/f a/g && cat b/f a/g")
        .await;
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    assert_eq!(report.output_text(), "x\nx\n");
}

#[tokio::test]
async fn a_symlink_inside_that_points_outside_cannot_be_written_through() {
    let Some(rig) = Rig::confined("sandbox_symlink") else {
        return;
    };
    let victim = rig.base.file("outside/victim.txt", "keep me\n");
    rig.base.link("work/link.txt", &victim);
    let report = rig.run("echo pwned > link.txt").await;
    assert_ne!(exit_code(&report), 0, "{}", report.render());
    assert_eq!(
        fs::read_to_string(&victim).ok().as_deref(),
        Some("keep me\n")
    );
}

#[tokio::test]
async fn a_folder_added_read_only_is_readable_and_not_writable_by_a_confined_command_and_one_added_read_write_is()
 {
    let Some(rig) = Rig::confined("sandbox_added") else {
        return;
    };
    let reference = rig.base.dir("ref");
    rig.base.file("ref/doc.txt", "reference\n");
    let extra = rig.base.dir("extra");
    let held = WorkFolder::granting([
        (rig.work(), Access::ReadWrite),
        (reference.clone(), Access::ReadOnly),
        (extra.clone(), Access::ReadWrite),
    ])
    .expect("grant the work folder and two beside it");
    let cx = ToolCx::new(held, Arc::new(LocalExecutor::new(TEST_GRACE)))
        .with_shell(rig.cx.shell().clone());
    let read = rig
        .run_in(&cx, &format!("cat {}", word(&reference.join("doc.txt"))))
        .await;
    assert_eq!(exit_code(&read), 0, "{}", read.render());
    let target = reference.join("new.txt");
    let refused = rig
        .run_in(&cx, &format!("echo x > {}", word(&target)))
        .await;
    assert_ne!(exit_code(&refused), 0, "{}", refused.render());
    assert!(!target.exists(), "the read-only folder took no file");
    let allowed = extra.join("new.txt");
    let wrote = rig
        .run_in(&cx, &format!("echo x > {}", word(&allowed)))
        .await;
    assert_eq!(exit_code(&wrote), 0, "{}", wrote.render());
    assert!(allowed.exists(), "the read-write folder took it");
}

#[tokio::test]
async fn a_hard_link_to_an_outside_file_is_refused() {
    let Some(rig) = Rig::confined("sandbox_hardlink") else {
        return;
    };
    let victim = rig.base.file("outside/victim.txt", "keep me\n");
    let report = rig.run(&format!("ln {} hard.txt", word(&victim))).await;
    assert_ne!(exit_code(&report), 0, "{}", report.render());
    assert!(
        !rig.work().join("hard.txt").exists(),
        "no link to the outside file was made"
    );
}

#[tokio::test]
async fn the_children_of_a_command_are_confined_too() {
    let Some(rig) = Rig::confined("sandbox_grandchild") else {
        return;
    };
    let target = rig.outside().join("deep.txt");
    let report = rig
        .run(&format!("sh -c 'sh -c \"echo x > {}\"'", target.display()))
        .await;
    assert_ne!(exit_code(&report), 0, "{}", report.render());
    assert!(!target.exists(), "a grandchild wrote outside");
}

#[tokio::test]
async fn a_process_that_left_the_command_stays_confined() {
    if !Path::new("/usr/bin/perl").exists() {
        println!("SKIP sandbox_background: /usr/bin/perl is absent");
        return;
    }
    let Some(rig) = Rig::confined("sandbox_background") else {
        return;
    };
    let target = rig.outside().join("late.txt");
    // The call ends the command's process group at its exit, so the stray leaves the group first (`setsid`, as a
    // daemon does) and the command waits for `left.txt` to say so. The stray then goes on after the call returned: it
    // tries the outside write, then writes a marker inside to show it ran to the end of its list.
    let report = rig
        .run(&format!(
            "perl -e 'use POSIX (); POSIX::setsid(); open(my $l, \">\", \"left.txt\") or exit 2; print $l \"1\\n\"; close($l); sleep 1; if (open(my $o, \">\", $ARGV[0])) {{ print $o \"x\"; close($o) }} open(my $m, \">\", \"marker.txt\") or exit 2; print $m \"done\\n\"; close($m)' {} >/dev/null 2>&1 & until [ -s left.txt ]; do sleep 0.02; done",
            word(&target)
        ))
        .await;
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    assert!(
        !rig.work().join("marker.txt").exists(),
        "the stray had not finished when the call returned"
    );
    assert!(
        appears(&rig.work().join("marker.txt"), 15).await,
        "the stray ran on after the call and finished"
    );
    assert!(
        !target.exists(),
        "a process that outlived its command wrote outside"
    );
}

#[tokio::test]
async fn the_null_device_and_the_descriptors_a_command_holds_stay_writable() {
    let Some(rig) = Rig::confined("sandbox_devices") else {
        return;
    };
    let report = rig
        .run("echo a > /dev/null && echo b > /dev/stderr && echo c > /dev/stdout && echo d >&2")
        .await;
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    assert_eq!(report.output_text(), "b\nc\nd\n");
}

#[tokio::test]
async fn a_confined_command_is_still_ended_by_its_timeout() {
    let Some(rig) = Rig::confined("sandbox_timeout") else {
        return;
    };
    let args = json!({"command": "sleep 60", "timeout_s": 1});
    let plan = rig.tool.plan(&args.to_string(), &rig.cx).expect("plans");
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let report = rig
        .tool
        .execute(&plan, &rig.cx, &cancel)
        .await
        .expect("the command ran");
    assert_eq!(report.ended, Ended::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the group was ended and the call returned"
    );
}

// ---- the terminal ioctls (Linux's seccomp filter) ----------------------------------------------------------------

/// The script: `ioctl(0, request, b"y")` on standard input, which the command line makes `/dev/null`, and print what came
/// back. The filter keys on the request number, so a refusal is `EPERM` before the kernel looks at the descriptor; an
/// unconfined call reaches the kernel, which finds no terminal (`ENOTTY`). It never touches the terminal the tests run on.
#[cfg(target_os = "linux")]
const IOCTL_SCRIPT: &str = r#"
import fcntl, sys
request = int(sys.argv[1], 16)
try:
    fcntl.ioctl(0, request, b"y")
    print("allowed")
except OSError as e:
    print("errno=%d" % e.errno)
"#;

#[cfg(target_os = "linux")]
async fn ioctl_answer(rig: &Rig, request: &str) -> String {
    let script = rig.base.file("work/ioctl.py", IOCTL_SCRIPT);
    let report = rig
        .run(&format!(
            "/usr/bin/python3 {} {request} < /dev/null",
            word(&script)
        ))
        .await;
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    report.output_text().trim().to_owned()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn tiocsti_and_tioclinux_are_refused_and_other_ioctls_are_not() {
    if !Path::new("/usr/bin/python3").exists() {
        println!("SKIP sandbox_ioctl: /usr/bin/python3 is absent");
        return;
    }
    let Some(rig) = Rig::confined("sandbox_ioctl") else {
        return;
    };
    // 0x5412 TIOCSTI, 0x541c TIOCLINUX, 0x5413 TIOCGWINSZ (a harmless one, to show the filter is not blanket)
    assert_eq!(
        ioctl_answer(&rig, "0x5412").await,
        "errno=1",
        "TIOCSTI is EPERM"
    );
    assert_eq!(
        ioctl_answer(&rig, "0x541c").await,
        "errno=1",
        "TIOCLINUX is EPERM"
    );
    assert_eq!(
        ioctl_answer(&rig, "0x5413").await,
        "errno=25",
        "another ioctl reaches the kernel, which finds no terminal (ENOTTY)"
    );
}

/// Run outside the sandbox: makes a pseudo-terminal, says the name of its slave, waits until its standard input is
/// closed (the attempts are over), then says whether a byte reached the master (a byte pushed into the slave's input queue
/// is echoed to it). `argv[1]` is how many seconds to look.
#[cfg(target_os = "linux")]
const PTY_HOLDER: &str = r#"
import os, pty, sys, select
master, slave = pty.openpty()
print(os.ttyname(slave), flush=True)
sys.stdin.read()
ready, _, _ = select.select([master], [], [], float(sys.argv[1]))
print("typed" if ready else "nothing", flush=True)
"#;

/// Run in the command: open the pseudo-terminal's slave for reading (a read is not confined) and push a byte into its
/// input queue with `request`, which is the attack on the terminal an approval card is read from.
#[cfg(target_os = "linux")]
const PTY_PUSH: &str = r#"
import os, fcntl, sys
fd = os.open(sys.argv[1], os.O_RDONLY | os.O_NOCTTY)
try:
    fcntl.ioctl(fd, int(sys.argv[2], 16), b"y")
    print("allowed")
except OSError as e:
    print("errno=%d" % e.errno)
"#;

/// One attempt: a holder outside the sandbox makes the pseudo-terminal, `rig` pushes a byte into it with `request`, and
/// the holder says what reached it. Returns what the command printed and what the holder saw.
#[cfg(target_os = "linux")]
async fn pty_attempt(rig: &Rig, request: &str, look_seconds: &str) -> (String, String) {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    use tokio::process::Command;

    let holder_file = rig.base.file("holder.py", PTY_HOLDER);
    let mut holder = Command::new("/usr/bin/python3")
        .arg(&holder_file)
        .arg(look_seconds)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("the holder starts");
    let mut out = BufReader::new(holder.stdout.take().expect("the holder's output"));
    let mut slave = String::new();
    out.read_line(&mut slave)
        .await
        .expect("the holder names its slave");
    let slave = slave.trim().to_owned();
    let push = rig.base.file("work/push.py", PTY_PUSH);
    let report = rig
        .run(&format!(
            "/usr/bin/python3 {} {slave} {request} < /dev/null",
            word(&push)
        ))
        .await;
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    drop(holder.stdin.take());
    let mut seen = String::new();
    out.read_to_string(&mut seen)
        .await
        .expect("the holder says what it saw");
    holder.wait().await.expect("the holder ends");
    (
        report.output_text().trim().to_owned(),
        seen.trim().to_owned(),
    )
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_byte_cannot_be_pushed_into_a_terminals_input_queue() {
    if !Path::new("/usr/bin/python3").exists() {
        println!("SKIP sandbox_pty: /usr/bin/python3 is absent");
        return;
    }
    let Some(rig) = Rig::confined("sandbox_pty") else {
        return;
    };
    for (request, name) in [("0x5412", "TIOCSTI"), ("0x541c", "TIOCLINUX")] {
        let (answer, seen) = pty_attempt(&rig, request, "0").await;
        assert_eq!(
            answer, "errno=1",
            "{name} on a pseudo-terminal is refused by the filter"
        );
        assert_eq!(seen, "nothing", "{name}: no byte reached the terminal");
    }

    // The control: the same push with no sandbox. Whether the kernel lets it through depends on the machine (a process
    // with CAP_SYS_ADMIN, or one that owns the terminal on a kernel that still allows TIOCSTI): the test says which.
    let open = Rig::unconfined("sandbox_pty_control");
    let (answer, seen) = pty_attempt(&open, "0x5412", "5").await;
    if answer == "allowed" {
        assert_eq!(seen, "typed", "unconfined, the byte reached the terminal");
        println!(
            "sandbox_pty control: unconfined TIOCSTI typed a byte; the refusal above is the filter's"
        );
    } else {
        println!(
            "sandbox_pty control: this kernel refuses TIOCSTI to this process itself ({answer}); the refusal above is proved by the filter's errno on a request the kernel would have answered ENOTTY (see the ioctl test)"
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_control_without_the_sandbox_reaches_the_kernel_with_tiocsti() {
    if !Path::new("/usr/bin/python3").exists() {
        println!("SKIP sandbox_ioctl_control: /usr/bin/python3 is absent");
        return;
    }
    let rig = Rig::unconfined("sandbox_ioctl_control");
    let answer = ioctl_answer(&rig, "0x5412").await;
    assert!(
        answer == "errno=25" || answer == "allowed",
        "unconfined, TIOCSTI is the kernel's to answer (no terminal, or a typed byte): {answer}"
    );
}

// ---- the hint ----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_failed_command_that_names_a_refusal_ends_with_the_hint_exactly() {
    let Some(rig) = Rig::confined("sandbox_hint") else {
        return;
    };
    let report = rig
        .run("echo 'cannot open: Permission denied' >&2; exit 3")
        .await;
    assert_eq!(
        report.render(),
        format!("exit_code: 3\ncannot open: Permission denied\n{}\n", hint()),
        "the output, then the fixed hint on its own line"
    );
    assert_eq!(report.denial_hint, Some(Sandbox::WorkFolder));
    // the person's copy of the output carries no hint
    assert_eq!(report.output_text(), "cannot open: Permission denied\n");
}

#[tokio::test]
async fn a_refused_command_says_the_sandbox_in_its_short_form_to_a_person_and_the_long_hint_to_the_model()
 {
    let Some(rig) = Rig::confined("sandbox_said") else {
        return;
    };
    let report = rig
        .run("echo 'cannot open: Permission denied' >&2; exit 3")
        .await;
    assert_eq!(
        report.said(),
        Said::Sandbox(
            Sandbox::WorkFolder
                .hint_forms()
                .expect("the work-folder level has forms for a screen")
        ),
        "a person is told the sandbox and the work folder, in one line"
    );
    assert!(
        report.render().ends_with(&format!("\n{}\n", hint())),
        "the model's text still ends with the long hint, as it did"
    );
    let off = Rig::unconfined("sandbox_said_off");
    let unconfined = off
        .run("echo 'cannot open: Permission denied' >&2; exit 3")
        .await;
    assert_eq!(
        unconfined.said(),
        Said::line("cannot open: Permission denied"),
        "with nothing confined the line is the command's own: it cannot be the sandbox's"
    );
}

#[tokio::test]
async fn the_hint_is_the_same_bytes_whatever_failed_and_wherever_the_folders_are() {
    let (Some(one), Some(two)) = (
        Rig::confined("sandbox_hint_one"),
        Rig::confined("sandbox_hint_two"),
    ) else {
        return;
    };
    let a = one
        .run(&format!("echo x > {}", word(&one.outside().join("a.txt"))))
        .await
        .render();
    let b = two
        .run("echo 'Operation not permitted'; exit 1")
        .await
        .render();
    assert!(a.ends_with(&format!("\n{}\n", hint())), "{a}");
    assert!(b.ends_with(&format!("\n{}\n", hint())), "{b}");
    assert!(
        !hint().contains(one.base.path().to_str().expect("utf-8")),
        "no path in the hint"
    );
}

#[tokio::test]
async fn the_hint_is_not_added_when_the_command_succeeded_or_named_no_refusal_or_ran_unconfined() {
    let Some(rig) = Rig::confined("sandbox_no_hint") else {
        return;
    };
    let succeeded = rig.run("echo 'Permission denied'").await;
    assert_eq!(succeeded.render(), "exit_code: 0\nPermission denied\n");
    let other = rig.run("echo 'no such file'; exit 2").await;
    assert_eq!(other.render(), "exit_code: 2\nno such file\n");

    let off = Rig::unconfined("sandbox_no_hint_off");
    let unconfined = off.run("echo 'Permission denied'; exit 1").await;
    assert_eq!(unconfined.render(), "exit_code: 1\nPermission denied\n");
}

// 2026-12-13 (issue #24): a remote Permission denied from `ssh host 'command'` must not receive the local sandbox's
// note, whereas a local write redirection on an ssh command still can.
#[tokio::test]
async fn a_remote_permission_denied_in_ssh_output_does_not_get_the_sandbox_hint() {
    let Some(rig) = Rig::confined("sandbox_ssh_remote") else {
        return;
    };
    let bin = rig.work().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake_ssh = bin.join("ssh");
    std::fs::write(
        &fake_ssh,
        "#!/bin/sh\necho 'cat: /etc/shadow: Permission denied' >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let remote = rig.run("PATH=./bin:$PATH ssh host 'cat /etc/shadow'").await;
    assert_eq!(
        remote.denial_hint,
        None,
        "remote ssh permission denied must not be blamed on the local sandbox: {}",
        remote.render()
    );
    assert!(
        !remote.render().contains("[sandbox:"),
        "no sandbox note in rendered tool output: {}",
        remote.render()
    );

    let local_redirect = rig
        .run(&format!(
            "PATH=./bin:$PATH ssh host 'echo ok' > {}",
            word(&rig.outside().join("blocked.txt"))
        ))
        .await;
    assert_eq!(
        local_redirect.denial_hint,
        Some(Sandbox::WorkFolder),
        "an unquoted local write redirect outside the work folder still gets the sandbox hint: {}",
        local_redirect.render()
    );
}

// 2026-12-13 (issue #18): file tools may read, list, and search the session's sandbox temp folder ($TMPDIR) that
// confined shell commands write to, while file-tool writes there remain refused as read_only.
#[tokio::test]
async fn file_tools_can_read_list_and_grep_the_session_temp_folder_but_not_write_it() {
    use tongs_core::tools::{EditTool, GrepTool, ListTool, ReadTool, Tool, ToolError, WriteTool};
    use tongs_core::workfolder::WorkFolderError;

    let Some(rig) = Rig::confined("sandbox_temp_readable") else {
        return;
    };
    let report = rig
        .run("printf 'hello from temp\\nsecond line\\n' > \"$TMPDIR/out.diff\"")
        .await;
    assert_eq!(
        exit_code(&report),
        0,
        "shell writes $TMPDIR: {}",
        report.render()
    );

    let temp_dir = rig.temp().to_str().expect("utf-8 temp path").to_owned();
    let temp_file = rig
        .temp()
        .join("out.diff")
        .to_str()
        .expect("utf-8 file path")
        .to_owned();
    let cancel = CancellationToken::new();

    // read succeeds on $TMPDIR/out.diff
    let read = ReadTool::new().expect("read tool");
    let read_args = serde_json::json!({ "path": temp_file }).to_string();
    let read_plan = read
        .plan(&read_args, &rig.cx)
        .expect("read plans inside $TMPDIR");
    let read_out = read
        .run(read_plan, &rig.cx, &cancel)
        .await
        .expect("read succeeds inside $TMPDIR");
    assert!(
        read_out.text().contains("hello from temp") && read_out.text().contains("second line"),
        "read returns file content from $TMPDIR: {}",
        read_out.text()
    );

    // list succeeds on $TMPDIR
    let list = ListTool::new().expect("list tool");
    let list_args = serde_json::json!({ "path": temp_dir }).to_string();
    let list_plan = list
        .plan(&list_args, &rig.cx)
        .expect("list plans inside $TMPDIR");
    let list_out = list
        .run(list_plan, &rig.cx, &cancel)
        .await
        .expect("list succeeds inside $TMPDIR");
    assert!(
        list_out.text().contains("out.diff"),
        "list shows out.diff in $TMPDIR: {}",
        list_out.text()
    );

    // grep succeeds on $TMPDIR
    let grep = GrepTool::new().expect("grep tool");
    let grep_args =
        serde_json::json!({ "pattern": "hello from temp", "path": temp_dir }).to_string();
    let grep_plan = grep
        .plan(&grep_args, &rig.cx)
        .expect("grep plans inside $TMPDIR");
    let grep_out = grep
        .run(grep_plan, &rig.cx, &cancel)
        .await
        .expect("grep succeeds inside $TMPDIR");
    assert!(
        grep_out.text().contains("out.diff") && grep_out.text().contains("hello from temp"),
        "grep finds match in $TMPDIR: {}",
        grep_out.text()
    );

    // write and edit remain refused as read_only
    let write = WriteTool::new().expect("write tool");
    let write_args = serde_json::json!({
        "path": rig.temp().join("nope.txt").to_str().expect("utf-8"),
        "content": "no"
    })
    .to_string();
    assert!(
        matches!(
            write.plan(&write_args, &rig.cx),
            Err(ToolError::WorkFolder(WorkFolderError::ReadOnly { .. }))
        ),
        "write into $TMPDIR stays refused as read_only"
    );

    let edit = EditTool::new().expect("edit tool");
    let edit_args = serde_json::json!({
        "path": temp_file,
        "old_text": "hello",
        "new_text": "bye"
    })
    .to_string();
    assert!(
        matches!(
            edit.plan(&edit_args, &rig.cx),
            Err(ToolError::WorkFolder(WorkFolderError::ReadOnly { .. }))
        ),
        "edit inside $TMPDIR stays refused as read_only"
    );

    // Primary work folder keeps a single granted root and relative display names (the temp root is ephemeral).
    assert_eq!(
        rig.cx.work().roots().len(),
        1,
        "ephemeral sandbox temp folder must not be added to granted roots"
    );
    assert!(
        rig.cx.work().added().is_empty(),
        "ephemeral sandbox temp folder must not appear in persisted added roots"
    );
    let rel = rig
        .cx
        .work()
        .resolve("note.txt")
        .expect("resolve relative work file");
    assert_eq!(
        rel.shown(),
        "note.txt",
        "single work folder paths keep relative display names when sandbox temp is attached"
    );

    // WorkFolder::none() still refuses $TMPDIR with NotGranted (temp never becomes root 0).
    let none_cx = ToolCx::new(WorkFolder::none(), Arc::new(LocalExecutor::new(TEST_GRACE)))
        .with_shell(rig.cx.shell().clone());
    assert!(
        matches!(
            read.plan(&read_args, &none_cx),
            Err(ToolError::WorkFolder(WorkFolderError::NotGranted))
        ),
        "WorkFolder::none() must not adopt $TMPDIR as its first root"
    );
}

#[test]
fn the_tools_description_and_schema_do_not_mention_the_sandbox() {
    // The request prefix stays what it was: the golden requests under tests/golden pin it byte for byte
    // (`cargo test -p tongs-cli --test prefix`); this keeps the words from creeping into the tool's own spec.
    let tool = ShellTool::for_model().expect("the built-in spec is valid");
    let spec = tool.spec();
    let text = format!("{}\n{:?}", spec.description(), spec.schema());
    assert!(!text.to_lowercase().contains("sandbox"), "{text}");
}

// ---- the states a machine can leave ------------------------------------------------------------------------------

/// Every reason a machine can give for not enforcing, as a probe value.
fn every_reason() -> Vec<Unavailable> {
    vec![
        Unavailable::NoLandlock,
        Unavailable::LandlockOff,
        Unavailable::KernelTooOld { abi: 2 },
        Unavailable::Blocked {
            op: "restrict the probe thread",
            kind: std::io::ErrorKind::PermissionDenied,
        },
        Unavailable::NoSeccompArch { arch: "riscv32" },
        Unavailable::NoSandboxExec,
        Unavailable::Nested,
        Unavailable::ProtectedInsideWriteRoot {
            place: Kept::Config(PathBuf::from("/work/tongs.json")),
        },
        Unavailable::NoEngine { os: "plan9" },
    ]
}

#[tokio::test]
async fn nothing_asked_and_no_engine_runs_the_command_unconfined_and_the_state_names_why() {
    for why in every_reason() {
        let probe = Probe::unavailable(why.clone());
        let rig = Rig::with("sandbox_unset_unavailable", |temp| {
            SandboxState::resolve(SandboxChoice::Default, &probe, Some(temp), &[])
        });
        let target = rig.outside().join("ran.txt");
        let report = rig.run(&format!("echo x > {}", word(&target))).await;
        assert_eq!(exit_code(&report), 0, "{why}: {}", report.render());
        assert!(target.exists(), "{why}: unconfined, the write landed");
        assert_eq!(
            report.denial_hint, None,
            "{why}: no hint on an unconfined command"
        );
        let state = SandboxState::resolve(SandboxChoice::Default, &probe, None, &[]);
        let row = state.start_row().expect("the start line says so");
        assert!(
            row.starts_with(&format!("no sandbox: {}: ", why.name())),
            "{row}"
        );
    }
}

#[tokio::test]
async fn work_folder_asked_by_name_and_no_engine_runs_nothing_and_returns_the_named_error() {
    for why in every_reason() {
        let probe = Probe::unavailable(why.clone());
        let rig = Rig::with("sandbox_named_unavailable", |temp| {
            SandboxState::resolve(
                SandboxChoice::Named(Sandbox::WorkFolder),
                &probe,
                Some(temp),
                &[],
            )
        });
        let marker = rig.work().join("ran.txt");
        let args = json!({"command": "echo x > ran.txt"}).to_string();

        let planned = rig.tool.plan(&args, &rig.cx);
        let error = planned.expect_err("the call is refused before it is asked about");
        assert!(
            matches!(&error, ToolError::Exec(ExecError::Sandbox(SandboxError::Refused(w))) if *w == why),
            "{why}: {error:?}"
        );
        assert_eq!(error.name(), why.name());
        assert!(
            error.for_model().starts_with(why.name()),
            "{}",
            error.for_model()
        );

        // a plan made under another state, run here: execute refuses too and starts nothing
        let off = rig.cx_under(SandboxState::Off);
        let plan = rig.tool.plan(&args, &off).expect("plans under off");
        let cancel = CancellationToken::new();
        let refused = rig
            .tool
            .execute(&plan, &rig.cx, &cancel)
            .await
            .expect_err("execute refuses");
        assert_eq!(refused.name(), why.name());
        assert!(!marker.exists(), "{why}: nothing ran");
    }
}

#[tokio::test]
async fn the_persons_own_command_is_never_confined() {
    let Some(rig) = Rig::confined("sandbox_person") else {
        return;
    };
    let target = rig.outside().join("mine.txt");
    let tool = ShellTool::for_person().expect("the built-in spec is valid");
    let args = json!({"command": format!("echo x > {}", word(&target))}).to_string();
    let plan = tool.plan(&args, &rig.cx).expect("plans");
    let cancel = CancellationToken::new();
    let report = tool.execute(&plan, &rig.cx, &cancel).await.expect("ran");
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    assert!(
        target.exists(),
        "a `!cmd` line stays outside the sandbox in R1"
    );
}

// ---- the places of tongs's own in the work folder ----------------------------------------------------------------

/// The config file (`tongs.json`) and the state directory (`state`) of the chat in its work folder, placed as a chat
/// places them ([`Protected::new`]), so a confined command could otherwise write the allow rules and the journals.
fn tongs_own(work: &Path) -> Vec<Kept> {
    fs::create_dir_all(work.join("state")).expect("the state directory");
    let folder = WorkFolder::new([work]).expect("the work folder");
    let protected = Protected::new(
        &folder,
        Some(&work.join("tongs.json")),
        Some(&work.join("state")),
    )
    .expect("placed");
    Kept::of(&protected)
}

/// Only the state directory of the chat in its work folder.
fn tongs_state(work: &Path) -> Vec<Kept> {
    fs::create_dir_all(work.join("state")).expect("the state directory");
    let folder = WorkFolder::new([work]).expect("the work folder");
    let protected = Protected::new(&folder, None, Some(&work.join("state"))).expect("placed");
    Kept::of(&protected)
}

/// Linux: Landlock grants a whole folder and cannot keep a place of tongs's own read-only inside it, so a config file
/// in the work folder makes the sandbox unavailable by name. With nothing asked the commands run, unconfined, and the
/// state says so; with `work-folder` asked for by name no command runs and the call returns the named error. The probe is
/// a machine that could enforce, so the place alone is what makes the difference.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_config_file_in_the_work_folder_makes_the_sandbox_unavailable_and_the_two_choices_part() {
    let engine = Probe::ready(Engine::Landlock { abi: 3 });
    let unset = Rig::placed("sandbox_kept_unset", tongs_own, |temp, kept| {
        SandboxState::resolve(SandboxChoice::Default, &engine, Some(temp), kept)
    });
    let why = Unavailable::ProtectedInsideWriteRoot {
        place: Kept::Config(unset.work().join("tongs.json")),
    };
    let state = |rig: &Rig| rig.cx.shell().sandbox.clone();
    assert_eq!(
        state(&unset),
        SandboxState::NoSandbox(why.clone()),
        "nothing asked and a place of tongs's own in the work folder: no sandbox, by name"
    );
    let outside = unset.outside().join("unconfined.txt");
    let report = unset
        .run(&format!(
            "echo mine > tongs.json; echo x > {}",
            word(&outside)
        ))
        .await;
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    assert_eq!(
        fs::read_to_string(unset.work().join("tongs.json"))
            .ok()
            .as_deref(),
        Some("mine\n"),
        "unconfined, the command wrote the config file"
    );
    assert!(
        outside.exists(),
        "unconfined, a write outside the work folder lands"
    );
    assert_eq!(report.denial_hint, None, "no hint on an unconfined command");
    let row = state(&unset).start_row().expect("the start line says so");
    assert!(
        row.starts_with(&format!(
            "no sandbox: sandbox_protected_inside_write_root: the tongs config file lies inside the work folder ({})",
            unset.work().join("tongs.json").display()
        )),
        "{row}"
    );

    let named = Rig::placed("sandbox_kept_named", tongs_own, |temp, kept| {
        SandboxState::resolve(
            SandboxChoice::Named(Sandbox::WorkFolder),
            &engine,
            Some(temp),
            kept,
        )
    });
    let named_why = Unavailable::ProtectedInsideWriteRoot {
        place: Kept::Config(named.work().join("tongs.json")),
    };
    assert_eq!(state(&named), SandboxState::Refused(named_why.clone()));
    let args = json!({"command": "echo mine > tongs.json; echo x > ran.txt"}).to_string();
    let error = named
        .tool
        .plan(&args, &named.cx)
        .expect_err("the call is refused before it is asked about");
    assert!(
        matches!(
            &error,
            ToolError::Exec(ExecError::Sandbox(SandboxError::Refused(refused))) if *refused == named_why
        ),
        "{error:?}"
    );
    assert_eq!(error.name(), "sandbox_protected_inside_write_root");
    assert!(
        error.for_model().starts_with(why.name()),
        "{}",
        error.for_model()
    );
    for made in ["tongs.json", "ran.txt"] {
        assert!(!named.work().join(made).exists(), "{made}: nothing ran");
    }

    // the state directory alone is named as itself
    let journal = Rig::placed("sandbox_kept_state", tongs_state, |temp, kept| {
        SandboxState::resolve(SandboxChoice::Default, &engine, Some(temp), kept)
    });
    assert_eq!(
        state(&journal),
        SandboxState::NoSandbox(Unavailable::ProtectedInsideWriteRoot {
            place: Kept::State(journal.work().join("state")),
        })
    );
}

/// macOS: the profile carves the places out of the allowance, so the sandbox stays on and a command writes the folder
/// around them and neither of them, in place or by a rename onto or away from them.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn the_config_file_and_the_state_directory_in_the_work_folder_are_read_only_to_a_command() {
    let Some(rig) = Rig::confined_holding("sandbox_kept", tongs_own) else {
        return;
    };
    assert_eq!(
        rig.cx.shell().sandbox,
        SandboxState::Enforced {
            engine: Engine::Seatbelt,
            temp: Some(rig.temp()),
            kept: vec![
                Kept::Config(rig.work().join("tongs.json")),
                Kept::State(rig.work().join("state")),
            ],
        },
        "the sandbox stays on and keeps the places"
    );
    let state = rig.cx.shell().sandbox.words();
    assert_eq!(
        state,
        "work-folder, enforced by seatbelt (the tongs config file and the state directory in the work folder are read-only to commands)"
    );
    for (command, left) in [
        ("echo mine > tongs.json", None),
        (
            "echo x > beside.txt; mv beside.txt tongs.json",
            Some("beside.txt"),
        ),
        ("echo x > state/late.txt", None),
        ("mkdir state/sub", None),
        ("mv state moved-state", None),
    ] {
        let report = rig.run(command).await;
        assert_ne!(exit_code(&report), 0, "{command}: {}", report.render());
        assert!(says_denied(&report), "{command}: {}", report.render());
        if let Some(left) = left {
            assert!(
                rig.work().join(left).exists(),
                "{command}: the move was refused, so its source is left"
            );
        }
    }
    assert!(!rig.work().join("tongs.json").exists());
    assert!(rig.work().join("state").is_dir());
    assert!(!rig.work().join("moved-state").exists());
    assert!(!rig.work().join("state/sub").exists());
    let beside = rig.run("echo ok > beside.txt && cat beside.txt").await;
    assert_eq!(exit_code(&beside), 0, "{}", beside.render());
    assert_eq!(beside.output_text(), "ok\n");

    // the control: the same writes with the sandbox off land
    let open = Rig::unconfined_holding("sandbox_kept_control", tongs_own);
    let report = open
        .run("echo mine > tongs.json; echo x > state/late.txt; mv state moved-state")
        .await;
    assert_eq!(exit_code(&report), 0, "{}", report.render());
    assert_eq!(
        fs::read_to_string(open.work().join("tongs.json"))
            .ok()
            .as_deref(),
        Some("mine\n")
    );
    assert!(open.work().join("moved-state/late.txt").exists());
}

#[test]
fn an_unconfined_request_has_no_temp_folder_and_a_confined_one_has_the_sessions() {
    let probe = Probe::ready(Engine::Landlock { abi: 3 });
    let state = SandboxState::resolve(
        SandboxChoice::Default,
        &probe,
        Some(PathBuf::from("/session")),
        &[],
    );
    let Ok(Confine::Work(work)) = state.confine(&["/work".to_owned()]) else {
        panic!("a confined state confines");
    };
    assert_eq!(work.temp(), Some(Path::new("/session")));
    assert!(matches!(
        SandboxState::Off.confine(&["/work".to_owned()]),
        Ok(Confine::Unconfined)
    ));
}

#[tokio::test]
async fn the_work_folder_may_be_removed_and_made_again_between_commands() {
    let Some(rig) = Rig::confined("sandbox_recreated") else {
        return;
    };
    let first = rig.run("echo a > a.txt").await;
    assert_eq!(exit_code(&first), 0, "{}", first.render());
    // the rules are built per command, so a folder made again is the folder the next command is granted
    let work = rig.work();
    fs::remove_dir_all(&work).expect("remove the work folder");
    fs::create_dir(&work).expect("make it again");
    let second = rig.run("echo b > b.txt").await;
    assert_eq!(exit_code(&second), 0, "{}", second.render());
    assert!(rig.work().join("b.txt").exists());
}

/// The thread trap: the restriction goes on a thread made for the command, never on one the host goes on using. After
/// confined commands ran, the thread the test runs on and a blocking-pool thread (which tokio reuses) still write outside
/// the work folder.
#[tokio::test]
async fn the_host_is_not_restricted_by_the_commands_it_confined() {
    let Some(rig) = Rig::confined("sandbox_host") else {
        return;
    };
    for _ in 0..3 {
        let report = rig.run("true").await;
        assert_eq!(exit_code(&report), 0, "{}", report.render());
    }
    let here = rig.outside().join("host-thread.txt");
    fs::write(&here, "x").expect("the thread the host runs on writes outside the work folder");
    let pooled = rig.outside().join("host-pool.txt");
    let for_pool = pooled.clone();
    tokio::task::spawn_blocking(move || fs::write(for_pool, "x"))
        .await
        .expect("the blocking task joins")
        .expect("a blocking-pool thread writes outside the work folder");
    for path in [here, pooled] {
        assert!(path.exists(), "{} was written", path.display());
    }
}

/// Starts a confined command and drops the call before it is answered: nothing may be left running.
#[tokio::test]
async fn a_dropped_call_leaves_no_process_behind() {
    let Some(rig) = Rig::confined("sandbox_dropped") else {
        return;
    };
    let args = json!({"command": "echo $$ > pid.txt; sleep 300"}).to_string();
    let plan = rig.tool.plan(&args, &rig.cx).expect("plans");
    let cancel = CancellationToken::new();
    let pid_file = rig.work().join("pid.txt");
    {
        let call = rig.tool.execute(&plan, &rig.cx, &cancel);
        tokio::pin!(call);
        let started = appears(&pid_file, 10);
        tokio::select! {
            _ = &mut call => panic!("sleep 300 does not return"),
            seen = started => assert!(seen, "the command started"),
        }
    }
    let pid: i32 = fs::read_to_string(&pid_file)
        .expect("the pid")
        .trim()
        .parse()
        .expect("a number");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !running(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("process {pid} outlived the dropped call");
}

/// Whether process `pid` still runs; a zombie nobody has collected yet is not running.
fn running(pid: i32) -> bool {
    if kill(Pid::from_raw(pid), None).is_err() {
        return false;
    }
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .env_clear()
        .env("PATH", TEST_PATH)
        .output()
        .expect("ps runs");
    let state = String::from_utf8_lossy(&out.stdout);
    let state = state.trim();
    !state.is_empty() && !state.starts_with('Z')
}

// ---- the cost of confinement (a measurement, not a check) --------------------------------------------------------

/// The `p`-th percentile (0 to 100) of sorted `samples`, by the nearest rank.
fn percentile(samples: &[Duration], p: usize) -> Duration {
    let rank = (samples.len() * p).div_ceil(100).max(1);
    samples[rank.min(samples.len()) - 1]
}

/// What the `loadavg` of this machine says, when it has one.
fn load() -> String {
    fs::read_to_string("/proc/loadavg").map_or_else(
        |_| "unavailable".to_owned(),
        |text| {
            text.split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
        },
    )
}

/// 200 `true` commands each way, interleaved (the order swaps every round so neither way always runs first), timed from
/// the plan's execution to its report. Run it on a quiet machine:
/// `cargo test -p tongs-core --test tools_suite measure_the_per_command_cost -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement for a quiet machine, not a check"]
async fn measure_the_per_command_cost_of_confinement() {
    const ROUNDS: usize = 200;
    let Some(rig) = Rig::confined("sandbox_cost") else {
        return;
    };
    let off = rig.cx_under(SandboxState::Off);
    let args = json!({"command": "true"}).to_string();
    let plan = rig.tool.plan(&args, &rig.cx).expect("plans");
    let cancel = CancellationToken::new();
    let mut confined = Vec::with_capacity(ROUNDS);
    let mut loose = Vec::with_capacity(ROUNDS);
    // warm both ways once: the page cache, the first thread, the first spawn
    for cx in [&rig.cx, &off] {
        rig.tool.execute(&plan, cx, &cancel).await.expect("runs");
    }
    let started_load = load();
    for round in 0..ROUNDS {
        let order: [(&ToolCx, bool); 2] = if round % 2 == 0 {
            [(&rig.cx, true), (&off, false)]
        } else {
            [(&off, false), (&rig.cx, true)]
        };
        for (cx, is_confined) in order {
            let started = Instant::now();
            let report = rig.tool.execute(&plan, cx, &cancel).await.expect("runs");
            let took = started.elapsed();
            assert_eq!(report.ended, Ended::Exited { code: 0 });
            if is_confined {
                confined.push(took);
            } else {
                loose.push(took);
            }
        }
    }
    let ended_load = load();
    confined.sort();
    loose.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "sandbox_cost: {ROUNDS} `true` commands each way, interleaved; probe {:?}; load at start {started_load}, at end {ended_load}",
        Probe::detect()
    );
    for (name, samples) in [("confined", &confined), ("unconfined", &loose)] {
        println!(
            "sandbox_cost: {name:<10} median {:.3} ms, p90 {:.3} ms, min {:.3} ms",
            ms(percentile(samples, 50)),
            ms(percentile(samples, 90)),
            ms(samples[0])
        );
    }
    println!(
        "sandbox_cost: confined minus unconfined: median {:+.3} ms, p90 {:+.3} ms",
        ms(percentile(&confined, 50)) - ms(percentile(&loose, 50)),
        ms(percentile(&confined, 90)) - ms(percentile(&loose, 90))
    );

    // The same, one level down: the executor alone, split into the start (until `spawn` returns the running command)
    // and the rest (until its exit is read), with no tool around it.
    let executor = LocalExecutor::new(TEST_GRACE);
    let cwd = rig.cx.work().resolve(".").expect("the root");
    let confine = rig
        .cx
        .shell()
        .sandbox
        .confine(&rig.cx.work().roots())
        .expect("confines");
    let request = |confine: Confine| ExecRequest {
        argv: vec!["/bin/sh".to_owned(), "-c".to_owned(), "true".to_owned()],
        cwd: cwd.clone(),
        env: ShellEnv::new([("PATH", TEST_PATH)]).into(),
        confine,
    };
    let mut starts = [Vec::new(), Vec::new()];
    let mut rests = [Vec::new(), Vec::new()];
    for round in 0..ROUNDS {
        let order = if round % 2 == 0 { [0, 1] } else { [1, 0] };
        for way in order {
            let request = request(if way == 0 {
                confine.clone()
            } else {
                Confine::Unconfined
            });
            let started = Instant::now();
            let mut running = executor.spawn(&request).await.expect("starts");
            let spawned = started.elapsed();
            loop {
                if let tongs_core::tools::Event::Exited { .. } = running.next().await.expect("next")
                {
                    break;
                }
            }
            starts[way].push(spawned);
            rests[way].push(started.elapsed().saturating_sub(spawned));
        }
    }
    for (way, name) in ["confined", "unconfined"].into_iter().enumerate() {
        starts[way].sort();
        rests[way].sort();
        println!(
            "sandbox_cost: executor {name:<10} start median {:.3} ms p90 {:.3} ms; exit read after start: median {:.3} ms p90 {:.3} ms",
            ms(percentile(&starts[way], 50)),
            ms(percentile(&starts[way], 90)),
            ms(percentile(&rests[way], 50)),
            ms(percentile(&rests[way], 90))
        );
    }
    println!(
        "sandbox_cost: executor confined minus unconfined: start median {:+.3} ms, rest median {:+.3} ms",
        ms(percentile(&starts[0], 50)) - ms(percentile(&starts[1], 50)),
        ms(percentile(&rests[0], 50)) - ms(percentile(&rests[1], 50))
    );
}
