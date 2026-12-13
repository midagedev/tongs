//! The work folder's branch on the status line: told at start, told again when a turn changed it, and not told when
//! nothing changed.

use std::io;

use tongs_core::entry::{CommandEnd, CommandEntry};
use tongs_core::run::CommandOutcome;

use super::*;
use crate::chat::workspace::{Branch, ProjectName, Unread, Workspace};

fn read(branch: Branch) -> Workspace {
    Workspace {
        branch,
        project: ProjectName::Found("AGENTS.md"),
    }
}

fn on(name: &str) -> Branch {
    Branch::At(name.to_owned())
}

/// A rig on a session whose work folder read as `workspace`.
fn rig_in(workspace: Workspace) -> Rig {
    let mut rig = Rig::new();
    rig.chat.workspace(workspace);
    rig.chat.open(opening(Began::New));
    rig.chat.actions();
    rig
}

// The branch was read once at start; a checkout during the chat left the status line on the old name.
#[test]
fn a_branch_read_after_a_turn_replaces_the_one_on_the_status_line() {
    let mut rig = rig_in(read(on("main")));
    let shown = rig.run_until_quiet();
    assert!(shown.contains("git:main"), "the branch at start:\n{shown}");

    let now = rig.at();
    rig.chat.wake(Wake::Branch(on("feat/x")), now);
    let shown = rig.run_until_quiet();
    assert!(
        shown.contains("git:feat/x") && !shown.contains("git:main"),
        "the branch after the turn replaces it:\n{shown}"
    );
}

#[test]
fn a_branch_that_went_away_is_told_as_none_and_one_that_did_not_change_is_no_event() {
    let mut rig = rig_in(read(on("main")));
    rig.run_until_quiet();
    let now = rig.at();
    rig.chat.wake(Wake::Branch(on("main")), now);
    assert!(
        rig.chat.frame(Mono(rig.now + FRAME_MS + 1)).is_none(),
        "a read that finds the same branch draws nothing"
    );
    let now = rig.at();
    rig.chat.wake(Wake::Branch(Branch::NoRepository), now);
    let shown = rig.run_until_quiet();
    assert!(
        !shown.contains("git:"),
        "no repository, no branch:\n{shown}"
    );
}

#[test]
fn a_head_that_cannot_be_read_now_is_said_once_by_its_row_and_not_again() {
    let mut rig = rig_in(read(on("main")));
    rig.run_until_quiet();
    let broken = Branch::Unreadable(Unread::Disk(io::ErrorKind::PermissionDenied));
    let now = rig.at();
    rig.chat.wake(Wake::Branch(broken.clone()), now);
    let shown = rig.run_until_quiet();
    assert!(
        shown.contains("git_head_unreadable") && !shown.contains("git:main"),
        "the row says it and the stale name is gone:\n{shown}"
    );
    let now = rig.at();
    rig.chat.wake(Wake::Branch(broken), now);
    let after = rig.run_until_quiet();
    assert_eq!(
        after.matches("git_head_unreadable").count(),
        1,
        "the same failure at the next turn is not said again:\n{after}"
    );
}

#[test]
fn a_chat_that_knows_nothing_of_its_folder_tells_the_ui_nothing() {
    let mut rig = rig_in(Workspace::unread());
    let shown = rig.run_until_quiet();
    assert!(!shown.contains("git:"), "{shown}");
}

// The branch is read once at start; what makes the status line follow a checkout is the controller asking for it again
// when a turn ends, by a run or by a shell line.
#[test]
fn a_run_that_ends_and_a_shell_line_that_ends_each_ask_for_the_branch_once() {
    let mut rig = Rig::new();
    rig.send("hello");
    rig.end(Stop::EndTurn);
    let asked = rig.asked_of_runtime();
    assert_eq!(
        asked
            .iter()
            .filter(|action| matches!(action, Action::ReadBranch))
            .count(),
        1,
        "a run's end reads the branch again: {asked:?}"
    );

    let mut rig = Rig::new();
    rig.typed("!ls");
    rig.key(Key::plain(KeyCode::Enter));
    rig.prompts();
    rig.chat.shell_done(Finish::Returned(Ok(CommandOutcome {
        entry: CommandEntry {
            command: "ls".to_owned(),
            ended: CommandEnd::Exited { code: 0 },
            output: String::new(),
        },
        stopped_background: false,
    })));
    let asked = rig.asked_of_runtime();
    assert_eq!(
        asked
            .iter()
            .filter(|action| matches!(action, Action::ReadBranch))
            .count(),
        1,
        "a shell line's end reads the branch again: {asked:?}"
    );
}
