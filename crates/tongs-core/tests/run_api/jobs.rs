#![cfg(unix)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind of entry or result it looks for"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde_json::json;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NoteKind, ToolResult};
use tongs_core::events::{CallOutcome, Event};
use tongs_core::hooks::SessionEndReason;
use tongs_core::run::{Session, UserInput};
use tongs_core::store::{DirStore, Holder, Store};
use tongs_core::tools::{AllowAll, JobEnd, JobView, KeptJob, MoveRefused, Said, Which};

use super::support::{Rig, Step, TempDir, drain, result_of, rig, tool_spec, within};

fn dir_rig(dir: &TempDir) -> Rig {
    rig()
        .store(Arc::new(DirStore::new(dir.join("sessions"), Holder::fixed(1))) as Arc<dyn Store>)
        .tools(Arc::new(AllowAll))
        .build(vec![])
}

fn two(test: &str) -> (TempDir, TempDir) {
    (TempDir::new(test), TempDir::new(&format!("{test}-work")))
}

fn log_of(dir: &TempDir, session: &Session, n: u32) -> PathBuf {
    dir.join("sessions")
        .join(session.id().to_string())
        .join("logs")
        .join(format!("shell-{n}.log"))
}

fn job(command: &str) -> serde_json::Value {
    json!({ "command": command, "run_in_background": true })
}

fn until_up(log: &Path) -> serde_json::Value {
    json!({ "command": format!("until grep -q up '{}'; do sleep 0.01; done", log.display()) })
}

async fn prompt(rig: &Rig, session: &Session, steps: Vec<Step>) {
    rig.engine.push(steps);
    session
        .prompt(UserInput::typed("go"), CancellationToken::new())
        .await
        .unwrap();
}

async fn output_of(rig: &Rig, session: &Session, call: &str) -> String {
    match result_of(&rig.entries(session.id()).await, call) {
        ToolResult::Output { text, .. } => text,
        other => panic!("{call} has output, not {other:?}"),
    }
}

async fn job_notes(rig: &Rig, session: &Session) -> Vec<String> {
    rig.entries(session.id())
        .await
        .iter()
        .filter_map(|entry| match &entry.body {
            EntryBody::Note(note) if note.note == NoteKind::Job => Some(note.text.clone()),
            _ => None,
        })
        .collect()
}

fn group_of(started: &str) -> i32 {
    started
        .split_once("background: pid ")
        .and_then(|(_, rest)| rest.split_once(','))
        .and_then(|(pgid, _)| pgid.parse().ok())
        .unwrap_or_else(|| panic!("the result names the process group: {started}"))
}

fn alive(pgid: i32) -> bool {
    killpg(Pid::from_raw(pgid), None).is_ok() && !only_zombies(pgid)
}

// WHY: under a PID 1 that never reaps (a container's `sleep infinity`) a killed member stays a zombie in its group.
#[cfg(target_os = "linux")]
fn only_zombies(pgid: i32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    !entries.filter_map(Result::ok).any(|entry| {
        std::fs::read_to_string(entry.path().join("stat")).is_ok_and(|stat| {
            let mut fields = stat
                .rsplit_once(") ")
                .map_or("", |(_, rest)| rest)
                .split(' ');
            let state = fields.next();
            let group = fields.nth(1).and_then(|group| group.parse::<i32>().ok());
            group == Some(pgid) && !matches!(state, Some("Z" | "X"))
        })
    })
}

#[cfg(not(target_os = "linux"))]
const fn only_zombies(_pgid: i32) -> bool {
    false
}

async fn gone_within_5s(pgid: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !alive(pgid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn a_background_job_outlives_its_call_fills_its_log_and_its_end_is_told_once_with_its_exit() {
    let (dir, work) = two("jobs-told");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let log = log_of(&dir, &session, 1);
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call(
                "c1",
                "shell",
                &job("echo begun; until [ -e go ]; do sleep 0.01; done; echo over; exit 3"),
            ),
            Step::reply(&[]).call(
                "c2",
                "shell",
                &json!({ "command": format!("until grep -q begun '{}'; do sleep 0.01; done; echo seen", log.display()) }),
            ),
            Step::reply(&["Started."]),
        ],
    )
    .await;
    let started = output_of(&rig, &session, "c1").await;
    let pgid = group_of(&started);
    assert_eq!(
        started,
        format!(
            "[1] running in the background: pid {pgid}, log {}.",
            log.display()
        ),
        "the call returns at once with the job's number, its group and its log"
    );
    assert!(
        output_of(&rig, &session, "c2").await.ends_with("seen\n"),
        "a later call reads what the job wrote while it runs"
    );
    assert!(
        job_notes(&rig, &session).await.is_empty(),
        "a job that runs is not told as ended"
    );
    work.file("go", "");
    let deadline = Instant::now() + Duration::from_secs(10);
    while job_notes(&rig, &session).await.is_empty() {
        assert!(Instant::now() < deadline, "the end was told within 10 s");
        prompt(&rig, &session, vec![Step::reply(&["Waiting."])]).await;
    }
    prompt(&rig, &session, vec![Step::reply(&["Again."])]).await;
    let notes = job_notes(&rig, &session).await;
    assert_eq!(notes.len(), 1, "the end is told once: {notes:?}");
    let note = notes.first().unwrap();
    assert!(
        note.starts_with("Context from tongs, not from the user: [1] exited 3 after "),
        "the note names the job and its exit: {note}"
    );
    assert!(
        note.ends_with(&format!(
            "s: echo begun; until [ -e go ]; do sleep 0.01; done; echo over; exit 3 (log: {}, 2 lines)\nbegun\nover",
            log.display()
        )),
        "and the command, the log and its last lines: {note}"
    );
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "begun\nover\n",
        "the log holds the job's output from its first byte"
    );
}

#[tokio::test]
async fn a_running_job_is_stopped_at_the_end_of_the_session_and_its_log_stays() {
    let (dir, work) = two("jobs-stopped");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let log = log_of(&dir, &session, 1);
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &job("echo up; exec sleep 300")),
            Step::reply(&[]).call("c2", "shell", &until_up(&log)),
            Step::reply(&["Started."]),
        ],
    )
    .await;
    let pgid = group_of(&output_of(&rig, &session, "c1").await);
    assert!(alive(pgid), "the job runs after the run ended");
    let (left, hooked) =
        within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
    hooked.unwrap();
    assert_eq!(
        (left.stopped, left.kept),
        (vec!["shell-1".to_owned()], Vec::new()),
        "the end of the session says which jobs it stopped"
    );
    assert!(gone_within_5s(pgid).await, "and the job's group is gone");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "up\n",
        "its log stays for a later look"
    );
}

#[tokio::test]
async fn a_job_kept_outlives_the_session_and_the_harness_and_is_listed_with_its_group_and_log() {
    let (dir, work) = two("jobs-kept");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let log = log_of(&dir, &session, 1);
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call(
                "c1",
                "shell",
                &json!({ "command": "echo up; exec sleep 300", "run_in_background": true, "keep": true }),
            ),
            Step::reply(&[]).call("c2", "shell", &until_up(&log)),
            Step::reply(&["Started."]),
        ],
    )
    .await;
    let started = output_of(&rig, &session, "c1").await;
    let pgid = group_of(&started);
    assert!(
        started.ends_with(" It stays running after tongs ends."),
        "the call says the job is kept: {started}"
    );
    let (left, hooked) =
        within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
    hooked.unwrap();
    assert_eq!(
        (left.stopped, left.kept),
        (
            Vec::new(),
            vec![KeptJob {
                name: "shell-1".to_owned(),
                pgid: u32::try_from(pgid).unwrap(),
                log: log.display().to_string(),
            }]
        ),
        "the end of the session lists the kept job with its group and its log"
    );
    drop(session);
    drop(rig);
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    let kept = alive(pgid);
    killpg(Pid::from_raw(pgid), Signal::SIGKILL).ok();
    assert!(kept, "the kept job still runs after the harness is gone");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "up\n",
        "it writes its log itself"
    );
}

#[tokio::test]
async fn a_job_not_kept_ends_with_the_harness_that_started_it() {
    let (dir, work) = two("jobs-dropped");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &job("exec sleep 300")),
            Step::reply(&["Started."]),
        ],
    )
    .await;
    let pgid = group_of(&output_of(&rig, &session, "c1").await);
    drop(session);
    drop(rig);
    assert!(
        gone_within_5s(pgid).await,
        "a harness dropped without ending its session still ends its jobs"
    );
}

#[tokio::test]
async fn a_ninth_job_at_once_is_refused_by_name() {
    let (dir, work) = two("jobs-limit");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let mut answer = Step::reply(&[]);
    let calls: Vec<String> = (1..=9).map(|n| format!("c{n}")).collect();
    for call in &calls {
        answer = answer.call(call.clone().leak(), "shell", &job("exec sleep 300"));
    }
    prompt(&rig, &session, vec![answer, Step::reply(&["Started."])]).await;
    let entries = rig.entries(session.id()).await;
    for call in calls.iter().take(8) {
        assert!(
            matches!(result_of(&entries, call), ToolResult::Output { .. }),
            "{call} started"
        );
    }
    match result_of(&entries, "c9") {
        ToolResult::Error { name, message } => assert_eq!(
            (name.as_str(), message.as_str()),
            (
                "too_many_jobs",
                "8 background jobs are running, the most at once; wait for one to end, or stop one with stop."
            ),
            "the ninth is refused and told why"
        ),
        other => panic!("the ninth is refused, not {other:?}"),
    }
    let (left, hooked) =
        within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
    hooked.unwrap();
    assert_eq!(left.stopped.len(), 8, "the eight are stopped at the end");
}

#[tokio::test]
async fn keep_without_background_is_a_bad_argument_that_says_what_to_send() {
    let (dir, work) = two("jobs-keep-alone");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &json!({ "command": "true", "keep": true })),
            Step::reply(&["No."]),
        ],
    )
    .await;
    match result_of(&rig.entries(session.id()).await, "c1") {
        ToolResult::Error { name, message } => {
            assert_eq!(name.as_str(), "bad_arguments", "keep alone");
            assert!(
                message.contains("send run_in_background with it"),
                "the refusal says what to send instead: {message}"
            );
        }
        other => panic!("keep alone is refused, not {other:?}"),
    }
}

#[tokio::test]
async fn a_stop_whose_command_the_work_folder_refuses_stops_no_job() {
    let (dir, work) = two("jobs-stop-refused");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &job("exec sleep 300")),
            Step::reply(&[]).call(
                "c2",
                "shell",
                &json!({ "command": "echo x", "cwd": "../outside", "stop": "1" }),
            ),
            Step::reply(&["Refused."]),
        ],
    )
    .await;
    let pgid = group_of(&output_of(&rig, &session, "c1").await);
    match result_of(&rig.entries(session.id()).await, "c2") {
        ToolResult::Error { name, .. } => assert_eq!(
            name.as_str(),
            "outside_work_folder",
            "the folder refuses the call"
        ),
        other => panic!("a cwd outside the work folder is refused, not {other:?}"),
    }
    assert!(alive(pgid), "and the job it named still runs");
    let (left, hooked) =
        within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
    hooked.unwrap();
    assert_eq!(left.stopped, vec!["shell-1".to_owned()], "the end stops it");
}

#[tokio::test]
async fn a_stop_with_a_background_command_makes_room_for_the_job_it_starts() {
    let (dir, work) = two("jobs-stop-for-room");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let mut filling = Step::reply(&[]);
    for name in ["f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8"] {
        filling = filling.call(name, "shell", &job("exec sleep 300"));
    }
    prompt(
        &rig,
        &session,
        vec![
            filling,
            Step::reply(&[]).call(
                "c1",
                "shell",
                &json!({ "command": "exec sleep 300", "run_in_background": true, "stop": "all" }),
            ),
            Step::reply(&["Swapped."]),
        ],
    )
    .await;
    let text = output_of(&rig, &session, "c1").await;
    assert!(
        text.starts_with(
            "stopped [1] [2] [3] [4] [5] [6] [7] [8]\n[9] running in the background: pid "
        ),
        "the eight are stopped and the ninth starts: {text}"
    );
    let (left, hooked) =
        within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
    hooked.unwrap();
    assert_eq!(
        left.stopped,
        vec!["shell-9".to_owned()],
        "only the new job runs at the end"
    );
}

#[tokio::test]
async fn a_stop_with_a_command_stops_the_jobs_first_and_the_result_says_both() {
    let (dir, work) = two("jobs-stop-and-run");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &job("exec sleep 300")),
            Step::reply(&[]).call(
                "c2",
                "shell",
                &json!({ "command": "echo after", "stop": "1" }),
            ),
            Step::reply(&[]).call(
                "c3",
                "shell",
                &json!({ "command": "echo again", "stop": "all" }),
            ),
            Step::reply(&["Done."]),
        ],
    )
    .await;
    let pgid = group_of(&output_of(&rig, &session, "c1").await);
    assert_eq!(
        output_of(&rig, &session, "c2").await,
        "stopped [1]\nexit_code: 0\nafter\n",
        "the stop is said first, then the command's own result"
    );
    assert_eq!(
        output_of(&rig, &session, "c3").await,
        "no running job of yours to stop\nexit_code: 0\nagain\n",
        "a stop that found nothing says so and the command still runs"
    );
    assert!(gone_within_5s(pgid).await, "the job's group is gone");
}

#[tokio::test]
async fn a_job_that_ends_while_the_run_goes_on_is_told_in_the_same_run() {
    let (dir, work) = two("jobs-mid-run");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let mut steps = vec![
        Step::reply(&[]).call("c1", "shell", &job("echo $$ > job.pid; exit 4")),
        Step::reply(&[]).call(
            "c2",
            "shell",
            &json!({ "command": "until [ -s job.pid ] && kill -0 $(cat job.pid) 2>&1 | grep -q 'No such process'; do sleep 0.01; done" }),
        ),
    ];
    for n in 3..12 {
        steps.push(Step::reply(&[]).call(
            format!("c{n}").leak(),
            "shell",
            &json!({ "command": format!("echo {n}") }),
        ));
    }
    steps.push(Step::reply(&["Done."]));
    prompt(&rig, &session, steps).await;
    let entries = rig.entries(session.id()).await;
    let told = entries.iter().position(|entry| {
        matches!(&entry.body, EntryBody::Note(note) if note.note == NoteKind::Job && note.text.contains("[1] exited 4 after "))
    });
    assert!(
        told.is_some(),
        "the end is told in the one run, at a request after it: {:?}",
        super::support::kinds(&entries)
    );
}

#[tokio::test]
async fn a_background_job_is_held_by_the_sandbox_a_foreground_call_is_held_by() {
    let (dir, work) = two("jobs-sandbox");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let (fore, back) = (dir.join("fore.txt"), dir.join("back.txt"));
    let log = log_of(&dir, &session, 1);
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call(
                "c1",
                "shell",
                &job(&format!("echo out > '{}'; echo done", back.display())),
            ),
            Step::reply(&[]).call(
                "c2",
                "shell",
                &json!({ "command": format!("echo out > '{}'; until grep -q done '{}'; do sleep 0.01; done", fore.display(), log.display()) }),
            ),
            Step::reply(&["Tried."]),
        ],
    )
    .await;
    if fore.exists() {
        println!("SKIP: no sandbox on this machine, so the foreground call wrote outside too");
        return;
    }
    assert!(
        !back.exists(),
        "a job writes outside the work folder no more than a foreground call does"
    );
}

async fn ended_alone(rig: &Rig, session: &Session, command: &str) -> (String, Vec<JobView>) {
    prompt(
        rig,
        session,
        vec![
            Step::reply(&[]).call(
                "c1",
                "shell",
                &json!({ "command": command, "timeout_s": 60 }),
            ),
            Step::reply(&["Ran."]),
        ],
    )
    .await;
    let jobs = session.jobs().unwrap().list(session.id());
    (output_of(rig, session, "c1").await, jobs)
}

#[tokio::test]
async fn a_server_left_running_with_and_is_kept_as_a_job_with_what_it_printed() {
    let (dir, work) = two("jobs-adopt");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let (text, jobs) = within(ended_alone(
        &rig,
        &session,
        "(echo listening; exec sleep 300) & echo started",
    ))
    .await;
    let log = log_of(&dir, &session, 1);
    let pgid = group_of(&text);
    assert!(
        text.starts_with("exit_code: 0\nstarted\n")
            || text.starts_with("exit_code: 0\nlistening\nstarted\n"),
        "the shell's exit and its output come first: {text}"
    );
    assert!(
        text.ends_with(&format!(
            "[1] still running in the background: pid {pgid}, log {}.\n",
            log.display()
        )),
        "the call returns at once and names the job it left: {text}"
    );
    assert_eq!(
        jobs.iter()
            .map(|job| (job.number, job.end))
            .collect::<Vec<_>>(),
        vec![(1, None)],
        "the job is listed as running"
    );
    assert!(alive(pgid), "what the command left runs on");
    let read = || std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        read().contains("listening") && read().contains("started"),
        "the log holds the call's output from its first byte: {}",
        read()
    );
    let (left, hooked) =
        within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
    hooked.unwrap();
    assert_eq!(
        left.stopped,
        vec!["shell-1".to_owned()],
        "stopped at the end"
    );
    assert!(gone_within_5s(pgid).await, "and gone");
}

#[tokio::test]
async fn a_kept_groups_end_is_said_as_ended_not_with_the_exit_of_the_shell_that_left_it() {
    let (dir, work) = two("jobs-left-exit");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let (text, _) = within(ended_alone(
        &rig,
        &session,
        "(until [ -e go ]; do sleep 0.01; done; echo bye) & exit 7",
    ))
    .await;
    assert!(
        text.contains("[1] still running in the background"),
        "{text}"
    );
    work.file("go", "");
    ended_by_now(&session).await;
    let jobs = session.jobs().unwrap().list(session.id());
    assert_eq!(
        jobs.iter().map(|job| job.end).collect::<Vec<_>>(),
        vec![Some(JobEnd::Left)],
        "the shell's exit 7 is not the job's"
    );
    prompt(&rig, &session, vec![Step::reply(&["Seen."])]).await;
    let notes = job_notes(&rig, &session).await;
    assert!(
        notes.iter().any(|note| note.contains("[1] ended after ")),
        "{notes:?}"
    );
}

#[tokio::test]
async fn a_nohup_job_whose_output_goes_elsewhere_is_kept_too() {
    let (dir, work) = two("jobs-nohup");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let (text, _) = within(ended_alone(
        &rig,
        &session,
        "nohup sh -c 'exec sleep 300' > out.txt 2>&1 & echo started",
    ))
    .await;
    let pgid = group_of(&text);
    assert!(alive(pgid), "nohup's job runs on: {text}");
    let stopped = within(
        session
            .jobs()
            .unwrap()
            .stop(session.id(), Which::One(1), false),
    )
    .await;
    assert_eq!(stopped, vec![1], "and stops by its number");
    assert!(gone_within_5s(pgid).await, "the whole group");
}

#[tokio::test]
async fn a_pipeline_whose_members_all_ended_leaves_no_job() {
    let (dir, work) = two("jobs-pipeline");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let (text, jobs) = within(ended_alone(
        &rig,
        &session,
        "yes | head -n 1; seq 100000 | head -n 1; sleep 300 & kill $!",
    ))
    .await;
    assert_eq!(text, "exit_code: 0\ny\n1\n", "the output only");
    assert!(jobs.is_empty(), "no job: {jobs:?}");
}

#[tokio::test]
async fn the_model_stops_its_job_by_number_or_all_and_the_end_is_told() {
    let (dir, work) = two("jobs-stop");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[])
                .call("c1", "shell", &job("exec sleep 300"))
                .call("c2", "shell", &job("exec sleep 300")),
            Step::reply(&[]).call("c3", "shell", &json!({ "stop": "1" })),
            Step::reply(&[]).call("c4", "shell", &json!({ "stop": "all" })),
            Step::reply(&[]).call("c5", "shell", &json!({ "stop": "%2" })),
            Step::reply(&["Stopped."]),
        ],
    )
    .await;
    let (one, two) = (
        group_of(&output_of(&rig, &session, "c1").await),
        group_of(&output_of(&rig, &session, "c2").await),
    );
    assert_eq!(output_of(&rig, &session, "c3").await, "stopped [1]");
    assert_eq!(output_of(&rig, &session, "c4").await, "stopped [2]");
    assert_eq!(
        output_of(&rig, &session, "c5").await,
        "no running job of yours to stop"
    );
    assert!(
        gone_within_5s(one).await && gone_within_5s(two).await,
        "both gone"
    );
    prompt(&rig, &session, vec![Step::reply(&["Seen."])]).await;
    let notes = job_notes(&rig, &session).await;
    assert!(
        notes
            .iter()
            .any(|note| note.contains("[1] was stopped after ")),
        "the stop is told as an end: {notes:?}"
    );
}

async fn ended_by_now(session: &Session) {
    let jobs = session.jobs().unwrap();
    within(async {
        while jobs.list(session.id()).iter().any(|job| job.end.is_none()) {
            jobs.changed().notified().await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_model_jobs_end_after_the_turn_wakes_the_model_once_with_its_note() {
    let (dir, work) = two("jobs-wake");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    assert!(
        session.wake(CancellationToken::new()).await.is_none(),
        "nothing to wake for"
    );
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call(
                "c1",
                "shell",
                &job("until [ -e go ]; do sleep 0.01; done; echo built"),
            ),
            Step::reply(&["Started."]),
        ],
    )
    .await;
    assert!(
        session.wake(CancellationToken::new()).await.is_none(),
        "a job that runs wakes nothing"
    );
    let changed = session.jobs().unwrap();
    let ended = changed.changed().notified();
    work.file("go", "");
    within(ended).await;
    ended_by_now(&session).await;
    rig.engine.push(vec![Step::reply(&["It built."])]);
    let end = session.wake(CancellationToken::new()).await;
    assert_eq!(
        end.map(|end| end.unwrap().stop),
        Some(tongs_core::run::Stop::EndTurn),
        "the end wakes a turn"
    );
    let entries = rig.entries(session.id()).await;
    let kinds = super::support::kinds(&entries);
    assert_eq!(
        kinds.get(kinds.len() - 2..),
        Some(&["note", "assistant"][..]),
        "the woken turn starts at the job's note, with no user entry: {kinds:?}"
    );
    assert!(
        job_notes(&rig, &session)
            .await
            .first()
            .is_some_and(|note| note.contains("[1] exited 0 after ")),
        "the note is the job's end"
    );
    assert!(
        session.wake(CancellationToken::new()).await.is_none(),
        "it wakes once"
    );
}

#[tokio::test]
async fn a_job_started_where_the_host_wakes_on_its_end_tells_the_model_not_to_wait_for_it() {
    let (dir, work) = two("jobs-woken");
    let rig = dir_rig(&dir);
    let chat = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let run = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    chat.wakes_on_jobs();
    chat.wakes_on_jobs();
    for session in [&chat, &run] {
        prompt(
            &rig,
            session,
            vec![
                Step::reply(&[]).call("c1", "shell", &job("exec sleep 300")),
                Step::reply(&["Started."]),
            ],
        )
        .await;
    }
    let told = output_of(&rig, &chat, "c1").await;
    assert!(
        told.ends_with(", in a new turn if yours has ended, so do not sleep or poll for it.")
            && told.starts_with("[1] running in the background: pid "),
        "a chat's model is told its job's end comes to it: {told}"
    );
    let unattended = output_of(&rig, &run, "c1").await;
    assert!(
        unattended.ends_with(".log.") && !unattended.contains("poll"),
        "a session whose host never wakes it reads the line as before: {unattended}"
    );
    for session in [&chat, &run] {
        let (left, hooked) =
            within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
        hooked.unwrap();
        assert_eq!(left.stopped.len(), 1);
    }
}

#[tokio::test]
async fn a_later_jobs_end_is_news_by_its_number_after_an_earlier_end_was_told() {
    let (dir, work) = two("jobs-news");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[])
                .call("c1", "shell", &job("until [ -e one ]; do sleep 0.01; done"))
                .call("c2", "shell", &job("until [ -e two ]; do sleep 0.01; done")),
            Step::reply(&["Started."]),
        ],
    )
    .await;
    let jobs = session.jobs().unwrap();
    work.file("one", "");
    within(async {
        while !jobs
            .list(session.id())
            .iter()
            .any(|job| job.number == 1 && job.end.is_some())
        {
            jobs.changed().notified().await;
        }
    })
    .await;
    assert_eq!(jobs.news(session.id()), 1, "the first end is news");
    prompt(&rig, &session, vec![Step::reply(&["Seen."])]).await;
    assert_eq!(jobs.news(session.id()), 0, "told at the next request");
    work.file("two", "");
    ended_by_now(&session).await;
    assert_eq!(
        jobs.news(session.id()),
        2,
        "the second end is news above the first, so a chat woken for 1 wakes again"
    );
}

#[tokio::test]
async fn only_the_last_eight_ended_jobs_that_were_told_are_kept_in_the_table() {
    let (dir, work) = two("jobs-pruned");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    for (round, go) in [
        (["c0", "c1", "c2", "c3", "c4"], "go1"),
        (["c5", "c6", "c7", "c8", "c9"], "go2"),
    ] {
        let mut step = Step::reply(&[]);
        let wait = format!("until [ -e {go} ]; do sleep 0.01; done");
        for id in round {
            step = step.call(id, "shell", &job(&wait));
        }
        prompt(&rig, &session, vec![step, Step::reply(&["Started."])]).await;
        work.file(go, "");
        ended_by_now(&session).await;
    }
    let jobs = session.jobs().unwrap();
    assert_eq!(
        jobs.list(session.id()).len(),
        10,
        "untold ends are all kept"
    );
    prompt(&rig, &session, vec![Step::reply(&["Seen."])]).await;
    assert_eq!(
        jobs.list(session.id())
            .iter()
            .map(|job| job.number)
            .collect::<Vec<_>>(),
        (3..=10).collect::<Vec<_>>(),
        "once told, the oldest ends leave"
    );
}

#[tokio::test]
async fn an_unattended_run_that_answers_with_a_job_running_is_told_once_and_goes_on() {
    let (dir, work) = two("jobs-nudge");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    session.nudge_jobs().unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &job("exec sleep 300")),
            Step::reply(&["Started."]),
            Step::reply(&["Left on purpose."]),
        ],
    )
    .await;
    let notes = job_notes(&rig, &session).await;
    assert_eq!(
        notes,
        vec!["Context from tongs, not from the user: [1] still running: wait for it, stop it with stop, or start it again with run_in_background and keep to leave it running on purpose; what still runs when the run ends is stopped.".to_owned()],
        "the first answer is told once, and the second ends the run"
    );
    assert_eq!(
        super::support::verdicts(&rig.entries(session.id()).await).len(),
        3,
        "the run went on past its first answer"
    );
    let (left, hooked) =
        within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
    hooked.unwrap();
    assert_eq!(
        left.stopped,
        vec!["shell-1".to_owned()],
        "and the job is stopped"
    );
}

#[tokio::test]
async fn a_persons_line_ending_in_and_starts_a_job_that_never_wakes_the_model() {
    let (dir, work) = two("jobs-person");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let outcome = within(session.run_command_outcome(
        "(until [ -e go ]; do sleep 0.01; done; echo built) &",
        CancellationToken::new(),
    ))
    .await
    .unwrap();
    let log = log_of(&dir, &session, 1);
    assert!(
        outcome
            .entry
            .output
            .starts_with("[1] still running in the background: pid ")
            && outcome
                .entry
                .output
                .ends_with(&format!(", log {}.\n", log.display())),
        "the line returns at once and names its job: {:?}",
        outcome.entry.output
    );
    assert!(!outcome.stopped_background, "nothing was stopped");
    let jobs = session.jobs().unwrap();
    assert!(
        jobs.list(session.id())
            .first()
            .is_some_and(|job| job.person && job.end.is_none()),
        "it is listed as the person's"
    );
    let ended = jobs.changed().notified();
    work.file("go", "");
    within(ended).await;
    ended_by_now(&session).await;
    assert_eq!(
        jobs.list(session.id()).first().and_then(|job| job.end),
        Some(JobEnd::Left),
        "its end is listed, as ended: the line's shell exit is not the job's"
    );
    assert!(
        session.wake(CancellationToken::new()).await.is_none(),
        "and wakes no model"
    );
    prompt(&rig, &session, vec![Step::reply(&["Hi."])]).await;
    assert!(
        job_notes(&rig, &session).await.is_empty(),
        "nor is told to it"
    );
}

#[tokio::test]
async fn a_call_the_timeout_ended_keeps_nothing_and_its_cut_output_keeps_its_log() {
    let (dir, work) = two("jobs-timeout");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let left = "(trap '' TERM; exec sleep 300) & exec sleep 300";
    let cut =
        "head -c 200000 /dev/zero | tr '\\0' 'x'; (trap '' TERM; exec sleep 300) & exec sleep 300";
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[])
                .call("c1", "shell", &json!({ "command": left, "timeout_s": 1 }))
                .call("c2", "shell", &json!({ "command": cut, "timeout_s": 1 })),
            Step::reply(&["Timed out."]),
        ],
    )
    .await;
    assert!(
        session.jobs().unwrap().list(session.id()).is_empty(),
        "a group the timeout ended is never kept"
    );
    let entries = rig.entries(session.id()).await;
    let texts: Vec<String> = ["c1", "c2"]
        .iter()
        .map(|call| match result_of(&entries, call) {
            ToolResult::Output { text, .. } | ToolResult::Error { message: text, .. } => text,
            other => panic!("{call} has a result, not {other:?}"),
        })
        .collect();
    assert!(
        texts.iter().all(|text| !text.contains("in the background")),
        "and no result names a job: {texts:?}"
    );
    assert!(
        texts
            .get(1)
            .is_some_and(|text| text.contains(&log_of(&dir, &session, 1).display().to_string())),
        "the cut result names its log, the first number: {texts:?}"
    );
}

#[tokio::test]
async fn a_model_stops_only_its_own_jobs_and_a_persons_stop_does_not_wake_it() {
    let (dir, work) = two("jobs-whose");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    within(session.run_command_outcome("exec sleep 300 &", CancellationToken::new()))
        .await
        .unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[])
                .call("c1", "shell", &job("exec sleep 300"))
                .call("c2", "shell", &json!({ "stop": "1" }))
                .call("c3", "shell", &json!({ "stop": 3 })),
            Step::reply(&["Tried."]),
        ],
    )
    .await;
    assert_eq!(
        output_of(&rig, &session, "c2").await,
        "no running job of yours to stop",
        "the person's job is not the model's to stop"
    );
    match result_of(&rig.entries(session.id()).await, "c3") {
        ToolResult::Error { name, .. } => {
            assert_eq!(name.as_str(), "bad_arguments", "stop is a string");
        }
        other => panic!("a number is refused by the schema, not {other:?}"),
    }
    let jobs = session.jobs().unwrap();
    let stopped = within(jobs.stop(session.id(), Which::One(2), true)).await;
    assert_eq!(stopped, vec![2], "the person stops the model's job");
    assert_eq!(jobs.news(session.id()), 0, "which wakes no model");
    prompt(&rig, &session, vec![Step::reply(&["Seen."])]).await;
    assert!(
        job_notes(&rig, &session)
            .await
            .iter()
            .any(|note| note.contains("[2] was stopped after ")),
        "but is told at its next request"
    );
    within(session.end_session(SessionEndReason::Done, CancellationToken::new()))
        .await
        .1
        .unwrap();
}

#[tokio::test]
async fn a_calls_finish_event_says_its_jobs_number_group_and_log_for_the_card_and_the_journal_keeps_the_models_line()
 {
    let (dir, work) = two("jobs-said");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let mut events = session.events();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &job("sleep 30")),
            Step::reply(&[]).call("c2", "shell", &json!({ "command": "sleep 30 &" })),
            Step::reply(&["Started."]),
        ],
    )
    .await;
    let said: Vec<Said> = drain(&mut events)
        .into_iter()
        .filter_map(|event| match event {
            Event::CallFinished {
                outcome: CallOutcome::Output { said, .. },
                ..
            } => Some(said),
            _ => None,
        })
        .collect();
    let first = group_of(&output_of(&rig, &session, "c1").await);
    let second = group_of(&output_of(&rig, &session, "c2").await);
    assert_eq!(
        said,
        [
            Said::job(&format!("[1] running · pid {first} · logs/shell-1.log")),
            Said::job(&format!("[2] running · pid {second} · logs/shell-2.log")),
        ],
        "a job started and a job kept from what a call left both say the row the card draws, its log by folder and file"
    );
    assert!(
        output_of(&rig, &session, "c1")
            .await
            .starts_with("[1] running in the background: pid "),
        "the model's line is as it was"
    );
    let (left, hooked) =
        within(session.end_session(SessionEndReason::Done, CancellationToken::new())).await;
    hooked.unwrap();
    assert_eq!(left.stopped.len(), 2, "both jobs end with the session");
}

async fn press_when(
    started: PathBuf,
    jobs: Arc<tongs_core::tools::Jobs>,
    session: tongs_core::ids::SessionId,
) -> Result<usize, MoveRefused> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        assert!(Instant::now() < deadline, "the call began within 10 s");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    jobs.move_running(session)
}

#[tokio::test]
async fn a_model_call_moved_to_the_background_returns_at_once_and_its_job_ends_with_the_commands_own_exit()
 {
    let (dir, work) = two("jobs-moved");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let press = tokio::spawn(press_when(
        work.join("started"),
        session.jobs().unwrap(),
        session.id(),
    ));
    within(prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call(
                "c1",
                "shell",
                &json!({ "command": "echo before; touch started; until [ -e go ]; do sleep 0.01; done; echo after; exit 3" }),
            ),
            Step::reply(&["Moved."]),
        ],
    ))
    .await;
    assert_eq!(press.await.unwrap(), Ok(1), "a job had room");
    let log = log_of(&dir, &session, 1);
    let moved = output_of(&rig, &session, "c1").await;
    let pgid = group_of(&moved);
    assert_eq!(
        moved,
        format!(
            "[1] still running in the background: pid {pgid}, log {}.",
            log.display()
        ),
        "the call returns at once with the job's line alone; what it printed is in the log"
    );
    assert!(alive(pgid), "the command runs on");
    work.file("go", "");
    let jobs = session.jobs().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let end = loop {
        if let Some(end) = jobs.list(session.id()).first().and_then(|job| job.end) {
            break end;
        }
        assert!(Instant::now() < deadline, "the job ended within 10 s");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(
        end,
        JobEnd::Exited(3),
        "the moved shell is the job's leader, so its exit is the job's"
    );
    let text = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        text, "before\nafter\n",
        "the log holds what it printed before and after the move"
    );
    within(session.end_session(SessionEndReason::Done, CancellationToken::new()))
        .await
        .1
        .unwrap();
}

#[tokio::test]
async fn a_move_reaches_only_a_model_call_of_its_session_that_runs_when_it_is_asked() {
    let (dir, work) = two("jobs-not-moved");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let other = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let jobs = session.jobs().unwrap();
    assert_eq!(
        jobs.move_running(session.id()),
        Err(MoveRefused::NoCall),
        "a press with nothing running says so"
    );
    let press = tokio::spawn(press_when(
        work.join("started"),
        Arc::clone(&jobs),
        other.id(),
    ));
    let go = work.join("go");
    let opener = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(go, "").unwrap();
    });
    within(prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call(
                "c1",
                "shell",
                &json!({ "command": "touch started; until [ -e go ]; do sleep 0.01; done; echo whole" }),
            ),
            Step::reply(&["Done."]),
        ],
    ))
    .await;
    assert_eq!(
        press.await.unwrap(),
        Err(MoveRefused::NoCall),
        "another session has no call to move"
    );
    opener.await.unwrap();
    assert!(
        output_of(&rig, &session, "c1").await == "exit_code: 0\nwhole\n",
        "neither an earlier press nor another session's moves the call: {:?}",
        output_of(&rig, &session, "c1").await
    );
    std::fs::remove_file(work.join("started")).unwrap();
    std::fs::remove_file(work.join("go")).unwrap();
    let press = tokio::spawn(press_when(
        work.join("started"),
        Arc::clone(&jobs),
        session.id(),
    ));
    let go = work.join("go");
    let opener = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(go, "").unwrap();
    });
    let outcome = within(session.run_command_outcome(
        "touch started; until [ -e go ]; do sleep 0.01; done; echo whole",
        CancellationToken::new(),
    ))
    .await
    .unwrap();
    assert_eq!(
        press.await.unwrap(),
        Err(MoveRefused::NoCall),
        "a person's line is no call to move"
    );
    opener.await.unwrap();
    assert_eq!(
        (outcome.entry.output.as_str(), jobs.list(session.id()).len()),
        ("whole\n", 0),
        "a person's line runs to its end"
    );
    for open in [session, other] {
        within(open.end_session(SessionEndReason::Done, CancellationToken::new()))
            .await
            .1
            .unwrap();
    }
}

#[tokio::test]
async fn a_move_with_the_table_full_is_refused_by_name_and_the_call_runs_to_its_end() {
    let (dir, work) = two("jobs-move-full");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let mut steps: Vec<Step> = Vec::new();
    let mut first = Step::reply(&[]);
    for id in ["j0", "j1", "j2", "j3", "j4", "j5", "j6", "j7"] {
        first = first.call(id, "shell", &job("exec sleep 300"));
    }
    steps.push(first);
    steps.push(Step::reply(&[]).call(
        "c1",
        "shell",
        &json!({ "command": "touch started; until [ -e go ]; do sleep 0.01; done; echo whole" }),
    ));
    steps.push(Step::reply(&["Done."]));
    let (jobs, id, started, go) = (
        session.jobs().unwrap(),
        session.id(),
        work.join("started"),
        work.join("go"),
    );
    let press = tokio::spawn(async move {
        let refused = press_when(started, jobs, id).await;
        std::fs::write(go, "").unwrap();
        refused
    });
    within(prompt(&rig, &session, steps)).await;
    let refused = press.await.unwrap();
    assert!(
        matches!(refused, Err(MoveRefused::Full { most: 8 })),
        "eight jobs run, so the move is refused: {refused:?}"
    );
    assert_eq!(
        refused.unwrap_err().said(),
        "no room for another job: at most 8 run at once (too_many_jobs)"
    );
    assert_eq!(
        output_of(&rig, &session, "c1").await,
        "exit_code: 0\nwhole\n",
        "the call runs on in the foreground to its end"
    );
    within(session.end_session(SessionEndReason::Done, CancellationToken::new()))
        .await
        .1
        .unwrap();
}
