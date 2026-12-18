#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, HeadName, ToolResult};
use tongs_core::ids::SessionId;
use tongs_core::run::{Session, UserInput};
use tongs_core::store::{DirStore, Holder, Store};
use tongs_core::tools::{AllowAll, Approver, Decision, Scripted};

use super::support::{Rig, Step, TempDir, result_of, rig, tool_spec};

const SHOWN: &str = "output bytes not shown";

fn counted(from: u32, to: u32) -> String {
    let mut text = String::new();
    for n in from..=to {
        text.push_str(&n.to_string());
        text.push('\n');
    }
    text
}

fn sessions(dir: &TempDir) -> PathBuf {
    dir.join("state dir/sessions")
}

fn dir_rig(dir: &TempDir) -> Rig {
    dir_rig_asking(dir, Arc::new(AllowAll))
}

fn dir_rig_asking(dir: &TempDir, approver: Arc<dyn Approver>) -> Rig {
    rig()
        .store(Arc::new(DirStore::new(sessions(dir), Holder::fixed(1))) as Arc<dyn Store>)
        .tools(approver)
        .build(vec![])
}

fn two(test: &str) -> (TempDir, TempDir) {
    (TempDir::new(test), TempDir::new(&format!("{test}-work")))
}

fn logs_of(dir: &TempDir, id: SessionId) -> PathBuf {
    sessions(dir).join(id.to_string()).join("logs")
}

fn names_in(logs: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(logs)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

async fn prompt(rig: &Rig, session: &Session, steps: Vec<Step>) {
    rig.engine.push(steps);
    session
        .prompt(UserInput::typed("go"), CancellationToken::new())
        .await
        .unwrap();
}

async fn output_of(rig: &Rig, session: &Session, call: &str) -> String {
    let result = result_of(&rig.entries(session.id()).await, call);
    let ToolResult::Output { text, .. } = result else {
        panic!("{call} has output, not {result:?}");
    };
    text
}

fn named_log(text: &str) -> &str {
    let (_, after) = text
        .split_once(&format!("{SHOWN}; all of it is in "))
        .unwrap_or_else(|| panic!("the marker names a log: {text}"));
    after.split_once("]\n").unwrap().0
}

fn shell(command: &str) -> serde_json::Value {
    json!({ "command": command })
}

#[tokio::test]
async fn cut_output_is_kept_whole_in_a_log_the_result_names_and_read_grep_and_list_open() {
    let (dir, work) = two("logs-cut");
    let approver = Arc::new(Scripted::new(vec![
        Ok(Decision::AllowOnce),
        Ok(Decision::AllowOnce),
    ]));
    let rig = dir_rig_asking(&dir, Arc::clone(&approver) as Arc<dyn Approver>);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &shell("seq 1 20000")),
            Step::reply(&["Seen."]),
        ],
    )
    .await;

    let text = output_of(&rig, &session, "c1").await;
    let logs = logs_of(&dir, session.id());
    let path = named_log(&text).to_owned();
    assert_eq!(
        Path::new(&path),
        logs.join("shell-1.log"),
        "the first log of the session, named by its whole path: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        counted(1, 20000),
        "the log holds every byte the command printed"
    );

    let journal = sessions(&dir)
        .join(session.id().to_string())
        .join("journal.jsonl");
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[])
                .call("c2", "read", &json!({ "path": path, "start_line": 19999 }))
                .call(
                    "c3",
                    "grep",
                    &json!({ "pattern": "^12345$", "path": logs.to_str().unwrap() }),
                )
                .call("c4", "list", &json!({ "path": logs.to_str().unwrap() }))
                .call("c5", "read", &json!({ "path": journal.to_str().unwrap() }))
                .call("c6", "shell", &shell(&format!("tail -n 1 '{path}'"))),
            Step::reply(&["Read."]),
        ],
    )
    .await;
    let entries = rig.entries(session.id()).await;
    let text_of = |call: &str| format!("{:?}", result_of(&entries, call));
    assert!(
        text_of("c2").contains("20000"),
        "read opens the log outside the work folder: {}",
        text_of("c2")
    );
    assert!(
        text_of("c3").contains("12345"),
        "grep searches the logs folder: {}",
        text_of("c3")
    );
    assert!(
        text_of("c4").contains("shell-1.log"),
        "list shows the logs folder: {}",
        text_of("c4")
    );
    assert!(
        matches!(result_of(&entries, "c5"), ToolResult::Error { .. })
            && text_of("c5").contains("\"outside_work_folder\""),
        "the journal beside the logs stays refused: {}",
        text_of("c5")
    );
    assert!(
        text_of("c6").contains("20000"),
        "the shell, sandboxed or not, reads the log too: {}",
        text_of("c6")
    );
    assert_eq!(
        approver.asked().len(),
        2,
        "only the two commands asked: reading the log asks nothing, so a run with nobody to ask reads it too"
    );
}

#[tokio::test]
async fn a_persons_line_whose_output_was_cut_names_its_log_too() {
    let (dir, work) = two("logs-line");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let entry = session
        .run_command("seq 1 20000", CancellationToken::new())
        .await
        .unwrap();
    let path = named_log(&entry.output).to_owned();
    assert_eq!(
        Path::new(&path),
        logs_of(&dir, session.id()).join("shell-1.log"),
        "a `!` line is a shell call of the session's: {}",
        entry.output
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        counted(1, 20000),
        "its log holds all of it"
    );
}

#[tokio::test]
async fn output_the_model_saw_whole_leaves_no_log() {
    let (dir, work) = two("logs-whole");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &shell("seq 1 100")),
            Step::reply(&["Seen."]),
        ],
    )
    .await;
    let text = output_of(&rig, &session, "c1").await;
    let logs = logs_of(&dir, session.id());
    assert!(
        !text.contains(SHOWN) && text.contains("100\n"),
        "nothing was cut and nothing is added: {text}"
    );
    assert!(
        !logs.exists(),
        "output shown whole never touches the disk, not even the logs folder"
    );
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c2", "shell", &shell("seq 1 20000")),
            Step::reply(&["Seen."]),
        ],
    )
    .await;
    assert_eq!(
        Path::new(named_log(&output_of(&rig, &session, "c2").await)),
        logs.join("shell-1.log"),
        "the same session's cut output does get a log, and the first number"
    );
    assert_eq!(names_in(&logs), ["shell-1.log"], "and only that one");
}

#[tokio::test]
async fn a_command_its_limit_ended_keeps_what_it_printed_when_it_was_cut() {
    let (dir, work) = two("logs-limit");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[])
                .call(
                    "c1",
                    "shell",
                    &json!({ "command": "seq 1 20000; sleep 30", "timeout_s": 1 }),
                )
                .call(
                    "c2",
                    "shell",
                    &json!({ "command": "echo started; sleep 30", "timeout_s": 1 }),
                ),
            Step::reply(&["Ended."]),
        ],
    )
    .await;
    let logs = logs_of(&dir, session.id());
    let cut = output_of(&rig, &session, "c1").await;
    assert_eq!(
        Path::new(named_log(&cut)),
        logs.join("shell-1.log"),
        "a cut result of a stopped command names its log: {cut}"
    );
    assert_eq!(
        std::fs::read_to_string(logs.join("shell-1.log")).unwrap(),
        counted(1, 20000),
        "the log holds what was printed before the limit"
    );
    let whole = output_of(&rig, &session, "c2").await;
    assert!(
        !whole.contains(SHOWN) && whole.contains("started\n"),
        "a stopped command whose output was shown whole gets no marker: {whole}"
    );
    assert_eq!(
        names_in(&logs),
        ["shell-1.log"],
        "a stopped command whose output was shown whole leaves no file"
    );
}

#[tokio::test]
async fn numbers_go_on_across_a_reopen_and_a_branch_and_a_named_log_is_never_reused() {
    let (dir, work) = two("logs-numbers");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let id = session.id();
    let logs = logs_of(&dir, id);
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &shell("seq 1 20000")),
            Step::reply(&["One."]),
        ],
    )
    .await;
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c2", "shell", &shell("echo small")),
            Step::reply(&["Two."]),
        ],
    )
    .await;
    drop(session);

    let session = rig
        .harness
        .open_session_with(
            &id,
            tongs_core::workfolder::WorkFolder::new([work.path()]).unwrap(),
        )
        .await
        .unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c3", "shell", &shell("seq 2 20001")),
            Step::reply(&["Three."]),
        ],
    )
    .await;
    let first_question = rig
        .entries(id)
        .await
        .iter()
        .find(|entry| matches!(entry.body, EntryBody::User(_)))
        .unwrap()
        .id;
    session
        .branch(first_question, HeadName::new("b1").unwrap())
        .await
        .unwrap();
    rig.engine.push(vec![
        Step::reply(&[]).call("c4", "shell", &shell("seq 3 20002")),
        Step::reply(&["Four."]),
    ]);
    session.resume_run(CancellationToken::new()).await.unwrap();

    let named = [
        named_log(&output_of(&rig, &session, "c1").await).to_owned(),
        named_log(&output_of(&rig, &session, "c3").await).to_owned(),
        named_log(&output_of(&rig, &session, "c4").await).to_owned(),
    ];
    assert_eq!(
        named.clone().map(PathBuf::from),
        [
            logs.join("shell-1.log"),
            logs.join("shell-2.log"),
            logs.join("shell-3.log")
        ],
        "a reopen and a branch go on from the highest log in the folder"
    );
    assert_eq!(
        [
            std::fs::read_to_string(&named[0]).unwrap(),
            std::fs::read_to_string(&named[1]).unwrap(),
            std::fs::read_to_string(&named[2]).unwrap(),
        ],
        [counted(1, 20000), counted(2, 20001), counted(3, 20002)],
        "each named log still holds its own call's output"
    );
    assert_eq!(
        names_in(&logs),
        ["shell-1.log", "shell-2.log", "shell-3.log"],
        "the uncut call's log was removed, and its number given only to a later call"
    );
}

#[tokio::test]
async fn a_logs_place_that_cannot_take_a_file_leaves_the_call_as_it_was() {
    let (dir, work) = two("logs-broken");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    std::fs::write(logs_of(&dir, session.id()), "not a folder").unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &shell("seq 1 20000")),
            Step::reply(&["Seen."]),
        ],
    )
    .await;
    let entries = rig.entries(session.id()).await;
    let ToolResult::Output { text, exit, .. } = result_of(&entries, "c1") else {
        panic!("the call ran and has its output");
    };
    assert_eq!(exit, Some(0), "the command succeeded");
    assert!(
        text.contains(&format!("{SHOWN} ...]\n")) && !text.contains("all of it is in"),
        "the marker is today's, with no path: {text}"
    );
    std::fs::remove_file(logs_of(&dir, session.id())).unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c2", "shell", &shell("seq 1 20000")),
            Step::reply(&["Seen."]),
        ],
    )
    .await;
    assert_eq!(
        Path::new(named_log(&output_of(&rig, &session, "c2").await)),
        logs_of(&dir, session.id()).join("shell-1.log"),
        "once the place can take a file, the same call is logged and named"
    );
}

#[tokio::test]
async fn a_store_with_no_session_folder_keeps_todays_marker() {
    let work = TempDir::new("logs-memory");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![]);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &shell("seq 1 20000")),
            Step::reply(&["Seen."]),
        ],
    )
    .await;
    let text = output_of(&rig, &session, "c1").await;
    assert!(
        text.contains(&format!("{SHOWN} ...]\n")),
        "no session folder, no log: {text}"
    );

    let (dir, work) = two("logs-memory-control");
    let rig = dir_rig(&dir);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &shell("seq 1 20000")),
            Step::reply(&["Seen."]),
        ],
    )
    .await;
    assert_eq!(
        Path::new(named_log(&output_of(&rig, &session, "c1").await)),
        logs_of(&dir, session.id()).join("shell-1.log"),
        "the same call in a store with folders is logged and named"
    );
}

#[tokio::test]
async fn a_state_folder_given_relative_still_names_a_whole_path_that_read_opens_without_asking() {
    let (dir, work) = two("logs-relative");
    let here = std::env::current_dir().unwrap();
    let up: PathBuf = here.components().skip(1).map(|_| "..").collect();
    let relative = up.join(sessions(&dir).strip_prefix("/").unwrap());
    assert!(
        relative.is_relative(),
        "the store is given a relative folder"
    );
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::AllowOnce)]));
    let rig = rig()
        .store(Arc::new(DirStore::new(relative, Holder::fixed(1))) as Arc<dyn Store>)
        .tools(Arc::clone(&approver) as Arc<dyn Approver>)
        .build(vec![]);
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c1", "shell", &shell("seq 1 20000")),
            Step::reply(&["Seen."]),
        ],
    )
    .await;
    let text = output_of(&rig, &session, "c1").await;
    let path = named_log(&text).to_owned();
    assert!(
        Path::new(&path).is_absolute(),
        "the marker names the log by a whole path: {text}"
    );
    prompt(
        &rig,
        &session,
        vec![
            Step::reply(&[]).call("c2", "read", &json!({ "path": path, "start_line": 19999 })),
            Step::reply(&["Read."]),
        ],
    )
    .await;
    let read = format!("{:?}", result_of(&rig.entries(session.id()).await, "c2"));
    assert!(
        read.contains("20000"),
        "read opens the log the marker names: {read}"
    );
    assert_eq!(
        approver.asked().len(),
        1,
        "only the command asked; the read did not"
    );
}
