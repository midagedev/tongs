//! The work-folder limit on a real disk: symlink escapes, `..`, a root that is itself a link, a path replaced by a
//! link between plan and run, and case-insensitive volumes. The Windows forms are unit tests of the pure resolver,
//! inside the crate.

use std::fs;

use serde_json::json;

use crate::support::{TempDir, call, cx_over, toolbox, toolbox_with};
use tongs_core::tools::ToolError;
use tongs_core::workfolder::{WorkFolder, WorkFolderError};

fn outside(error: &WorkFolderError) -> bool {
    matches!(error, WorkFolderError::Outside { .. })
}

#[test]
fn dot_dot_and_absolute_paths_are_judged_after_resolving() {
    let dir = TempDir::new("wf_dotdot");
    dir.dir("proj/src");
    dir.file("secret.txt", "outside");
    let work = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    assert!(
        work.resolve("src/../src/a.rs").is_ok(),
        "a `..` that stays inside is fine"
    );
    for text in [
        "../secret.txt",
        "src/../../secret.txt",
        dir.join("secret.txt").to_str().expect("utf-8"),
        "/etc/passwd",
    ] {
        let error = work.resolve(text).expect_err("leaves the folder");
        assert!(
            outside(&error),
            "{text} is outside_work_folder, got {error:?}"
        );
        assert_eq!(
            error.name(),
            "outside_work_folder",
            "the refusal has its name"
        );
    }
}

#[test]
fn a_link_that_points_out_is_followed_and_refused_whether_or_not_its_target_exists() {
    let dir = TempDir::new("wf_links");
    dir.dir("proj");
    dir.file("outside/real.txt", "outside");
    dir.link("proj/to_dir", dir.join("outside"));
    dir.link("proj/to_file", dir.join("outside/real.txt"));
    dir.link("proj/dangling", dir.join("outside/not-yet.txt"));
    dir.link("proj/relative", "../outside/real.txt");
    let work = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    for text in [
        "to_dir",
        "to_dir/real.txt",
        "to_file",
        "dangling",
        "relative",
        "to_dir/../outside/real.txt",
    ] {
        let error = work.resolve(text).expect_err("leads out through a link");
        assert!(
            outside(&error),
            "{text} is outside_work_folder, got {error:?}"
        );
    }
}

#[test]
fn dot_dot_after_a_link_goes_up_from_the_links_target_not_from_the_link() {
    let dir = TempDir::new("wf_dotdot_link");
    dir.dir("proj");
    dir.dir("outside");
    dir.link("proj/to_dir", dir.join("outside"));
    let work = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    let back = work
        .resolve("to_dir/../proj/x")
        .expect("outside/.. is the parent, and proj/x is inside again");
    assert_eq!(
        back.shown(),
        "x",
        "the `..` was applied after the link was followed (read lexically it would be `proj/x`)"
    );
    let up = work
        .resolve("to_dir/..")
        .expect_err("the parent of outside is not proj");
    assert!(
        outside(&up),
        "lexically `to_dir/..` is proj, physically it is the folder holding outside: {up:?}"
    );
}

#[test]
fn a_link_that_stays_inside_resolves_to_its_target() {
    let dir = TempDir::new("wf_inside_link");
    dir.file("proj/real/a.txt", "a");
    dir.link("proj/alias", "real");
    let work = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    let path = work.resolve("alias/a.txt").expect("inside");
    assert_eq!(
        path.shown(),
        "real/a.txt",
        "the link is followed to where it leads"
    );
    assert_eq!(
        path.as_path(),
        dir.join("proj/real/a.txt"),
        "the absolute place is the target's"
    );
}

#[test]
fn a_root_that_is_itself_a_link_is_the_place_it_leads_to() {
    let dir = TempDir::new("wf_root_link");
    dir.file("real/a.txt", "a");
    dir.dir("other");
    dir.link("granted", dir.join("real"));
    let work = WorkFolder::new([dir.join("granted")]).expect("a link to a directory is a root");
    assert_eq!(
        work.roots(),
        [dir.join("real").to_string_lossy()],
        "the root is where the link leads"
    );
    assert!(
        work.resolve("a.txt").is_ok(),
        "a file under the link's target is inside"
    );
    let through_the_link = work
        .resolve(dir.join("granted/a.txt").to_str().expect("utf-8"))
        .expect("the link's own spelling reaches the same place");
    assert_eq!(
        through_the_link.shown(),
        "a.txt",
        "both spellings are one place"
    );
    assert!(
        outside(
            &work
                .resolve("../other")
                .expect_err("a sibling of the target")
        ),
        "the sibling of the real directory is outside"
    );
}

#[test]
fn a_root_must_be_an_existing_absolute_directory() {
    let dir = TempDir::new("wf_bad_root");
    dir.file("file.txt", "x");
    for root in [
        dir.join("missing"),
        dir.join("file.txt"),
        "relative/path".into(),
    ] {
        assert!(
            matches!(
                WorkFolder::new([&root]),
                Err(WorkFolderError::BadRoot { .. })
            ),
            "{root:?} cannot be a root"
        );
    }
}

#[test]
fn a_path_replaced_by_a_link_between_plan_and_run_is_refused_at_run() {
    let dir = TempDir::new("wf_swap");
    dir.dir("proj");
    dir.file("outside/stolen.txt", "outside");
    dir.file("proj/notes.txt", "mine");
    let work = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    let planned = work.resolve("notes.txt").expect("a file inside");
    work.recheck(&planned).expect("unchanged, it passes again");
    fs::remove_file(dir.join("proj/notes.txt")).expect("remove the file");
    dir.link("proj/notes.txt", dir.join("outside/stolen.txt"));
    let error = work.recheck(&planned).expect_err("now a link that leaves");
    assert!(
        outside(&error),
        "the run's second check refuses it, got {error:?}"
    );
}

#[test]
fn a_path_that_now_leads_to_another_place_inside_is_named_changed() {
    let dir = TempDir::new("wf_changed");
    dir.file("proj/a.txt", "a");
    dir.file("proj/b.txt", "b");
    let work = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    dir.link("proj/alias.txt", "a.txt");
    let planned = work.resolve("alias.txt").expect("alias to a");
    fs::remove_file(dir.join("proj/alias.txt")).expect("remove the link");
    dir.link("proj/alias.txt", "b.txt");
    assert_eq!(
        work.recheck(&planned),
        Err(WorkFolderError::Changed {
            requested: "alias.txt".to_owned()
        }),
        "the approved effect was a.txt and the run would touch b.txt"
    );
}

#[tokio::test]
async fn the_tools_recheck_at_run_so_a_swap_after_approval_does_not_write_outside() {
    let dir = TempDir::new("wf_swap_tool");
    dir.dir("proj");
    dir.file("outside/stolen.txt", "outside");
    let toolbox = toolbox(cx_over(&[&dir.join("proj")]));
    let prepared = toolbox
        .prepare("write", r#"{"path":"notes.txt","content":"new"}"#)
        .expect("a new file inside is planned");
    let cancel = tokio_util::sync::CancellationToken::new();
    let admitted = toolbox
        .admit(prepared, &cancel)
        .await
        .expect("the test's toolbox allows everything");
    dir.link("proj/notes.txt", dir.join("outside/stolen.txt"));
    let error = toolbox
        .run(admitted, &cancel)
        .await
        .expect_err("the link appeared after the plan");
    assert!(
        matches!(&error, ToolError::WorkFolder(inner) if outside(inner)),
        "the run's re-check refuses it by name, got {error:?}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("outside/stolen.txt")).expect("read"),
        "outside",
        "nothing was written through the link"
    );
}

#[tokio::test]
async fn every_path_tool_resolves_its_paths_again_at_the_run() {
    // (tool, arguments, the planned path that gets swapped for a link, whether it is a folder)
    let cases = [
        ("read", json!({"path": "victim"}), "victim", false),
        (
            "write",
            json!({"path": "victim", "content": "x"}),
            "victim",
            false,
        ),
        (
            "edit",
            json!({"path": "victim", "old_text": "mine", "new_text": "x"}),
            "victim",
            false,
        ),
        (
            "move",
            json!({"from": "victim", "to": "moved"}),
            "victim",
            false,
        ),
        ("list", json!({"path": "victim"}), "victim", true),
        (
            "grep",
            json!({"pattern": "s", "path": "victim"}),
            "victim",
            true,
        ),
    ];
    for (tool, args, swapped, is_dir) in cases {
        let dir = TempDir::new(&format!("wf_recheck_{tool}"));
        dir.dir("proj");
        dir.file("outside/real.txt", "secret outside");
        dir.dir("outside/real_dir");
        dir.file("outside/real_dir/inner.txt", "secret inside a folder");
        if is_dir {
            dir.file("proj/victim/inner.txt", "mine");
        } else {
            dir.file("proj/victim", "mine");
        }
        let toolbox = toolbox(cx_over(&[&dir.join("proj")]));
        let prepared = toolbox
            .prepare(tool, &args.to_string())
            .unwrap_or_else(|error| panic!("{tool} plans: {error}"));
        let cancel = tokio_util::sync::CancellationToken::new();
        let admitted = toolbox
            .admit(prepared, &cancel)
            .await
            .unwrap_or_else(|error| panic!("{tool} is allowed: {error}"));
        let place = dir.join(&format!("proj/{swapped}"));
        if is_dir {
            fs::remove_dir_all(&place).expect("remove the folder");
            dir.link(&format!("proj/{swapped}"), dir.join("outside/real_dir"));
        } else {
            fs::remove_file(&place).expect("remove the file");
            dir.link(&format!("proj/{swapped}"), dir.join("outside/real.txt"));
        }
        let error = toolbox
            .run(admitted, &cancel)
            .await
            .expect_err("the planned path now leads out");
        assert_eq!(
            error.name(),
            "outside_work_folder",
            "{tool}: the run resolves the path again and refuses what leads out ({error})"
        );
        assert_eq!(
            fs::read_to_string(dir.join("outside/real.txt")).expect("read"),
            "secret outside",
            "{tool}: nothing was written through the link"
        );
        assert!(
            dir.join("outside/real.txt").exists()
                && dir.join("outside/real_dir/inner.txt").exists(),
            "{tool}: nothing outside was moved"
        );
    }
}

#[tokio::test]
async fn an_unreachable_path_never_reaches_the_approver() {
    use std::sync::Arc;

    use tongs_core::tools::Scripted;
    let dir = TempDir::new("wf_before_approval");
    dir.dir("proj");
    let approver = Arc::new(Scripted::new(Vec::new()));
    let toolbox = toolbox_with(cx_over(&[&dir.join("proj")]), Arc::clone(&approver) as _);
    let error = call(
        &toolbox,
        "write",
        &serde_json::json!({"path": "../x", "content": "x"}),
    )
    .await
    .expect_err("outside");
    assert_eq!(error.name(), "outside_work_folder", "refused by name");
    assert!(
        approver.asked().is_empty(),
        "outside_work_folder comes before any approval"
    );
}

/// Whether the volume under `dir` ignores letter case, found by asking.
fn volume_ignores_case(dir: &TempDir) -> bool {
    let probe = dir.file("CaseProbe.txt", "x");
    let swapped = probe.with_file_name("caseprobe.TXT");
    fs::symlink_metadata(swapped).is_ok()
}

#[test]
fn letter_case_counts_only_where_the_volume_says_it_does() {
    let dir = TempDir::new("wf_case");
    dir.file("Proj/a.txt", "a");
    let work = WorkFolder::new([dir.join("Proj")]).expect("grant Proj");
    let swapped_root = dir.join("proj/a.txt");
    let result = work.resolve(swapped_root.to_str().expect("utf-8"));
    if volume_ignores_case(&dir) {
        assert_eq!(
            result
                .expect("the same directory under another spelling is inside")
                .shown(),
            "a.txt",
            "on a volume that ignores case /proj is /Proj"
        );
    } else {
        assert!(
            outside(&result.expect_err("a different directory on a case-sensitive volume")),
            "on a case-sensitive volume /proj is not /Proj"
        );
    }
}

#[test]
fn no_granted_folder_is_not_granted() {
    assert_eq!(
        WorkFolder::none().resolve("a.txt"),
        Err(WorkFolderError::NotGranted),
        "a session with no folder refuses by name"
    );
}

#[test]
fn a_link_loop_and_a_file_used_as_a_directory_are_named() {
    let dir = TempDir::new("wf_loop");
    dir.file("proj/file.txt", "x");
    dir.link("proj/a", "b");
    dir.link("proj/b", "a");
    let work = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    assert!(
        matches!(
            work.resolve("a/x"),
            Err(WorkFolderError::SymlinkLoop { .. })
        ),
        "links in a circle are a named loop"
    );
    assert!(
        matches!(
            work.resolve("file.txt/x"),
            Err(WorkFolderError::NotADirectory { .. })
        ),
        "a file used as a directory is named"
    );
}
