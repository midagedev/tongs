use std::time::Duration;

use tongs_core::tools::{JobEnd, JobView};

use super::*;

fn view(number: u64, command: &str, end: Option<JobEnd>, ran: u64) -> JobView {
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
        text.contains("[3] done · exit 0 after 2m 3s (job_ended)"),
        "the end row names the job, its exit and its time:\n{text}"
    );
    assert!(
        text.contains("[4] failed · exit 1 after 0m 4s (job_ended)"),
        "and a failure is said as one:\n{text}"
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
