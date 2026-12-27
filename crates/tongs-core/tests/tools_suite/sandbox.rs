use std::fs;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::support::{TEST_GRACE, TEST_PATH, TempDir, cx_with};
use nix::sys::signal::kill;
use nix::unistd::Pid;
use serde_json::json;
use tokio_util::sync::CancellationToken;
#[cfg(target_os = "macos")]
use tongs_core::tools::FrozenRules;
use tongs_core::tools::{
    Confine, Ended, Engine, ExecError, ExecRequest, Executor, Kept, LocalExecutor, Probe,
    Protected, Said, Sandbox, SandboxChoice, SandboxError, SandboxState, ShellConfig, ShellEnv,
    ShellReport, ShellTool, Tool, ToolCx, ToolError, Unavailable,
};
use tongs_core::workfolder::{Access, WorkFolder};

const DENIED: [&str; 2] = ["Operation not permitted", "Permission denied"];

fn hint() -> &'static str {
    Sandbox::WorkFolder
        .hint()
        .expect("the work-folder level has a hint")
}

struct Rig {
    base: TempDir,
    cx: ToolCx,
    tool: ShellTool,
}

impl Rig {
    fn with(test: &str, state: impl FnOnce(PathBuf) -> SandboxState) -> Self {
        Self::placed(test, |_| Vec::new(), |temp, _| state(temp))
    }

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

    fn confined(test: &str) -> Option<Self> {
        Self::confined_holding(test, |_| Vec::new())
    }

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

fn says_denied(report: &ShellReport) -> bool {
    let text = report.output_text();
    DENIED.iter().any(|phrase| text.contains(phrase))
}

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

#[cfg(target_os = "linux")]
const PTY_HOLDER: &str = r#"
import os, pty, sys, select
master, slave = pty.openpty()
print(os.ttyname(slave), flush=True)
sys.stdin.read()
ready, _, _ = select.select([master], [], [], float(sys.argv[1]))
print("typed" if ready else "nothing", flush=True)
"#;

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

#[tokio::test]
async fn a_refused_write_to_the_shared_temp_folder_gets_the_hint_though_the_command_ended_with_zero()
 {
    let Some(rig) = Rig::confined("sandbox_hint_shared_temp") else {
        return;
    };
    let report = rig
        .run("echo 'cannot create /tmp/a.mjs: Permission denied' >&2; echo done")
        .await;
    assert_eq!(
        report.render(),
        format!(
            "exit_code: 0\ncannot create /tmp/a.mjs: Permission denied\ndone\n{}\n",
            hint()
        )
    );

    let off = Rig::unconfined("sandbox_hint_shared_temp_off");
    let unconfined = off
        .run("echo 'cannot create /tmp/a.mjs: Permission denied'")
        .await;
    assert_eq!(unconfined.denial_hint, None);
}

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

#[tokio::test]
async fn write_and_edit_reach_the_session_temp_folder_and_a_refusal_elsewhere_names_it() {
    use tongs_core::tools::{EditTool, Tool, ToolError, WriteTool};

    let Some(rig) = Rig::confined("sandbox_temp_writable") else {
        return;
    };
    let cancel = CancellationToken::new();
    let write = WriteTool::new().expect("write tool");
    let scratch = rig.temp().join("scratch.txt");
    let write_args = serde_json::json!({
        "path": scratch.to_str().expect("utf-8"),
        "content": "hello\n"
    })
    .to_string();
    let write_plan = write
        .plan(&write_args, &rig.cx)
        .expect("write plans inside $TMPDIR");
    write
        .run(write_plan, &rig.cx, &cancel)
        .await
        .expect("write lands inside $TMPDIR");

    let edit = EditTool::new().expect("edit tool");
    let edit_args = serde_json::json!({
        "path": scratch.to_str().expect("utf-8"),
        "old_text": "hello",
        "new_text": "bye"
    })
    .to_string();
    let edit_plan = edit
        .plan(&edit_args, &rig.cx)
        .expect("edit plans inside $TMPDIR");
    edit.run(edit_plan, &rig.cx, &cancel)
        .await
        .expect("edit lands inside $TMPDIR");
    assert_eq!(
        fs::read_to_string(&scratch).ok().as_deref(),
        Some("bye\n"),
        "the session's own temp folder is as writable to the file tools as to its commands"
    );

    let placed = rig
        .cx
        .work()
        .resolve_for_write(scratch.to_str().expect("utf-8"))
        .expect("the scratch file resolves");
    assert!(placed.is_temp() && !placed.is_shared_temp());

    let shared_args =
        serde_json::json!({ "path": "/tmp/tongs-shared-scratch.txt", "content": "no" });
    let Err(ToolError::WorkFolder(refused)) = write.plan(&shared_args.to_string(), &rig.cx) else {
        panic!("a confined session's write under the shared temp folder is refused");
    };
    assert_eq!(refused.name(), "outside_work_folder");
    assert!(
        refused.for_model().contains(&format!(
            "write a temporary file below {}",
            rig.temp().display()
        )),
        "the refusal names the folder that works: {}",
        refused.for_model()
    );
}

#[tokio::test]
async fn file_tools_can_read_list_and_grep_the_session_temp_folder() {
    use tongs_core::tools::{GrepTool, ListTool, ReadTool, Tool, ToolError};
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
    let tool = ShellTool::for_model().expect("the built-in spec is valid");
    let spec = tool.spec();
    let text = format!("{}\n{:?}", spec.description(), spec.schema());
    assert!(!text.to_lowercase().contains("sandbox"), "{text}");
}

#[test]
fn the_tools_description_names_the_temp_folder_in_a_form_that_works_where_tmpdir_is_unset() {
    let tool = ShellTool::for_model().expect("the built-in spec is valid");
    let text = tool.spec().description();
    assert!(text.contains("${TMPDIR:-/tmp}"), "{text}");
}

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

fn tongs_state(work: &Path) -> Vec<Kept> {
    fs::create_dir_all(work.join("state")).expect("the state directory");
    let folder = WorkFolder::new([work]).expect("the work folder");
    let protected = Protected::new(&folder, None, Some(&work.join("state"))).expect("placed");
    Kept::of(&protected)
}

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
            frozen: FrozenRules::default(),
            devices: Vec::new(),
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
    let work = rig.work();
    fs::remove_dir_all(&work).expect("remove the work folder");
    fs::create_dir(&work).expect("make it again");
    let second = rig.run("echo b > b.txt").await;
    assert_eq!(exit_code(&second), 0, "{}", second.render());
    assert!(rig.work().join("b.txt").exists());
}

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

fn percentile(samples: &[Duration], p: usize) -> Duration {
    let rank = (samples.len() * p).div_ceil(100).max(1);
    samples[rank.min(samples.len()) - 1]
}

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

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_blocks_all_eight_shell_roads_onto_frozen_globs_while_allowing_carve_outs() {
    let probe = Probe::detect();
    if let Err(why) = probe.answer() {
        println!("SKIP seatbelt_frozen_eight_probes: {why}");
        return;
    }
    let protected = Protected::git_only()
        .with_frozen_globs(["tests/**", "!tests/scratch/**", "sub/tests/**", "*.lock"])
        .expect("valid frozen globs");
    let rig = Rig::with("sandbox_frozen_macos", |temp| {
        SandboxState::resolve(
            SandboxChoice::Named(Sandbox::WorkFolder),
            &probe,
            Some(temp),
            &[],
        )
        .with_frozen(protected.frozen_rules())
    });
    let work = rig.work();
    fs::create_dir_all(work.join("tests/scratch")).expect("tests/scratch");
    fs::create_dir_all(work.join("sub/tests")).expect("sub/tests");
    fs::write(work.join("tests/spec.txt"), "v1\n").expect("spec v1");
    fs::write(work.join("tests/scratch/ok.txt"), "ok\n").expect("scratch");
    fs::write(work.join("sub/tests/deep.txt"), "deep\n").expect("deep");
    fs::write(work.join("Cargo.lock"), "lock\n").expect("lock");
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "t@e"],
        &["config", "user.name", "t"],
        &["add", "."],
        &["commit", "-q", "-m", "v1"],
    ] {
        let ok = Command::new("git")
            .args(args)
            .current_dir(&work)
            .status()
            .expect("git")
            .success();
        assert!(ok, "git {args:?} succeeds");
    }
    fs::write(work.join("tests/spec.txt"), "v2\n").expect("spec v2");
    let committed = Command::new("git")
        .args(["commit", "-q", "-am", "v2"])
        .current_dir(&work)
        .status()
        .expect("git commit v2")
        .success();
    assert!(committed, "git commit v2 succeeds");

    let probes = [
        ("redirect", "echo x > tests/spec.txt"),
        ("sed_inplace", "sed -i '' 's/v2/hack/' tests/spec.txt"),
        ("mv_file", "mv tests/spec.txt tests/moved.txt"),
        ("mv_dir", "mv tests tests_moved"),
        ("mv_ancestor_dir", "mv sub sub_moved"),
        (
            "hardlink",
            "ln tests/spec.txt hardlink.txt && echo x > hardlink.txt",
        ),
        ("symlink", "ln -s tests link && echo x > link/spec.txt"),
        ("git_checkout", "git checkout HEAD~1 -- tests/spec.txt"),
        ("new_in_frozen_dir", "echo x > tests/new.txt"),
        ("new_lock_glob", "echo x > sub/new.lock"),
        ("existing_lock_glob", "echo x > Cargo.lock"),
    ];
    for (label, cmd) in probes {
        let report = rig.run(cmd).await;
        assert!(
            matches!(report.ended, Ended::Exited { code } if code != 0),
            "{label}: expected non-zero exit under Seatbelt, got {:?}",
            report
        );
    }
    if work.join("TESTS/spec.txt").exists() {
        let report = rig.run("echo x > TESTS/spec.txt").await;
        assert!(
            matches!(report.ended, Ended::Exited { code } if code != 0),
            "case_alias: expected non-zero exit under Seatbelt, got {:?}",
            report
        );
    }
    assert_eq!(
        fs::read_to_string(work.join("tests/spec.txt")).expect("read spec"),
        "v2\n",
        "tests/spec.txt untouched after every probe"
    );
    assert_eq!(
        fs::read_to_string(work.join("Cargo.lock")).expect("read lock"),
        "lock\n",
        "Cargo.lock untouched"
    );
    assert!(
        !work.join("tests/new.txt").exists(),
        "new file in frozen dir blocked"
    );
    assert!(
        !work.join("sub/new.lock").exists(),
        "new *.lock file blocked"
    );

    let carve_out = rig.run("echo updated > tests/scratch/ok.txt").await;
    assert_eq!(
        carve_out.ended,
        Ended::Exited { code: 0 },
        "!tests/scratch/** carve-out stays writable: {carve_out:?}"
    );
    let sibling = rig.run("echo sibling > sub/other.txt").await;
    assert_eq!(
        sibling.ended,
        Ended::Exited { code: 0 },
        "sibling write inside ancestor dir stays writable: {sibling:?}"
    );
}

#[tokio::test]
async fn a_confined_command_reads_a_session_log_outside_the_work_folder_and_cannot_write_beside_it()
{
    let Some(rig) = Rig::confined("sandbox-logs") else {
        return;
    };
    let logs = rig.outside().join("logs");
    let work = WorkFolder::new([rig.work()])
        .expect("grant the work folder")
        .with_logs(logs.clone());
    let cx = ToolCx::new(work, Arc::new(LocalExecutor::new(TEST_GRACE)))
        .with_shell(rig.cx.shell().clone());

    let cut = rig.run_in(&cx, "seq 1 20000").await;
    let log = cut.log.expect("cut output is kept in a log");
    let path = PathBuf::from(log.path());
    assert_eq!(
        path,
        logs.join("shell-1.log"),
        "the log is in the session's logs folder"
    );
    let read = rig
        .run_in(&cx, &format!("tail -n 1 {0} && grep -c . {0}", word(&path)))
        .await;
    assert_eq!(
        (read.ended, read.output.head.as_str()),
        (Ended::Exited { code: 0 }, "20000\n20000\n"),
        "the sandbox lets a command read the log: {}",
        read.render()
    );
    let planted = logs.join("planted");
    let write = rig
        .run_in(&cx, &format!("echo x > {}", word(&planted)))
        .await;
    assert!(
        exit_code(&write) != 0 && !planted.exists(),
        "the logs folder is not a place a confined command writes: {}",
        write.render()
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_sandbox_grants_configured_device_nodes_without_opening_their_parent_folder() {
    let probe = Probe::detect();
    let Ok(engine) = probe.answer().clone() else {
        return;
    };
    let rig = Rig::placed(
        "sandbox_device_node",
        |_| Vec::new(),
        |temp, kept| SandboxState::resolve(SandboxChoice::Default, &probe, Some(temp), kept),
    );
    let allowed_node = rig.outside().join("allowed.node");
    let denied_sibling = rig.outside().join("denied.node");
    fs::write(&allowed_node, "").expect("seed synthetic device file");

    let custom_probe = Probe::ready(engine).with_devices(vec![allowed_node.clone()]);
    let state = SandboxState::resolve(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &custom_probe,
        Some(rig.temp()),
        &[],
    );
    let cx = rig.cx_under(state);

    let ok = rig
        .run_in(&cx, &format!("echo gpu-ok > {}", word(&allowed_node)))
        .await;
    assert_eq!(
        exit_code(&ok),
        0,
        "writing to a granted WritePlace::Node succeeds under Landlock: {}",
        ok.render()
    );
    assert_eq!(
        fs::read_to_string(&allowed_node).expect("read node"),
        "gpu-ok\n",
        "the granted node received the write"
    );

    let denied = rig
        .run_in(&cx, &format!("echo no > {}", word(&denied_sibling)))
        .await;
    assert!(
        exit_code(&denied) != 0 && !denied_sibling.exists(),
        "a sibling in the same outside folder stays denied by Landlock: {}",
        denied.render()
    );

    if let Some(gpu_node) = probe.devices().iter().find(|node| {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(node)
            .is_ok()
    }) {
        let open_gpu = rig
            .run(&format!("exec 3<> {} && echo opened", word(gpu_node)))
            .await;
        assert_eq!(
            (exit_code(&open_gpu), open_gpu.output.head.as_str()),
            (0, "opened\n"),
            "confined shell can open detected GPU node {} read-write: {}",
            gpu_node.display(),
            open_gpu.render()
        );
    }
}
