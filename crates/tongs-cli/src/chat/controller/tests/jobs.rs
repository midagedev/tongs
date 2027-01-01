#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the one kind of action it looks for"
)]

use std::time::Duration;

use tongs_core::tools::{JobEnd, JobView};

use crate::chat::controller::JobsAsk;

use super::*;

pub(super) fn view(number: u64, command: &str, end: Option<JobEnd>, ran: u64) -> JobView {
    JobView {
        number,
        command: command.to_owned(),
        pgid: 41022,
        log: format!("logs/shell-{number}.log"),
        kept: false,
        person: false,
        ran: Duration::from_secs(ran),
        last: String::new(),
        end,
    }
}

#[test]
fn a_jobs_end_is_a_row_in_the_transcript_between_turns_a_failure_in_the_warning_tone() {
    let mut rig = Rig::new();
    rig.chat.jobs_now(vec![
        view(3, "npm run dev", None, 5),
        view(4, "cargo test", None, 1),
    ]);
    assert!(
        !rig.draw().contains("job_ended"),
        "a running job has no end row"
    );
    rig.chat.jobs_now(vec![
        view(3, "npm run dev", Some(JobEnd::Exited(0)), 123),
        view(4, "cargo test", Some(JobEnd::Exited(1)), 4),
    ]);
    let text = rig.draw();
    assert!(
        text.contains("[3] done · exit 0 after 2m 3s"),
        "the end row names the job, its exit and its time:\n{text}"
    );
    assert!(
        !text.contains("2m 3s (job_ended)"),
        "a job that ended well is a calm row, with no name to search for:\n{text}"
    );
    assert!(
        text.contains("[4] failed · exit 1 after 4s (job_ended)"),
        "and a failure is said as one, its name last:\n{text}"
    );
    rig.chat
        .jobs_now(vec![view(3, "npm run dev", Some(JobEnd::Exited(0)), 123)]);
    assert_eq!(
        rig.draw().matches("[3] done").count(),
        1,
        "an end is a row once"
    );
}

#[test]
fn a_card_says_when_a_stop_stops_nothing_and_why() {
    for (stop, words) in [
        ("3", "stops job 3 first"),
        ("%5", "stops nothing first: the job is a kept one"),
        ("6", "stops nothing first: the job is yours"),
        ("7", "stops nothing first: the job has ended"),
        ("9", "stops job 9 first, if it runs"),
        ("all", "stops the model's jobs first, except kept ones"),
    ] {
        let mut rig = Rig::new();
        rig.send("go");
        let mut kept = view(5, "vite", None, 2);
        kept.kept = true;
        let mut own = view(6, "top", None, 2);
        own.person = true;
        let mut ended = view(7, "old", Some(JobEnd::Exited(0)), 2);
        ended.kept = true;
        rig.chat
            .jobs_now(vec![view(3, "npm run dev", None, 72), kept, own, ended]);
        rig.core(&planned("c1", "ls"));
        rig.core(&crate::chat::tests::fixtures::asked_with(
            "c1",
            "ls",
            &format!(r#"{{"command":"ls","stop":"{stop}"}}"#),
        ));
        let text = rig.draw().split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(text.contains(words), "{stop}: {text}");
    }
}

#[test]
fn quitting_with_a_running_job_names_it_once_and_the_second_quit_leaves() {
    let mut rig = Rig::new();
    let mut kept = view(5, "vite --port 5173\nsecond line", None, 2);
    kept.kept = true;
    rig.chat
        .jobs_now(vec![view(3, "npm run dev", None, 72), kept]);
    rig.key(Key::ctrl('d'));
    assert_eq!(rig.chat.ending(), None, "the first quit stays");
    let text = rig.draw().split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        text.contains(
            "there are running jobs: [3] npm run dev, [5] vite --port 5173 (stays) — quit again to stop them and leave (jobs_running)"
        ),
        "and says which jobs run and which stay:\n{text}"
    );
    rig.key(Key::ctrl('d'));
    assert_eq!(rig.chat.ending(), Some(Exit::Ok), "the second leaves");

    let mut rig = Rig::new();
    rig.chat
        .jobs_now(vec![view(3, "npm run dev", Some(JobEnd::Stopped), 7)]);
    rig.key(Key::ctrl('d'));
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Ok),
        "with no job running the first quit leaves"
    );

    let mut rig = Rig::new();
    rig.chat.jobs_now(vec![view(3, "npm run dev", None, 72)]);
    rig.signal(Exit::Terminated);
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Terminated),
        "a signal is never held by a job"
    );
}

#[test]
fn a_new_session_with_a_running_job_names_it_once_and_the_second_ask_moves() {
    let mut rig = Rig::new();
    rig.chat.jobs_now(vec![view(3, "npm run dev", None, 72)]);
    let news = |rig: &mut Rig| {
        rig.asked_of_runtime()
            .into_iter()
            .filter(|action| matches!(action, Action::New))
            .count()
    };
    command(&mut rig, "/new");
    assert_eq!(news(&mut rig), 0, "the first /new stays");
    let text = rig.draw().split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        text.contains(
            "there are running jobs: [3] npm run dev — ask again to stop them and leave this session (jobs_running)"
        ),
        "and names the job the move would stop:\n{text}"
    );
    command(&mut rig, "/new");
    assert_eq!(news(&mut rig), 1, "the second moves");

    let mut rig = Rig::new();
    rig.chat
        .jobs_now(vec![view(3, "npm run dev", Some(JobEnd::Stopped), 7)]);
    command(&mut rig, "/new");
    assert_eq!(
        news(&mut rig),
        1,
        "with no job running the first /new moves"
    );
}

fn command(rig: &mut Rig, line: &str) {
    rig.typed(line);
    rig.key(Key::plain(KeyCode::Enter));
}

fn job_actions(rig: &mut Rig) -> Vec<String> {
    rig.asked_of_runtime()
        .into_iter()
        .filter_map(|action| match action {
            Action::Jobs(JobsAsk::Stop(which)) => Some(format!("stop {which:?}")),
            Action::Jobs(JobsAsk::Log(log)) => Some(format!("log {log}")),
            _ => None,
        })
        .collect()
}

#[test]
fn slash_jobs_lists_the_jobs_stops_one_or_all_and_reads_a_log() {
    let mut rig = Rig::new();
    rig.chat.jobs_now(vec![
        view(2, "cargo test", Some(JobEnd::Exited(1)), 4),
        view(3, "npm run dev", None, 72),
    ]);
    command(&mut rig, "/jobs");
    let text = rig.draw();
    assert!(
        text.contains("[3] running")
            && text.contains("npm run dev · logs/shell-3.log")
            && text.contains("[2] failed · exit 1 after 4s · cargo test · logs/shell-2.log"),
        "/jobs lists each job with its number, state, time, command and log:\n{text}"
    );
    rig.key(Key::plain(KeyCode::Esc));
    for line in ["/jobs kill 3", "/jobs kill %3", "/jobs kill all", "/jobs 2"] {
        command(&mut rig, line);
    }
    assert_eq!(
        job_actions(&mut rig),
        [
            "stop One(3)",
            "stop One(3)",
            "stop All",
            "log logs/shell-2.log"
        ],
        "kill takes a number, %N or all, and a number reads that job's log"
    );
    command(&mut rig, "/jobs 9");
    assert!(
        job_actions(&mut rig).is_empty(),
        "a number with no job asks nothing"
    );
    let text = rig.draw().split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        text.contains("`/jobs 9` names no job here — use /jobs, /jobs N, /jobs kill N or /jobs kill all (unknown_jobs_action)"),
        "and says what the command takes:\n{text}"
    );
    let mut rig = Rig::new();
    command(&mut rig, "/jobs");
    assert!(
        rig.draw().contains("no jobs in this session (no_jobs)"),
        "with none, a row says so"
    );
}

#[test]
fn in_the_job_list_x_twice_stops_the_job_and_enter_follows_its_log_through_the_runtime() {
    let mut rig = Rig::new();
    rig.chat.jobs_now(vec![view(3, "npm run dev", None, 72)]);
    command(&mut rig, "/jobs");
    rig.key(Key::char('x'));
    assert!(job_actions(&mut rig).is_empty(), "one x asks nothing");
    rig.key(Key::char('x'));
    assert_eq!(
        job_actions(&mut rig),
        ["stop One(3)"],
        "the second stops it"
    );
    rig.key(Key::plain(KeyCode::Enter));
    let tails: Vec<(u64, String)> = rig
        .asked_of_runtime()
        .into_iter()
        .filter_map(|action| match action {
            Action::Jobs(JobsAsk::Tail { number, log }) => Some((number, log)),
            _ => None,
        })
        .collect();
    assert_eq!(tails, [(3, "logs/shell-3.log".to_owned())]);
    let now = rig.at();
    rig.chat.wake(
        Wake::Tail {
            number: 3,
            lines: vec!["VITE ready in 312 ms".to_owned()],
        },
        now,
    );
    let text = rig.draw();
    assert!(
        text.contains("VITE ready in 312 ms"),
        "what the runtime read is on the screen:\n{text}"
    );
}

fn timer(rig: &mut Rig, ms: u64) {
    rig.now += ms;
    let now = rig.at();
    rig.chat.wake(Wake::Timer, now);
}

fn tails(rig: &mut Rig) -> usize {
    rig.asked_of_runtime()
        .into_iter()
        .filter(|action| matches!(action, Action::Jobs(JobsAsk::Tail { .. })))
        .count()
}

#[test]
fn the_hosts_timer_reads_a_followed_log_again_each_second_and_lets_an_unanswered_x_lapse() {
    let mut rig = Rig::new();
    rig.chat.jobs_now(vec![view(3, "npm run dev", None, 72)]);
    command(&mut rig, "/jobs");
    rig.key(Key::plain(KeyCode::Enter));
    assert_eq!(tails(&mut rig), 1, "Enter reads the log once");
    timer(&mut rig, 400);
    assert_eq!(tails(&mut rig), 0, "not again before a second");
    timer(&mut rig, 700);
    assert_eq!(
        tails(&mut rig),
        1,
        "the timer that wakes the chat reads it again"
    );
    timer(&mut rig, 1_000);
    assert_eq!(tails(&mut rig), 1, "and again a second later");
    rig.key(Key::plain(KeyCode::Esc));
    rig.key(Key::char('x'));
    assert!(
        rig.draw().contains("x again to stop [3]"),
        "one x asks for a second"
    );
    timer(&mut rig, 1_100);
    let text = rig.draw();
    assert!(
        !text.contains("again to stop"),
        "a second x that never came takes the question back on time, with no key pressed:\n{text}"
    );
    assert!(job_actions(&mut rig).is_empty(), "and stops nothing");
}

#[test]
fn a_job_first_seen_already_ended_still_gets_its_end_row() {
    let mut rig = Rig::new();
    rig.chat
        .jobs_now(vec![view(6, "make", Some(JobEnd::Exited(0)), 1)]);
    let text = rig.draw();
    assert!(
        text.contains("[6] done · exit 0 after 1s"),
        "a job that started and ended between two looks is told, its time as its live row says it:\n{text}"
    );
    assert!(!text.contains("0m 1s"), "{text}");
}

#[test]
fn a_quit_after_a_turn_names_the_running_jobs_again() {
    let mut rig = Rig::new();
    rig.chat.jobs_now(vec![view(3, "npm run dev", None, 72)]);
    rig.key(Key::ctrl('d'));
    let run = rig.send("one more thing");
    drop(run);
    rig.end(Stop::EndTurn);
    rig.key(Key::ctrl('d'));
    assert_eq!(
        rig.chat.ending(),
        None,
        "the warning before the turn does not count for a quit after it"
    );
}

fn status_rule(rig: &mut Rig) -> String {
    rig.draw()
        .lines()
        .rfind(|row| row.contains("───"))
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn the_status_rule_counts_this_sessions_running_jobs_and_drops_the_count_with_them() {
    let mut rig = Rig::new();
    assert!(!status_rule(&mut rig).contains("job"));
    rig.chat.jobs_now(vec![
        view(3, "npm run dev", None, 72),
        view(4, "vite", None, 2),
        view(2, "cargo test", Some(JobEnd::Exited(1)), 4),
    ]);
    let rule = status_rule(&mut rig);
    assert!(rule.contains("2 jobs"), "the running two: {rule}");
    rig.chat.jobs_now(vec![
        view(3, "npm run dev", None, 73),
        view(4, "vite", Some(JobEnd::Stopped), 3),
    ]);
    let rule = status_rule(&mut rig);
    assert!(rule.contains("1 job"), "one left: {rule}");
    rig.chat.jobs_now(Vec::new());
    let rule = status_rule(&mut rig);
    assert!(
        !rule.contains("job"),
        "a session moved to has none of the last one's: {rule}"
    );
}

#[test]
fn a_persons_job_gets_a_start_row_once_and_a_models_job_leaves_it_to_its_card() {
    let mut rig = Rig::new();
    let mut theirs = view(3, "npm run dev", None, 0);
    theirs.person = true;
    theirs.log = "/home/me/state/sessions/01ab/logs/shell-3.log".to_owned();
    rig.chat
        .jobs_now(vec![theirs.clone(), view(4, "cargo watch", None, 0)]);
    let text = rig.draw();
    assert!(
        text.contains("[3] running · pid 41022 · logs/shell-3.log"),
        "a `!` line's job says its number, group and log:\n{text}"
    );
    assert!(
        !text.contains("/home/me/state"),
        "and names the log by its folder and file, as a model's job's row does:\n{text}"
    );
    assert!(
        !text.contains("[4] running"),
        "a model's job is said under the call's card:\n{text}"
    );
    rig.chat.jobs_now(vec![theirs.clone()]);
    assert_eq!(rig.draw().matches("[3] running · pid").count(), 1, "once");

    let mut rig = Rig::new();
    let mut ended = theirs;
    ended.end = Some(JobEnd::Exited(0));
    rig.chat.jobs_now(vec![ended]);
    assert!(
        !rig.draw().contains("[3] running"),
        "a job first seen already ended gets its end row only"
    );
}

#[test]
fn a_screen_row_names_a_jobs_log_by_its_folder_and_file() {
    assert_eq!(
        crate::chat::controller::near("/state/sessions/01ab/logs/shell-3.log"),
        "logs/shell-3.log"
    );
    assert_eq!(
        crate::chat::controller::near(r"C:\state\logs\shell-3.log"),
        r"logs\shell-3.log"
    );
    assert_eq!(
        crate::chat::controller::near("shell-3.log"),
        "shell-3.log",
        "a bare name is kept"
    );
}
