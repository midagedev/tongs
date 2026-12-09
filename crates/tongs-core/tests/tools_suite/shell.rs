//! `shell` on fixed commands, on a real `sh` (design §7.5). Every command is a literal in this file; no test lets a
//! model choose one (AGENTS.md "Never run a model-chosen command"). Process-group tests prove a grandchild is gone by
//! asking `ps` about the pid the command wrote into the temporary directory.
#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    Bytes, Ended, ExecError, ExecRequest, Executor, LocalExecutor, Millis, Plan, ShellConfig,
    ShellEnv, ShellReport, ShellTool, Tool, ToolCx, ToolError,
};
use tongs_core::workfolder::WorkFolder;

use crate::support::{TEST_GRACE, TEST_PATH, TempDir, bounded, cx_with, shell_config};

/// A folder, a context and the tool.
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
            tool: ShellTool::new().expect("the built-in spec is valid"),
        }
    }

    fn plan(&self, args: &serde_json::Value) -> Result<Plan, ToolError> {
        self.tool.plan(&args.to_string(), &self.cx)
    }

    /// Runs `command` and returns the typed report, failing the test instead of hanging when it takes too long.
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

/// Waits until `path` holds a pid and returns it.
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

/// Whether process `pid` still runs. A zombie that nobody has collected yet is not running.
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

/// Waits up to 5 s for `pid` to be gone.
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

/// A command that starts a long sleeper in its own background, writes the sleeper's pid, and waits.
const SLEEPER: &str = "sleep 300 & echo $! > gc.pid; wait";

// ---- the clauses of §7.5 -----------------------------------------------------------------------------------------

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
    // `cat` reads standard input to its end; an open input would hold it until the timeout.
    let started = Instant::now();
    let report = rig
        .run(json!({"command": "cat; echo after-cat", "timeout_s": 10}))
        .await;
    assert_eq!(
        report.render(),
        "exit_code: 0\nafter-cat\n",
        "cat saw the end of its input at once"
    );
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "and did not wait for the timeout: {:?}",
        started.elapsed()
    );
    assert_eq!(
        rig.text("read line; echo \"status=$?\"").await,
        "exit_code: 0\nstatus=1\n",
        "read hits the end of input"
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
    let started = Instant::now();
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
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "it did not run for an hour: {:?}",
        started.elapsed()
    );
    assert_eq!(
        report.render(),
        "exit_code: none (timed_out after 1 s; the command and the processes it started were ended)\nnote: timeout_s 3600 s is above the limit; 1 s was used\nbefore\n",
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
    assert_eq!(
        report.render(),
        "exit_code: none (timed_out after 400 ms; the command and the processes it started were ended)\nstarted\noops\n",
        "no exit code, the reason in its place, and what was written before the end"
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
    let cancelled_at = std::sync::Mutex::new(None);
    let (result, ()) = tokio::join!(
        async {
            let result = tokio::time::timeout(
                Duration::from_secs(20),
                rig.tool.execute(&plan, &rig.cx, &cancel),
            )
            .await;
            (result, Instant::now())
        },
        async {
            pid_in(&pid_file).await;
            *cancelled_at.lock().expect("lock") = Some(Instant::now());
            trigger.cancel();
        }
    );
    let (result, finished_at) = result;
    let report = result.expect("killed, not hung").expect("reports");
    assert_eq!(report.ended, Ended::Cancelled, "cancelled");
    let started = cancelled_at.lock().expect("lock").expect("cancel was sent");
    assert!(
        finished_at.duration_since(started) >= Duration::from_millis(250),
        "the group had its grace period (300 ms) before the kill: {:?}",
        finished_at.duration_since(started)
    );
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "the sleeper that also ignored terminate is gone (pid {pid})"
    );
}

#[tokio::test]
async fn a_command_that_leaves_a_background_process_does_not_keep_the_call_waiting() {
    let rig = Rig::new("background_left");
    let started = Instant::now();
    let report = rig
        .run(json!({"command": "sleep 300 & echo $! > gc.pid; echo started", "timeout_s": 60}))
        .await;
    assert_eq!(
        report.render(),
        "exit_code: 0\nstarted\n",
        "the main process's exit is the command's result"
    );
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the call ended with its command, not with the sleeper: {:?}",
        started.elapsed()
    );
    let pid = pid_in(&rig.dir.join("gc.pid")).await;
    assert!(
        gone_within_5s(pid).await,
        "what the command left running was ended with it (pid {pid})"
    );
}

#[tokio::test]
async fn nothing_a_command_leaves_behind_can_add_output_after_its_exit() {
    let rig = Rig::new("no_late_output");
    // The subshell would print after the main process is gone; ending the group at the exit stops it first. (Without
    // that, the executor would wait out its drain window and the line would be in the result.)
    assert_eq!(
        rig.text("(sleep 0.2; echo late) & echo now").await,
        "exit_code: 0\nnow\n",
        "the result is what was written up to the exit: the same bytes on every run"
    );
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
    let line = "0123456789012345678901234567890123456789012345678901234567890123456789"; // 70 bytes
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

// ---- the executor seat -------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_local_executor_names_what_it_cannot_start() {
    let rig = Rig::new("executor_errors");
    let executor = LocalExecutor::new(TEST_GRACE);
    let cwd = rig.cx.work().resolve(".").expect("the root");
    let missing = ExecRequest {
        argv: vec!["/no/such/program".to_owned()],
        cwd: cwd.clone(),
        env: ShellEnv::default(),
    };
    let error = executor.spawn(&missing).await.err().expect("not found");
    assert!(
        matches!(&error, ExecError::Spawn { program, kind } if program == "/no/such/program" && *kind == std::io::ErrorKind::NotFound),
        "spawn_failed with the program and the kind: {error:?}"
    );
    let empty = ExecRequest {
        argv: Vec::new(),
        cwd,
        env: ShellEnv::default(),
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
        env: ShellEnv::new([("PATH", TEST_PATH)]),
    };
    let mut running = executor.spawn(&request).await.expect("starts");
    let mut seen = Vec::new();
    loop {
        match running.next().await.expect("next") {
            tongs_core::tools::Event::Output(bytes) => seen.extend(bytes),
            tongs_core::tools::Event::Exited(exit) => {
                assert_eq!(exit, tongs_core::tools::ExitReport::Code(0), "exit code 0");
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
