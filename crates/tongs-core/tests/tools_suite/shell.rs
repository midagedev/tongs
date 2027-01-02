#![cfg(unix)]

use std::fs;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    Bytes, Confine, EndOutcome, Ended, Event, ExecError, ExecRequest, Executor, ExitReport,
    KeptLog, Limit, LocalExecutor, Millis, OutputEnd, Plan, Probe, RunningCommand, Said, Sandbox,
    SandboxChoice, SandboxState, ShellConfig, ShellEnv, ShellReport, ShellTool, Tool, ToolCx,
    ToolError,
};
use tongs_core::workfolder::WorkFolder;

use crate::support::{TEST_GRACE, TEST_PATH, TempDir, bounded, cx_with, shell_config};

struct Rig {
    dir: TempDir,
    cx: ToolCx,
    tool: ShellTool,
}

impl Rig {
    fn new(test: &str) -> Self {
        Self::with(test, shell_config(&[]))
    }

    fn with(test: &str, config: ShellConfig) -> Self {
        let dir = TempDir::new(test);
        let cx = cx_with(&[dir.path()], config);
        Self {
            dir,
            cx,
            tool: ShellTool::for_model().expect("the built-in spec is valid"),
        }
    }

    fn plan(&self, args: &serde_json::Value) -> Result<Plan, ToolError> {
        self.tool.plan(&args.to_string(), &self.cx)
    }

    async fn run(&self, args: serde_json::Value) -> ShellReport {
        let plan = self.plan(&args).expect("the call plans");
        let cancel = CancellationToken::new();
        tokio::time::timeout(
            Duration::from_secs(30),
            self.tool.execute(&plan, &self.cx, &cancel),
        )
        .await
        .expect("the command was ended within 30 s")
        .expect("the command ran")
    }

    async fn text(&self, command: &str) -> String {
        self.run(json!({"command": command})).await.render()
    }
}

async fn pid_in(path: &Path) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && text.ends_with('\n')
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "{} was not written in 10 s",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn file_exists(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} was not made in 10 s",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn running(pid: i32) -> bool {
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

async fn gone_within_5s(pid: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !running(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

const SLEEPER: &str = "sleep 300 & echo $! > gc.pid; wait";

#[tokio::test]
async fn the_command_runs_through_sh_dash_c() {
    let rig = Rig::new("sh_dash_c");
    assert_eq!(
        rig.text("echo one && echo two | tr a-z A-Z").await,
        "exit_code: 0\none\nTWO\n",
        "`&&` and `|` are shell syntax: the line went to sh -c as one string"
    );
    assert_eq!(
        rig.text("X=5; echo \"$X $((X * 2))\"; [ -n \"$0\" ] && echo has-name")
            .await,
        "exit_code: 0\n5 10\nhas-name\n",
        "variables, arithmetic and tests work"
    );
}

// WHY: BSD pkill passes over its own ancestors unless told with -a; procps pkill matches them, as in a Linux container.
const ANCESTORS_TOO: &str = if cfg!(target_os = "macos") { "-a " } else { "" };

#[tokio::test]
async fn a_pkill_of_the_commands_own_text_does_not_end_the_call() {
    let rig = Rig::with(
        "pkill_self",
        ShellConfig {
            sandbox: SandboxState::resolve(
                SandboxChoice::Named(Sandbox::Off),
                &Probe::detect(),
                None,
                &[],
            ),
            ..shell_config(&[])
        },
    );
    let marker = format!("tongs-pkill-{}", std::process::id());
    let report = rig
        .run(json!({"command": format!("pkill {ANCESTORS_TOO}-f {marker}; echo survived")}))
        .await;
    assert_eq!(
        report.output.head, "survived\n",
        "the shell tongs starts does not carry the command in its argv, so pkill cannot match it: {report:?}"
    );
}

#[tokio::test]
async fn a_command_a_signal_kills_ends_as_the_same_sh_dash_c_ends() {
    use std::os::unix::process::ExitStatusExt as _;
    let rig = Rig::new("as_sh_ends");
    for script in ["sh -c 'kill -9 $$'", "true; sh -c 'kill -9 $$'"] {
        let direct = std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .output()
            .expect("sh runs");
        let expected = match (direct.status.code(), direct.status.signal()) {
            (Some(code), _) => Ended::Exited { code },
            (_, Some(signal)) => Ended::Signaled { signal },
            (None, None) => panic!("a status is a code or a signal"),
        };
        let report = rig.run(json!({ "command": script })).await;
        assert_eq!(
            (report.ended, report.output.head.is_empty()),
            (expected, direct.stderr.is_empty()),
            "{script:?} ends as `sh -c` ends it, with sh's line or without: {report:?}"
        );
    }
}

#[tokio::test]
async fn the_command_text_reaches_sh_whole_and_leaves_nothing_in_the_environment() {
    let rig = Rig::new("script_whole");
    assert_eq!(
        rig.text("echo \"$0\" $# 'a  b'; env | grep -c TONGS_COMMAND; exit 7")
            .await,
        "exit_code: 7\n/bin/sh 0 a  b\n0\n",
        "$0 and $# are those of sh -c, quoting is the shell's, and the variable that carried the text is gone"
    );
}

#[tokio::test]
async fn the_working_directory_is_the_work_folder_or_a_folder_inside_it() {
    let rig = Rig::new("cwd_inside");
    rig.dir.dir("sub/deeper");
    let root = rig.dir.path().to_str().expect("utf-8").to_owned();
    assert_eq!(
        rig.text("pwd -P").await,
        format!("exit_code: 0\n{root}\n"),
        "no cwd: the first granted root"
    );
    let sub = rig
        .run(json!({"command": "pwd -P", "cwd": "sub/deeper"}))
        .await
        .render();
    assert_eq!(
        sub,
        format!("exit_code: 0\n{root}/sub/deeper\n"),
        "cwd names a folder inside the root"
    );
    let absolute = rig.dir.join("sub");
    let abs = rig
        .run(json!({"command": "pwd -P", "cwd": absolute.to_str().expect("utf-8")}))
        .await
        .render();
    assert_eq!(
        abs,
        format!("exit_code: 0\n{root}/sub\n"),
        "an absolute cwd inside a root is fine"
    );
}

#[tokio::test]
async fn a_working_directory_outside_every_root_is_refused_at_the_plan() {
    let rig = Rig::new("cwd_outside");
    rig.dir.dir("proj");
    rig.dir.dir("elsewhere");
    rig.dir.link("proj/escape", rig.dir.join("elsewhere"));
    let narrow = Rig::with("cwd_outside_narrow", shell_config(&[]));
    drop(narrow);
    let work = WorkFolder::new([rig.dir.join("proj")]).expect("grant proj");
    let cx = ToolCx::new(work, std::sync::Arc::new(LocalExecutor::new(TEST_GRACE)))
        .with_shell(shell_config(&[]));
    for cwd in ["..", "../elsewhere", "escape", "/"] {
        let error = rig
            .tool
            .plan(&json!({"command": "pwd", "cwd": cwd}).to_string(), &cx)
            .expect_err("outside");
        assert_eq!(
            error.name(),
            "outside_work_folder",
            "cwd {cwd:?} is refused when the plan is made, before any approval"
        );
    }
}

#[tokio::test]
async fn a_working_directory_that_is_a_file_or_missing_is_named_at_the_run() {
    let rig = Rig::new("cwd_not_dir");
    rig.dir.file("file.txt", "x");
    for (cwd, name) in [("file.txt", "not_a_directory"), ("missing", "not_found")] {
        let plan = rig
            .plan(&json!({"command": "pwd", "cwd": cwd}))
            .expect("a place inside the folder plans");
        let error = rig
            .tool
            .execute(&plan, &rig.cx, &CancellationToken::new())
            .await
            .expect_err("cannot run there");
        assert_eq!(error.name(), name, "cwd {cwd:?}");
    }
}

#[tokio::test]
async fn a_working_directory_swapped_for_a_link_after_the_plan_is_refused_at_the_run() {
    let rig = Rig::new("cwd_swap");
    rig.dir.dir("outside");
    let work = WorkFolder::new([rig.dir.join("proj")].iter().inspect(|path| {
        fs::create_dir_all(path).expect("create proj");
    }))
    .expect("grant proj");
    fs::create_dir_all(rig.dir.join("proj/sub")).expect("create sub");
    let cx = ToolCx::new(work, std::sync::Arc::new(LocalExecutor::new(TEST_GRACE)))
        .with_shell(shell_config(&[]));
    let plan = rig
        .tool
        .plan(
            &json!({"command": "echo ran > marker.txt", "cwd": "sub"}).to_string(),
            &cx,
        )
        .expect("plans");
    fs::remove_dir(rig.dir.join("proj/sub")).expect("remove sub");
    rig.dir.link("proj/sub", rig.dir.join("outside"));
    let error = rig
        .tool
        .execute(&plan, &cx, &CancellationToken::new())
        .await
        .expect_err("sub now leads out");
    assert_eq!(
        error.name(),
        "outside_work_folder",
        "the run resolves cwd again and refuses it"
    );
    assert!(
        !rig.dir.join("outside/marker.txt").exists(),
        "the command never started"
    );
}

#[tokio::test]
async fn standard_input_is_closed() {
    let rig = Rig::new("stdin_closed");
    let report = rig
        .run(json!({"command": "cat; echo after-cat", "timeout_s": 10}))
        .await;
    assert_eq!(
        report.render(),
        "exit_code: 0\nafter-cat\n",
        "cat saw the end of its input and the command was not ended by the timeout"
    );
    assert_eq!(
        rig.text("read line; echo \"status=$?\"").await,
        "exit_code: 0\nstatus=1\n",
        "read hits the end of input"
    );
}

#[tokio::test]
async fn a_descriptor_the_host_was_started_with_does_not_reach_the_command_once_the_host_marks_them()
 {
    let rig = Rig::new("fd_inherited");
    let null = fs::File::open("/dev/null").expect("open /dev/null");
    let held = rustix::io::fcntl_dupfd_cloexec(&null, 200).expect("a copy at 200 or above");
    rustix::io::fcntl_setfd(&held, rustix::io::FdFlags::empty()).expect("clear its close-on-exec");
    let number = held.as_raw_fd();
    tongs_core::inherit::mark_inherited_descriptors();
    assert_eq!(
        rig.text(&format!(
            "for n in 2 {number}; do [ -e /dev/fd/$n ] && echo \"$n open\" || echo \"$n closed\"; done"
        ))
        .await,
        format!("exit_code: 0\n2 open\n{number} closed\n"),
        "the command has its standard streams and not the descriptor the host was started with"
    );
    assert!(
        rustix::io::fcntl_getfd(&held).is_ok(),
        "the descriptor stays open in the host: only the command loses it"
    );
}

#[tokio::test]
#[expect(
    clippy::disallowed_methods,
    reason = "R18: a live test reads one variable of its own process to prove the child does not inherit it"
)]
async fn the_child_gets_only_the_listed_environment() {
    let manifest =
        std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets this variable in the test process");
    assert!(
        !manifest.is_empty(),
        "the variable the test depends on is set here, so its absence below means something"
    );
    let rig = Rig::with("env_listed", shell_config(&[("FIXED", "1")]));
    assert_eq!(
        rig.text("echo \"$PATH|$FIXED|${CARGO_MANIFEST_DIR-unset}|${CARGO_TARGET_TMPDIR-unset}|${USER-unset}\"").await,
        format!("exit_code: 0\n{TEST_PATH}|1|unset|unset|unset\n"),
        "the listed variables with their values, and nothing inherited from this process"
    );
}

#[test]
fn the_environment_lists_names_apart_from_values() {
    let env = ShellEnv::new([("TOKEN", "secret-value"), ("PATH", "/usr/bin")]);
    assert_eq!(
        env.names().collect::<Vec<_>>(),
        ["PATH", "TOKEN"],
        "names, in order, for a policy entry"
    );
    assert!(
        env.names().all(|name| !name.contains("secret")),
        "a value never appears among the names"
    );
}

#[tokio::test]
async fn the_timeout_is_never_above_the_hosts_limit() {
    let config = ShellConfig {
        default_timeout: Millis::new(5_000),
        max_timeout: Millis::new(1_000),
        ..shell_config(&[])
    };
    let rig = Rig::with("timeout_clamp", config);
    let report = rig
        .run(json!({"command": "echo before; sleep 300", "timeout_s": 3600}))
        .await;
    assert_eq!(report.ended, Ended::TimedOut, "the command was ended");
    assert_eq!(
        report.timeout,
        Millis::new(1_000),
        "at the host's limit, not at the hour the call asked for"
    );
    assert_eq!(
        report.clamped_from,
        Some(Millis::new(3_600_000)),
        "and the report remembers what was asked"
    );
    // RE-PIN(2026-12-13): a result that ended on the timeout ends with the line that names which limit it was and what
    // to do next, so a model that ran into the longest limit is told to split the job. Red before the change: nothing
    // followed "before\n". Every line it had is still there, in its place.
    // RE-PIN(2026-12-17): the line at the longest limit also gives the way to leave the job running, which only a result
    // whose background job had been stopped gave. Red before the change: the line ended at "finish in time.".
    // RE-PIN(2026-12-18): that way is `run_in_background`, no longer a `perl … setsid` line to copy.
    assert_eq!(
        report.render(),
        "exit_code: none (timed_out after 1 s; the command and the processes it started were ended)\nnote: timeout_s 3600 s is above the limit; 1 s was used\nbefore\nnote: 1 s is the longest a command may run. Split the job into steps that each finish in time, or start it with run_in_background and look at its log in later calls.\n",
        "the result says so, in bytes that do not change"
    );
    let default = rig.run(json!({"command": "true"})).await;
    assert_eq!(
        default.timeout,
        Millis::new(1_000),
        "a default above the limit is cut to it too"
    );
    assert_eq!(
        default.clamped_from, None,
        "and nothing was asked, so nothing is reported as cut"
    );
    let below = rig.run(json!({"command": "true", "timeout_s": 1})).await;
    assert_eq!(
        (below.timeout, below.clamped_from),
        (Millis::new(1_000), None),
        "a timeout inside the limit is used as asked"
    );
}

#[tokio::test]
async fn a_timeout_ends_the_command_and_keeps_its_output_so_far() {
    let config = ShellConfig {
        default_timeout: Millis::new(400),
        ..shell_config(&[])
    };
    let rig = Rig::with("timeout_ends", config);
    let report = rig
        .run(json!({"command": "echo started; echo oops >&2; sleep 300"}))
        .await;
    assert_eq!(report.ended, Ended::TimedOut, "timed_out is named");
    // RE-PIN(2026-12-13): as above: the result ends with which limit it was (here the default, since the call named
    // none) and what to do next. Red before the change: the result ended at "oops\n".
    assert_eq!(
        report.render(),
        "exit_code: none (timed_out after 400 ms; the command and the processes it started were ended)\nstarted\noops\nnote: no timeout_s was given, so the default of 400 ms ended it. A command that needs longer takes timeout_s, up to 600 s; a job that needs more than that must be split into steps that each finish in time.\n",
        "no exit code, the reason in its place, what was written before the end, and which limit it was"
    );
}

#[tokio::test]
async fn a_timeout_the_call_asked_for_is_named_as_the_calls_own_with_the_longest_it_may_ask() {
    let rig = Rig::new("timeout_asked");
    let report = rig
        .run(json!({"command": "echo one; sleep 300", "timeout_s": 1}))
        .await;
    assert_eq!(
        report.limit,
        Limit::Asked {
            ceiling: Millis::new(600_000)
        },
        "below the host's longest, so a longer timeout_s is possible"
    );
    assert_eq!(
        report.render(),
        "exit_code: none (timed_out after 1 s; the command and the processes it started were ended)\none\nnote: the timeout_s of 1 s ended it. A command that needs longer takes a larger timeout_s, up to 600 s; a job that needs more than that must be split into steps that each finish in time.\n",
        "the limit that ended it, the output so far, the longest a call may ask, and the way past it"
    );
}

#[tokio::test]
async fn a_default_that_is_the_longest_allowed_is_named_as_the_longest_and_a_silent_command_still_ends_its_line()
 {
    let config = ShellConfig {
        default_timeout: Millis::new(700),
        max_timeout: Millis::new(700),
        ..shell_config(&[])
    };
    let rig = Rig::with("timeout_default_is_longest", config);
    let report = rig.run(json!({"command": "sleep 300"})).await;
    assert_eq!(report.limit, Limit::Ceiling, "the default is the longest");
    assert_eq!(
        report.render(),
        "exit_code: none (timed_out after 700 ms; the command and the processes it started were ended)\n(no output)\nnote: 700 ms is the longest a command may run. Split the job into steps that each finish in time, or start it with run_in_background and look at its log in later calls.\n",
        "no output reads as (no output), and the note is a line of its own"
    );
    let above = rig
        .run(json!({"command": "sleep 300", "timeout_s": 1}))
        .await;
    assert_eq!(
        (above.timeout, above.limit, above.clamped_from),
        (Millis::new(700), Limit::Ceiling, Some(Millis::new(1_000))),
        "a timeout_s above the longest is cut to it, and the report remembers what was asked"
    );
}

#[tokio::test]
async fn a_command_that_ended_on_its_own_is_told_nothing_of_limits() {
    let rig = Rig::new("timeout_not_reached");
    assert_eq!(
        rig.text("echo done").await,
        "exit_code: 0\ndone\n",
        "no timeout, no note"
    );
    let failed = rig.run(json!({"command": "echo no; exit 3"})).await;
    assert_eq!(
        failed.render(),
        "exit_code: 3\nno\n",
        "a failing exit is not a timeout, so no note"
    );
    let ended = rig
        .run(json!({"command": "echo a; sleep 300", "timeout_s": 1}))
        .await;
    assert_eq!(
        ended.output_text(),
        "a\n",
        "the output a person's line keeps (the command's note) is the command's own bytes, no advice"
    );
}

#[test]
fn the_tools_description_names_the_limits_a_call_gets_by_default() {
    let config = shell_config(&[]);
    let tool = ShellTool::for_model().expect("the built-in spec is valid");
    let description = tool.spec().description();
    let (default, longest) = (config.default_timeout.words(), config.max_timeout.words());
    assert!(
        description.contains(&format!(
            "A command with no timeout_s is ended after {default} and none runs longer than {longest}. "
        )),
        "the default and the longest, in one sentence: {description}"
    );
    assert!(
        description.contains(
            "For a server or a longer job, end the command with & or set run_in_background"
        ),
        "and what to do past it: {description}"
    );
    assert!(
        !description.contains("poll"),
        "a job's end is told, so the tool never tells a model to poll for it: {description}"
    );
}

#[tokio::test]
async fn a_timeout_ends_the_whole_process_group_and_the_grandchild_is_gone() {
    let config = ShellConfig {
        default_timeout: Millis::new(1_000),
        ..shell_config(&[])
    };
    let rig = Rig::with("timeout_group", config);
    let report = rig.run(json!({"command": SLEEPER})).await;
    assert_eq!(
        report.ended,
        Ended::TimedOut,
        "the wait never ends by itself"
    );
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "the sleeper the command started (pid {pid}) was ended with its group"
    );
}

#[tokio::test]
async fn cancel_ends_the_whole_process_group_and_returns_what_was_written() {
    let rig = Rig::new("cancel_group");
    let plan = rig
        .plan(&json!({"command": format!("echo working; {SLEEPER}")}))
        .expect("plans");
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let pid_file = rig.dir.join("gc.pid");
    let (result, ()) = tokio::join!(
        bounded(
            "the cancelled command",
            rig.tool.execute(&plan, &rig.cx, &cancel)
        ),
        async move {
            pid_in(&pid_file).await;
            trigger.cancel();
        }
    );
    let report = result.expect("a cancelled command still reports");
    assert_eq!(report.ended, Ended::Cancelled, "cancelled is named");
    assert_eq!(
        report.render(),
        "exit_code: none (cancelled; the command and the processes it started were ended)\nworking\n",
        "no exit code, the reason, and the output so far"
    );
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "the grandchild (pid {pid}) is gone"
    );
}

#[tokio::test]
async fn the_tool_run_turns_a_cancel_into_a_named_error_that_carries_the_partial_output() {
    let rig = Rig::new("cancel_error");
    let plan = rig
        .plan(&json!({"command": format!("echo partial; {SLEEPER}")}))
        .expect("plans");
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let pid_file = rig.dir.join("gc.pid");
    let (result, ()) = tokio::join!(
        bounded("the cancelled call", rig.tool.run(plan, &rig.cx, &cancel)),
        async move {
            pid_in(&pid_file).await;
            trigger.cancel();
        }
    );
    let error = result.expect_err("cancelled");
    assert_eq!(error.name(), "cancelled", "the loop sees a cancelled call");
    let ToolError::Cancelled {
        partial: Some(output),
    } = error
    else {
        panic!("the partial output is kept")
    };
    assert!(
        output.text().ends_with("partial\n"),
        "the partial output is what was written: {:?}",
        output.text()
    );
}

#[tokio::test]
async fn dropping_the_call_kills_the_group_through_its_guard() {
    let rig = Rig::new("drop_group");
    let plan = rig.plan(&json!({"command": SLEEPER})).expect("plans");
    let cancel = CancellationToken::new();
    let pid_file = rig.dir.join("gc.pid");
    let mut call = Box::pin(rig.tool.execute(&plan, &rig.cx, &cancel));
    let pid = tokio::select! {
        _ = &mut call => panic!("the command waits forever, so it cannot finish"),
        pid = pid_in(&pid_file) => pid,
    };
    assert!(
        running(pid),
        "the sleeper (pid {pid}) is running while the call is alive"
    );
    drop(call);
    assert!(
        gone_within_5s(pid).await,
        "the future was dropped and the group with it (pid {pid})"
    );
}

#[tokio::test]
async fn terminate_comes_before_kill_so_a_command_can_clean_up() {
    let rig = Rig::new("term_first");
    let command = "trap 'echo cleaned > term.txt; exit 0' TERM; sleep 300 & echo $! > gc.pid; wait";
    let plan = rig.plan(&json!({"command": command})).expect("plans");
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let pid_file = rig.dir.join("gc.pid");
    let (result, ()) = tokio::join!(
        bounded(
            "the cancelled command",
            rig.tool.execute(&plan, &rig.cx, &cancel)
        ),
        async move {
            pid_in(&pid_file).await;
            trigger.cancel();
        }
    );
    assert_eq!(
        result.expect("reports").ended,
        Ended::Cancelled,
        "cancelled"
    );
    assert_eq!(
        fs::read_to_string(rig.dir.join("term.txt"))
            .expect("the handler ran")
            .trim(),
        "cleaned",
        "SIGTERM reached the command and its handler ran before any kill"
    );
}

#[tokio::test]
async fn a_command_that_ignores_terminate_is_killed_after_the_grace_period() {
    let rig = Rig::new("term_ignored");
    let command = "trap '' TERM; sleep 300 & echo $! > gc.pid; while :; do sleep 1; done";
    let plan = rig.plan(&json!({"command": command})).expect("plans");
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let pid_file = rig.dir.join("gc.pid");
    let (result, ()) = tokio::join!(
        tokio::time::timeout(
            Duration::from_secs(20),
            rig.tool.execute(&plan, &rig.cx, &cancel),
        ),
        async {
            pid_in(&pid_file).await;
            trigger.cancel();
        }
    );
    let report = result.expect("killed, not hung").expect("reports");
    assert_eq!(report.ended, Ended::Cancelled, "cancelled");
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "the sleeper that also ignored terminate is gone (pid {pid})"
    );
}

const LEFT_RUNNING: &str = "note: a background process was still running when the command ended and was stopped. Run the job in the foreground with a timeout_s that covers it, or with run_in_background to leave it running past the call.";

const DETACHED_JOB: &str = "perl -e 'use POSIX (); pipe(my $r, my $w); if (fork // exit 2) { close $w; <$r>; exit 0 } close $r; POSIX::setsid() or exit 3; print $w 1; close $w; exec @ARGV' sh -c 'sleep 1; echo done > detached.done' > job.log 2>&1";

#[tokio::test]
async fn a_command_that_leaves_a_background_process_does_not_keep_the_call_waiting() {
    let rig = Rig::new("background_left");
    let report = rig
        .run(json!({"command": "sleep 300 & echo $! > gc.pid; echo started", "timeout_s": 60}))
        .await;
    // RE-PIN(2026-12-13): issue #19: the result ended at "started\n", so a model took exit 0 for the job having started
    // while what the command left in its group had been killed with it. The red line before the re-pin: `left:
    // "exit_code: 0\nstarted\n"`.
    assert_eq!(
        report.render(),
        format!("exit_code: 0\nstarted\n{LEFT_RUNNING}\n"),
        "the main process's exit is the command's result, and its last line says what became of the rest"
    );
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "what the command left running was ended with it (pid {pid})"
    );
}

#[tokio::test]
async fn a_job_left_running_for_later_never_runs_and_the_result_says_it_was_stopped() {
    let rig = Rig::new("background_job");
    let report = rig
        .run(json!({"command": "(sleep 5; touch its.log) & echo $! > job.pid; echo started"}))
        .await;
    assert_eq!(
        report.render(),
        format!("exit_code: 0\nstarted\n{LEFT_RUNNING}\n"),
        "exit 0 is the shell's, and the result does not let it pass for the job having started"
    );
    let pid = pid_in(&rig.dir.join("job.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "the subshell (pid {pid}) was ended before its sleep did"
    );
    assert!(
        !rig.dir.join("its.log").exists(),
        "and with the subshell gone, the log it would have made is never made"
    );
}

#[tokio::test]
async fn parallel_nested_background_subshells_never_leave_a_grandchild_holding_output() {
    let mut set = tokio::task::JoinSet::new();
    for i in 0..12_usize {
        set.spawn(async move {
            let rig = Rig::new(&format!("background_job_parallel_{i}"));
            let report = rig
                .run(json!({"command": "(sleep 5; touch its.log) & echo $! > job.pid; echo started"}))
                .await;
            assert_eq!(
                report.render(),
                format!("exit_code: 0\nstarted\n{LEFT_RUNNING}\n"),
                "worker {i}: nested subshell must not survive SIGKILL and hold output open"
            );
            let pid = pid_in(&rig.dir.join("job.pid")).await;
            assert!(
                gone_within_5s(pid).await,
                "worker {i}: subshell (pid {pid}) was ended"
            );
            assert!(
                !rig.dir.join("its.log").exists(),
                "worker {i}: its.log must never be created"
            );
        });
    }
    while let Some(res) = set.join_next().await {
        res.expect("worker task did not panic");
    }
}

#[tokio::test]
async fn a_job_started_in_a_session_of_its_own_outlives_the_call_and_is_not_said_to_be_stopped() {
    let rig = Rig::new("background_detached");
    let plan = rig
        .plan(&json!({"command": DETACHED_JOB, "timeout_s": 60}))
        .expect("plans");
    let report = tokio::time::timeout(
        NEVER_ENDS,
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("the call ended by itself")
    .expect("the command ran");
    assert_eq!(
        report.render(),
        "exit_code: 0\n(no output)",
        "the job is left running on purpose, and nothing says a process was stopped"
    );
    assert!(
        report.output_end == OutputEnd::Closed,
        "the job writes to its log, so it does not hold the command's output"
    );
    file_exists(&rig.dir.join("detached.done")).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_member_that_exited_and_that_nobody_reaped_is_not_said_to_be_left_running() {
    use std::os::unix::process::CommandExt as _;
    let rig = Rig::new("zombie_member");
    let plan = rig
        .plan(&json!({"command": "echo $$ > group.pid; until [ -s zombie.pid ] && grep -q ') Z' /proc/$(cat zombie.pid)/stat; do sleep 0.01; done; echo over"}))
        .expect("plans");
    let cancel = CancellationToken::new();
    let call = tokio::time::timeout(NEVER_ENDS, rig.tool.execute(&plan, &rig.cx, &cancel));
    let joined = async {
        let group = pid_in(&rig.dir.join("group.pid")).await;
        let zombie = std::process::Command::new("true")
            .process_group(group)
            .spawn()
            .expect("a process joins the command's group");
        rig.dir.file("zombie.pid", &format!("{}\n", zombie.id()));
        zombie
    };
    let (report, _unreaped) = tokio::join!(call, joined);
    let report = report
        .expect("the call ended by itself")
        .expect("the command ran");
    // WHY: the red line before the change: the zombie kept `killpg(pgid, 0)` answering, so the result ended with
    // LEFT_RUNNING, as `tar xzf f | head` did under a PID 1 that never reaps.
    assert_eq!(
        report.render(),
        "exit_code: 0\nover\n",
        "a member that has exited is not a process left running, though nobody reaped it"
    );
}

#[tokio::test]
async fn nothing_a_command_leaves_behind_can_add_output_after_its_exit() {
    let rig = Rig::new("no_late_output");
    let mut command = start(
        &rig,
        TEST_GRACE,
        "(until [ -e go ]; do sleep 0.02; done; echo late) & echo $! > gc.pid; echo now",
    )
    .await;
    let (bytes, exit) = bounded("the exit", to_the_exit(command.as_mut())).await;
    rig.dir.file("go", "");
    assert_eq!(
        (bytes.as_slice(), exit),
        (b"now\n".as_slice(), ExitReport::Code(0)),
        "the result is what was written up to the exit: the same bytes on every run"
    );
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "the subshell that was waiting to print was ended with the exit (pid {pid})"
    );
}

const STRAY_WRITER: &str = r#"perl -e 'use POSIX (); POSIX::setsid(); open(my $f, ">", "stray.pid") or exit 2; print $f "$$\n"; close($f); $| = 1; my $block = "x" x 65536; while (1) { print $block }' &"#;

const STRAY_HOLDER: &str = r#"perl -e 'use POSIX (); POSIX::setsid(); open(my $f, ">", "stray.pid") or exit 2; print $f "$$\n"; close($f); sleep 300' &"#;

const UNTIL_THE_STRAY_LEFT: &str = "until [ -s stray.pid ]; do sleep 0.02; done";

const NEVER_ENDS: Duration = Duration::from_secs(15);

struct Stray {
    pid_file: PathBuf,
}

impl Stray {
    fn of(rig: &Rig) -> Self {
        Self {
            pid_file: rig.dir.join("stray.pid"),
        }
    }
}

impl Drop for Stray {
    fn drop(&mut self) {
        if let Ok(text) = fs::read_to_string(&self.pid_file)
            && let Ok(pid) = text.trim().parse::<i32>()
            && is_a_running_perl(pid)
        {
            // WHY: it may have gone since the check; then there is nothing to end.
            kill(Pid::from_raw(pid), Signal::SIGKILL).ok();
        }
    }
}

fn is_a_running_perl(pid: i32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=,comm=", "-p", &pid.to_string()])
        .env_clear()
        .env("PATH", TEST_PATH)
        .output()
        .expect("ps runs");
    let line = String::from_utf8_lossy(&out.stdout);
    let mut words = line.split_whitespace();
    matches!(
        (words.next(), words.next()),
        (Some(state), Some(program)) if !state.starts_with('Z') && program.contains("perl")
    )
}

#[tokio::test]
async fn a_writer_that_left_the_group_cannot_keep_the_call_from_ending() {
    let rig = Rig::new("stray_writer");
    let stray = Stray::of(&rig);
    let plan = rig
        .plan(&json!({"command": format!("{STRAY_WRITER} {UNTIL_THE_STRAY_LEFT}; exit 3"), "timeout_s": 60}))
        .expect("plans");
    let report = tokio::time::timeout(
        NEVER_ENDS,
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("the call ended by itself: a writer outside the group wrote for ever and the call read for ever")
    .expect("the command ran");
    assert_eq!(
        report.ended,
        Ended::Exited { code: 3 },
        "the main process's exit is the result, whatever still writes"
    );
    assert_eq!(
        report.output_end,
        OutputEnd::HeldOpen,
        "a writer outside the group still held the output when reading stopped"
    );
    assert!(
        report.render().ends_with(
            "\n[output may be incomplete: a process the command left behind still holds its output]"
        ),
        "and the model is told in the last line of the result"
    );
    let pid = pid_in(&stray.pid_file).await;
    assert!(
        gone_within_5s(pid).await,
        "the call closed the pipe, so the writer (pid {pid}) that went on writing got the broken pipe and died"
    );
}

const STRAY_THAT_WRITES_ON_COMMAND: &str = r#"perl -e 'use POSIX (); POSIX::setsid(); open(my $f, ">", "stray.pid") or exit 2; print $f "$$\n"; close($f); $SIG{PIPE} = "IGNORE"; $| = 1; select(undef, undef, undef, 0.02) until -e "go"; select(undef, undef, undef, 0.02) while print "x"; open(my $g, ">", "broken") or exit 3; close($g)' &"#;

#[tokio::test]
async fn the_end_of_the_drain_closes_the_read_end_so_a_writer_outside_the_group_is_told() {
    let rig = Rig::new("stray_told");
    let stray = Stray::of(&rig);
    let script = format!("{STRAY_THAT_WRITES_ON_COMMAND} {UNTIL_THE_STRAY_LEFT}; exit 3");
    let mut command = start(&rig, TEST_GRACE, &script).await;
    let (bytes, exit, output) = tokio::time::timeout(NEVER_ENDS, to_the_end(command.as_mut()))
        .await
        .expect("the command ended by itself: a writer outside the group only holds the output");
    assert_eq!(
        (bytes.as_slice(), exit, output),
        (b"".as_slice(), ExitReport::Code(3), OutputEnd::HeldOpen),
        "the main process's exit, no output, and the wait for the end ran out on the held pipe"
    );
    rig.dir.file("go", "");
    file_exists(&rig.dir.join("broken")).await;
    drop(stray);
}

#[tokio::test]
async fn a_command_with_no_writer_outside_its_group_reports_its_output_closed() {
    let rig = Rig::new("output_closed");
    let mut command = start(&rig, TEST_GRACE, "head -c 65536 /dev/zero; echo done").await;
    let (bytes, exit, output) = bounded("the exit", to_the_end(command.as_mut())).await;
    assert_eq!(
        (bytes.len(), exit, output),
        (65536 + 5, ExitReport::Code(0), OutputEnd::Closed),
        "every byte the command wrote, and nothing held the output after it"
    );
    assert_eq!(
        bytes.get(65536..),
        Some(b"done\n".as_slice()),
        "in the order it wrote them"
    );
}

#[tokio::test]
async fn a_writer_that_left_the_group_is_reported_held_open_at_the_exit() {
    let rig = Rig::new("stray_held_open");
    let stray = Stray::of(&rig);
    let script = format!("{STRAY_HOLDER} {UNTIL_THE_STRAY_LEFT}; echo done; exit 3");
    let mut command = start(&rig, TEST_GRACE, &script).await;
    let (bytes, exit, output) = tokio::time::timeout(NEVER_ENDS, to_the_end(command.as_mut()))
        .await
        .expect("the command ended by itself");
    assert_eq!(
        (bytes.as_slice(), exit, output),
        (
            b"done\n".as_slice(),
            ExitReport::Code(3),
            OutputEnd::HeldOpen
        ),
        "what the command wrote is all read, and the exit says something outside its group still held the output"
    );
    drop(stray);
}

#[tokio::test]
async fn a_cancel_that_comes_after_the_command_exited_leaves_the_exit_the_command_chose() {
    let rig = Rig::new("exit_then_cancel");
    let stray = Stray::of(&rig);
    let command =
        format!("echo $$ > main.pid; {STRAY_HOLDER} {UNTIL_THE_STRAY_LEFT}; echo done; exit 3");
    let plan = rig
        .plan(&json!({"command": command, "timeout_s": 60}))
        .expect("plans");
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let main_pid_file = rig.dir.join("main.pid");
    let (result, ()) = tokio::join!(
        tokio::time::timeout(NEVER_ENDS, rig.tool.execute(&plan, &rig.cx, &cancel)),
        async move {
            let main = pid_in(&main_pid_file).await;
            assert!(
                gone_within_5s(main).await,
                "the main process (pid {main}) exits once the stray left the group"
            );
            trigger.cancel();
        }
    );
    let report = result
        .expect("the call ended by itself")
        .expect("the command ran");
    assert_eq!(
        report.ended,
        Ended::Exited { code: 3 },
        "the command had exited before the cancel was acted on, so its own exit is the result"
    );
    assert_eq!(
        report.render(),
        "exit_code: 3\ndone\n[output may be incomplete: a process the command left behind still holds its output]",
        "and what it wrote is kept, with the line that says the stray still held the output"
    );
    drop(stray);
}

#[tokio::test]
async fn stdout_and_stderr_arrive_in_the_order_they_were_written() {
    let rig = Rig::new("arrival_order");
    let command =
        "echo 1-out; echo 2-err >&2; echo 3-out; echo 4-err >&2; echo 5-out; echo 6-err >&2";
    for round in 0..20 {
        assert_eq!(
            rig.text(command).await,
            "exit_code: 0\n1-out\n2-err\n3-out\n4-err\n5-out\n6-err\n",
            "round {round}: one stream, in the order written (not stdout first, then stderr)"
        );
    }
}

#[tokio::test]
async fn output_under_the_cap_is_whole_even_when_it_is_longer_than_half_of_it() {
    let config = ShellConfig {
        output_cap: Bytes::new(100),
        ..shell_config(&[])
    };
    let rig = Rig::with("cap_under", config);
    let line = "0123456789012345678901234567890123456789012345678901234567890123456789";
    assert_eq!(
        rig.text(&format!("echo {line}")).await,
        format!("exit_code: 0\n{line}\n"),
        "71 bytes of 100 are all shown"
    );
}

#[tokio::test]
async fn output_over_the_cap_keeps_head_and_tail_and_names_the_dropped_bytes() {
    let config = ShellConfig {
        output_cap: Bytes::new(100),
        ..shell_config(&[])
    };
    let rig = Rig::with("cap_over", config);
    let command = "i=1; while [ $i -le 1000 ]; do echo \"line $i\"; i=$((i+1)); done";
    let report = rig.run(json!({"command": command})).await;
    assert_eq!(
        report.output.total_bytes, 8893,
        "9 lines of 7 bytes, 90 of 8, 900 of 9 and `line 1000` of 10"
    );
    assert_eq!(
        report.output.head.len() + report.output.tail.len(),
        100,
        "100 bytes are kept"
    );
    assert_eq!(report.output.dropped_bytes, 8793, "and the rest is counted");
    let text = report.render();
    assert!(
        text.starts_with("exit_code: 0\nline 1\nline 2\nline 3\n"),
        "the head is the start of the output: {text:?}"
    );
    assert!(
        text.ends_with("line 999\nline 1000\n"),
        "the tail is the end of the output: {text:?}"
    );
    assert!(
        text.contains("\n[... 8793 of 8893 output bytes not shown ...]\n"),
        "the marker names how many bytes and of how many: {text:?}"
    );
    let again = rig.run(json!({"command": command})).await.render();
    assert_eq!(text, again, "the same command gives the same bytes");
}

#[tokio::test]
async fn output_that_is_not_utf8_is_replaced_and_the_result_says_so() {
    let rig = Rig::new("invalid_utf8");
    assert_eq!(
        rig.text("printf 'ok \\377 end\\n'").await,
        "exit_code: 0\nok \u{fffd} end\n[output had bytes that are not valid UTF-8; they are shown as U+FFFD]",
        "the bad byte is U+FFFD and the flag is in the text"
    );
    let report = rig.run(json!({"command": "printf 'ok \\377'"})).await;
    assert!(
        report.output.invalid_utf8,
        "the typed report carries the flag"
    );
    assert_eq!(
        rig.text("printf 'caf\\303\\251\\n'").await,
        "exit_code: 0\ncaf\u{e9}\n",
        "a valid multi-byte character is shown as it is and is not flagged"
    );
}

#[tokio::test]
async fn a_failed_command_hands_a_person_its_last_lines_and_the_model_the_text_it_always_got() {
    let rig = Rig::new("said");
    let run = |command: &str| {
        let plan = rig
            .plan(&json!({"command": command}))
            .expect("the call plans");
        let cancel = CancellationToken::new();
        let (tool, cx) = (&rig.tool, &rig.cx);
        async move {
            tool.run(plan, cx, &cancel)
                .await
                .expect("the command ran and returned")
        }
    };
    let failed = run("echo 'making x'; echo 'cp: cannot create x: No such file' >&2; exit 3").await;
    assert_eq!(
        failed.said(),
        &Said::Line("making x\ncp: cannot create x: No such file".into()),
        "a person reads the last lines the command wrote"
    );
    assert_eq!(
        failed.text(),
        "exit_code: 3\nmaking x\ncp: cannot create x: No such file\n",
        "the model's text is what it was: the whole output, no said line in it"
    );
    assert_eq!(failed.exit(), Some(3));
    let passed = run("echo 'warning: slow' >&2; exit 0").await;
    assert_eq!(passed.said(), &Said::Nothing, "a success says nothing");
    let silent = run("exit 1").await;
    assert_eq!(silent.said(), &Said::Nothing, "no output, no line to say");
    assert_eq!(silent.text(), "exit_code: 1\n(no output)");
}

#[tokio::test]
async fn the_exit_is_always_in_the_result_and_the_result_leads_with_it() {
    let rig = Rig::new("exit_code");
    assert_eq!(
        rig.text("true").await,
        "exit_code: 0\n(no output)",
        "success with no output says so"
    );
    assert_eq!(
        rig.text("exit 3").await,
        "exit_code: 3\n(no output)",
        "a failure's code"
    );
    assert_eq!(
        rig.text("echo to-stderr >&2; exit 7").await,
        "exit_code: 7\nto-stderr\n",
        "the code and the output"
    );
    assert!(
        rig.text("no_such_program_for_this_test")
            .await
            .starts_with("exit_code: 127\n"),
        "the shell's not-found code"
    );
    assert_eq!(
        rig.text("kill -9 $$").await,
        "exit_code: 137 (killed by signal 9)\n(no output)",
        "a signal is named with the shell convention 128 + n"
    );
    let timed = Rig::with(
        "exit_code_timeout",
        ShellConfig {
            default_timeout: Millis::new(300),
            ..shell_config(&[])
        },
    );
    assert!(
        timed
            .text("sleep 300")
            .await
            .starts_with("exit_code: none (timed_out after 300 ms"),
        "even a timeout has the line"
    );
}

#[tokio::test]
async fn the_plan_has_one_process_effect_with_the_command_exactly_as_received() {
    let rig = Rig::new("plan_effect");
    let command = "  echo   spaced  \n";
    let plan = rig
        .plan(&json!({"command": command, "cwd": "."}))
        .expect("plans");
    let tongs_core::tools::Effect::Process {
        command: planned,
        cwd,
        ..
    } = plan.effects().first().expect("one effect")
    else {
        panic!("the effect is a process: {:?}", plan.effects());
    };
    assert_eq!(plan.effects().len(), 1, "exactly one effect");
    assert_eq!(planned, command, "the command is not trimmed or rewritten");
    assert_eq!(
        cwd.as_path(),
        rig.dir.path(),
        "and the directory is where it will start"
    );
}

#[tokio::test]
async fn bad_shell_arguments_are_named_before_anything_runs() {
    let rig = Rig::new("bad_args");
    for (args, want) in [
        (json!({"command": ""}), "command is empty"),
        (json!({"command": "  \n"}), "command is empty"),
        (
            json!({"command": "true", "timeout_s": 0}),
            "timeout_s must be at least 1",
        ),
    ] {
        let error = rig.plan(&args).expect_err("refused");
        assert_eq!(error.name(), "bad_arguments", "{args}");
        assert!(
            error.for_model().contains(want),
            "{args}: {}",
            error.for_model()
        );
    }
    let negative = rig
        .plan(&json!({"command": "true", "timeout_s": -5}))
        .expect_err("a negative timeout");
    assert_eq!(
        negative.name(),
        "bad_arguments",
        "a negative number is not a timeout"
    );
}

#[tokio::test]
async fn the_local_executor_names_what_it_cannot_start() {
    let rig = Rig::new("executor_errors");
    let executor = LocalExecutor::new(TEST_GRACE);
    let cwd = rig.cx.work().resolve(".").expect("the root");
    let missing = ExecRequest {
        argv: vec!["/no/such/program".to_owned()],
        cwd: cwd.clone(),
        env: ShellEnv::default().into(),
        confine: Confine::Unconfined,
    };
    let error = executor.spawn(&missing).await.err().expect("not found");
    assert!(
        matches!(&error, ExecError::Spawn { program, kind } if program == "/no/such/program" && *kind == std::io::ErrorKind::NotFound),
        "spawn_failed with the program and the kind: {error:?}"
    );
    let empty = ExecRequest {
        argv: Vec::new(),
        cwd,
        env: ShellEnv::default().into(),
        confine: Confine::Unconfined,
    };
    assert_eq!(
        executor.spawn(&empty).await.err().expect("empty"),
        ExecError::EmptyCommand,
        "no program is named"
    );
}

#[tokio::test]
async fn a_finished_command_says_so_if_asked_again() {
    let rig = Rig::new("executor_finished");
    let executor = LocalExecutor::new(TEST_GRACE);
    let cwd = rig.cx.work().resolve(".").expect("the root");
    let request = ExecRequest {
        argv: vec!["/bin/sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
        cwd,
        env: ShellEnv::new([("PATH", TEST_PATH)]).into(),
        confine: Confine::Unconfined,
    };
    let mut running = executor.spawn(&request).await.expect("starts");
    let mut seen = Vec::new();
    loop {
        match running.next().await.expect("next") {
            tongs_core::tools::Event::Output(bytes) => seen.extend(bytes),
            tongs_core::tools::Event::Exited { exit, output, .. } => {
                assert_eq!(exit, tongs_core::tools::ExitReport::Code(0), "exit code 0");
                assert_eq!(
                    output,
                    OutputEnd::Closed,
                    "nothing outside the command held the output, so it was read to its end"
                );
                break;
            }
        }
    }
    assert_eq!(seen, b"hi\n", "the output came before the exit");
    assert_eq!(
        running.next().await.expect_err("nothing follows the exit"),
        ExecError::Finished,
        "named, not a hang"
    );
}

async fn start(rig: &Rig, grace: Millis, script: &str) -> Box<dyn RunningCommand> {
    let request = ExecRequest {
        argv: vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()],
        cwd: rig.cx.work().resolve(".").expect("the root"),
        env: ShellEnv::new([("PATH", TEST_PATH)]).into(),
        confine: Confine::Unconfined,
    };
    LocalExecutor::new(grace)
        .spawn(&request)
        .await
        .expect("starts")
}

async fn to_the_end(command: &mut dyn RunningCommand) -> (Vec<u8>, ExitReport, OutputEnd) {
    let mut seen = Vec::new();
    loop {
        match command.next().await.expect("next") {
            Event::Output(bytes) => seen.extend(bytes),
            Event::Exited { exit, output, .. } => return (seen, exit, output),
        }
    }
}

async fn to_the_exit(command: &mut dyn RunningCommand) -> (Vec<u8>, ExitReport) {
    let (seen, exit, _) = to_the_end(command).await;
    (seen, exit)
}

const SIGTERM: i32 = 15;

const SURVIVOR: &str = "(trap '' TERM; : > ready; exec sleep 300) & until [ -e ready ]; do sleep 0.02; done; echo $$ > main.pid; echo $! > gc.pid; wait";

const SURVIVOR_AFTER_THE_OUTPUT_CLOSED: &str = "(trap '' TERM; : > ready; exec sleep 300 >&- 2>&-) & until [ -e ready ]; do sleep 0.02; done; echo $$ > main.pid; echo $! > gc.pid; exec >&- 2>&-; wait";

const SLEEPER_AFTER_THE_OUTPUT_CLOSED: &str =
    "sleep 300 >&- 2>&- & P=$!; exec >&- 2>&-; echo $P > gc.pid; wait";

async fn cut_off_end_after_the_main_process_exits(command: &mut dyn RunningCommand, main: i32) {
    let mut end = std::pin::pin!(command.end());
    assert!(
        !polled_to_the_end(end.as_mut()).await,
        "`end` waits for the main process after it sent terminate"
    );
    assert!(
        gone_within_5s(main).await,
        "the main process (pid {main}) died of the terminate"
    );
    assert!(
        !polled_to_the_end(end.as_mut()).await,
        "`end` reaped the main process and waits on, because a grandchild ignores terminate"
    );
}

async fn polled_to_the_end<F: std::future::Future + ?Sized>(future: std::pin::Pin<&mut F>) -> bool {
    tokio::select! {
        biased;
        _ = future => true,
        () = std::future::ready(()) => false,
    }
}

#[tokio::test]
async fn a_cut_off_end_leaves_no_group_member_alive_after_the_exit_while_output_flows() {
    let rig = Rig::new("end_cut_off_streaming");
    let mut command = start(&rig, Millis::new(5_000), SURVIVOR).await;
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    let main = pid_in(&rig.dir.join("main.pid")).await;
    cut_off_end_after_the_main_process_exits(command.as_mut(), main).await;
    assert!(
        running(pid),
        "terminate was sent and the grandchild ignores it: the kill waits for the grace, which was cut off"
    );
    let (_, exit) = bounded("the exit", to_the_exit(command.as_mut())).await;
    assert_eq!(
        exit,
        ExitReport::Signal(SIGTERM),
        "the main process died of the terminate the cut-off `end` sent"
    );
    assert!(
        gone_within_5s(pid).await,
        "a delivered exit means the group is ended, however the earlier `end` stopped; the survivor (pid {pid}) still runs"
    );
}

#[tokio::test]
async fn a_cut_off_end_leaves_no_group_member_alive_after_the_exit_once_output_closed() {
    let rig = Rig::new("end_cut_off_waiting");
    let mut command = start(&rig, Millis::new(5_000), SURVIVOR_AFTER_THE_OUTPUT_CLOSED).await;
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    let main = pid_in(&rig.dir.join("main.pid")).await;
    cut_off_end_after_the_main_process_exits(command.as_mut(), main).await;
    let (bytes, exit) = bounded("the exit", to_the_exit(command.as_mut())).await;
    assert_eq!(
        (bytes.as_slice(), exit),
        (b"".as_slice(), ExitReport::Signal(SIGTERM)),
        "no output, and the main process died of the terminate"
    );
    assert!(
        gone_within_5s(pid).await,
        "a delivered exit means the group is ended, however the earlier `end` stopped; the survivor (pid {pid}) still runs"
    );
}

#[tokio::test]
async fn when_end_returns_no_member_of_the_group_is_left_alive() {
    let rig = Rig::new("end_returns_group_ended");
    let mut command = start(&rig, TEST_GRACE, SURVIVOR).await;
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert_eq!(
        bounded("the end", command.end()).await,
        Ok(EndOutcome::Signalled),
        "the main process was running, so the end signalled it"
    );
    assert!(
        gone_within_5s(pid).await,
        "the survivor that ignored terminate (pid {pid}) was killed by the end of the grace, before `next` was asked"
    );
}

const WINDS_DOWN_AFTER_THE_MAIN_PROCESS: &str = "(trap 'sleep 0.05; : > cleaned; exit 0' TERM; : > ready; while :; do sleep 0.02; done) & until [ -e ready ]; do sleep 0.02; done; wait";

#[tokio::test]
async fn members_of_the_group_get_the_grace_to_wind_down_after_the_main_process_exits() {
    let rig = Rig::new("group_winds_down");
    let mut command = start(&rig, Millis::new(5_000), WINDS_DOWN_AFTER_THE_MAIN_PROCESS).await;
    file_exists(&rig.dir.join("ready")).await;
    bounded("the end", command.end())
        .await
        .expect("the group ends");
    assert!(
        rig.dir.join("cleaned").exists(),
        "`end` returned only once the group was empty, so the grandchild finished its handler before any kill"
    );
    let (_, exit) = bounded("the exit", to_the_exit(command.as_mut())).await;
    assert_eq!(
        exit,
        ExitReport::Signal(SIGTERM),
        "the main process died of the terminate"
    );
}

const CLOSES_ITS_OUTPUT_THEN_WAITS: &str =
    "exec >&- 2>&-; : > closed; until [ -e go ]; do sleep 0.02; done; exit 3";

#[tokio::test]
async fn a_command_that_closes_its_output_early_is_waited_for_and_its_exit_is_reported() {
    let rig = Rig::new("output_closed_early");
    let mut command = start(&rig, TEST_GRACE, CLOSES_ITS_OUTPUT_THEN_WAITS).await;
    let ((bytes, exit), ()) =
        tokio::join!(bounded("the exit", to_the_exit(command.as_mut())), async {
            file_exists(&rig.dir.join("closed")).await;
            rig.dir.file("go", "");
        });
    assert!(bytes.is_empty(), "nothing was written: {bytes:?}");
    assert_eq!(
        exit,
        ExitReport::Code(3),
        "the exit code of the exit that came after the output was closed"
    );
}

#[tokio::test]
async fn the_main_processs_exit_ends_the_group_also_when_the_output_closed_first() {
    let rig = Rig::new("reaped_after_output_closed");
    let mut command = start(
        &rig,
        TEST_GRACE,
        "sleep 300 >&- 2>&- & echo $! > gc.pid; exec >&- 2>&-; : > closed; until [ -e go ]; do sleep 0.02; done",
    )
    .await;
    let ((_, exit), ()) = tokio::join!(bounded("the exit", to_the_exit(command.as_mut())), async {
        file_exists(&rig.dir.join("closed")).await;
        rig.dir.file("go", "");
    });
    assert_eq!(exit, ExitReport::Code(0), "the main process ran to its end");
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "what the command left running was ended with it (pid {pid}), while the command is still held"
    );
}

#[tokio::test]
async fn ending_a_command_whose_output_closed_ends_its_group_and_reports_the_exit() {
    let rig = Rig::new("end_after_output_closed");
    let mut command = start(&rig, TEST_GRACE, SLEEPER_AFTER_THE_OUTPUT_CLOSED).await;
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    bounded("the end", command.end())
        .await
        .expect("the group ends");
    let (_, exit) = bounded("the exit", to_the_exit(command.as_mut())).await;
    assert_eq!(
        exit,
        ExitReport::Signal(SIGTERM),
        "the main process died of the terminate"
    );
    assert!(
        gone_within_5s(pid).await,
        "the sleeper (pid {pid}) was ended with its group"
    );
}

#[tokio::test]
async fn output_written_while_a_command_is_ended_is_still_delivered_before_its_exit() {
    let rig = Rig::new("end_delivers_output");
    let mut command = start(
        &rig,
        TEST_GRACE,
        "trap 'echo cleaned; exit 0' TERM; echo ready; sleep 300 & wait",
    )
    .await;
    let mut seen = Vec::new();
    while !seen.ends_with(b"ready\n") {
        match bounded("the first line", command.next())
            .await
            .expect("next")
        {
            Event::Output(bytes) => seen.extend(bytes),
            Event::Exited { exit, .. } => panic!("the command exited by itself: {exit:?}"),
        }
    }
    bounded("the end", command.end())
        .await
        .expect("the group ends");
    let (bytes, exit) = bounded("the exit", to_the_exit(command.as_mut())).await;
    assert_eq!(
        (bytes.as_slice(), exit),
        (b"cleaned\n".as_slice(), ExitReport::Code(0)),
        "the handler's line came before the exit it chose"
    );
}

#[tokio::test]
async fn ending_a_command_that_is_over_changes_nothing() {
    let rig = Rig::new("end_when_over");
    let mut command = start(&rig, TEST_GRACE, "echo hi").await;
    let (bytes, exit) = bounded("the exit", to_the_exit(command.as_mut())).await;
    assert_eq!(
        (bytes.as_slice(), exit),
        (b"hi\n".as_slice(), ExitReport::Code(0)),
        "the command ran to its end"
    );
    for round in 0..2 {
        assert_eq!(
            command.end().await,
            Ok(EndOutcome::AlreadyExited),
            "round {round}: ending a spent command is not an error, and it says the command was over"
        );
    }
    assert_eq!(
        command.next().await.expect_err("nothing follows the exit"),
        ExecError::Finished,
        "the exit stays delivered"
    );
}

#[tokio::test]
async fn dropping_a_command_whose_output_closed_kills_the_group() {
    let rig = Rig::new("drop_after_output_closed");
    let command = start(&rig, TEST_GRACE, SLEEPER_AFTER_THE_OUTPUT_CLOSED).await;
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        running(pid),
        "the sleeper (pid {pid}) runs while the command is held"
    );
    drop(command);
    assert!(
        gone_within_5s(pid).await,
        "the command was dropped and the group with it (pid {pid})"
    );
}

#[tokio::test]
async fn a_cancelled_command_whose_output_was_cut_keeps_what_it_printed_in_its_log() {
    let rig = Rig::new("cancel_log");
    let logs = rig.dir.join("state/logs");
    fs::create_dir(rig.dir.join("state")).expect("the session's folder, which the store makes");
    let work = WorkFolder::new([rig.dir.path()])
        .expect("grant the folder")
        .with_logs(logs.clone());
    let cx = ToolCx::new(work, std::sync::Arc::new(LocalExecutor::new(TEST_GRACE)))
        .with_shell(shell_config(&[]));
    let plan = rig
        .tool
        .plan(
            &json!({"command": "seq 1 20000; echo working; sleep 300"}).to_string(),
            &cx,
        )
        .expect("plans");
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let log = logs.join("shell-1.log");
    let watched = log.clone();
    let (result, ()) = tokio::join!(
        bounded(
            "the cancelled command",
            rig.tool.execute(&plan, &cx, &cancel)
        ),
        async move {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !fs::read_to_string(&watched).is_ok_and(|text| text.ends_with("working\n")) {
                assert!(Instant::now() < deadline, "the log was not written in 10 s");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            trigger.cancel();
        }
    );
    let report = result.expect("a cancelled command still reports");
    assert_eq!(report.ended, Ended::Cancelled, "the cancel ended it");
    assert_eq!(
        report.log,
        Some(KeptLog::Whole {
            path: "state/logs/shell-1.log".to_owned()
        }),
        "a cut log is kept, and named as the file tools take it: inside the one work folder, by its path there"
    );
    let mut printed: String = String::new();
    for n in 1..=20000 {
        printed.push_str(&n.to_string());
        printed.push('\n');
    }
    printed.push_str("working\n");
    assert_eq!(
        fs::read_to_string(&log).expect("the log stays"),
        printed,
        "what it printed before the cancel is in the log"
    );
    assert!(
        report
            .render()
            .contains("all of it is in state/logs/shell-1.log]"),
        "the marker names it"
    );
}

#[test]
fn the_cap_of_one_result_is_the_smaller_of_30000_bytes_and_an_eighth_of_the_window_at_4_bytes_a_token()
 {
    for (window, want) in [
        (Some(16_384), 8_192),
        (Some(32_768), 16_384),
        (Some(61_440), 30_000),
        (Some(262_144), 30_000),
        (None, 30_000),
    ] {
        let cx = ToolCx::without_executor(WorkFolder::none())
            .with_window(window.map(tongs_core::units::Tokens::new));
        assert_eq!(
            cx.shell().output_cap,
            Bytes::new(want),
            "shell at window {window:?}"
        );
        assert_eq!(
            cx.files().read_bytes,
            Bytes::new(want),
            "read at window {window:?}"
        );
    }
}

#[test]
fn a_cap_the_host_set_below_the_window_share_stays() {
    let config = ShellConfig {
        output_cap: Bytes::new(100),
        ..ShellConfig::default()
    };
    let cx = ToolCx::without_executor(WorkFolder::none())
        .with_shell(config)
        .with_window(Some(tongs_core::units::Tokens::new(262_144)));
    assert_eq!(cx.shell().output_cap, Bytes::new(100));
}
