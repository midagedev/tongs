//! A path whose first component is `~` is the person's home folder, read by the work-folder resolver and by no tool on its
//! own: it is judged like any absolute path, and is never a folder named `~` in the work folder. Every home here is a
//! temporary directory handed to the folder; no test reads or touches the real one.

use std::fs;

use serde_json::json;
use tongs_core::tools::ToolError;
use tongs_core::workfolder::{Access, WorkFolder, WorkFolderError};

use crate::support::{TempDir, call, cx_of, toolbox};

/// `proj` is the work folder and `home` is the person's home folder, a sibling of it that holds `secret.txt`.
fn rig(test: &str) -> (TempDir, WorkFolder) {
    let dir = TempDir::new(test);
    dir.dir("proj");
    dir.file("home/secret.txt", "home text\n");
    let work = WorkFolder::new([dir.join("proj")])
        .expect("grant proj")
        .with_home(dir.join("home").to_str().expect("utf-8"));
    (dir, work)
}

fn refusal(error: ToolError) -> WorkFolderError {
    let ToolError::WorkFolder(refused) = error else {
        panic!("a work-folder refusal was expected, got {error:?}");
    };
    refused
}

#[tokio::test]
async fn every_file_tool_refuses_a_tilde_path_outside_the_work_folder_and_creates_nothing() {
    let (dir, work) = rig("tilde_outside");
    let toolbox = toolbox(cx_of(work));
    let home = dir.join("home");
    let resolved = |rest: &str| format!("{}{rest}", home.display());
    for (tool, args, requested, leads_to) in [
        (
            "write",
            json!({"path": "~/www/index.html", "content": "x"}),
            "~/www/index.html",
            resolved("/www/index.html"),
        ),
        (
            "edit",
            json!({"path": "~/secret.txt", "old_text": "home", "new_text": "changed"}),
            "~/secret.txt",
            resolved("/secret.txt"),
        ),
        (
            "read",
            json!({"path": "~/secret.txt"}),
            "~/secret.txt",
            resolved("/secret.txt"),
        ),
        ("list", json!({"path": "~"}), "~", resolved("")),
        (
            "grep",
            json!({"pattern": "home", "path": "~/"}),
            "~/",
            resolved(""),
        ),
        (
            "move",
            json!({"from": "~/secret.txt", "to": "moved.txt"}),
            "~/secret.txt",
            resolved("/secret.txt"),
        ),
        (
            "move",
            json!({"from": "proj-new.txt", "to": "~/moved.txt"}),
            "~/moved.txt",
            resolved("/moved.txt"),
        ),
        (
            "shell",
            json!({"command": "true", "cwd": "~"}),
            "~",
            resolved(""),
        ),
    ] {
        let error = refusal(
            call(&toolbox, tool, &args)
                .await
                .expect_err("a path in the home folder is outside the work folder"),
        );
        assert_eq!(
            error,
            WorkFolderError::Outside {
                requested: requested.to_owned(),
                resolved: leads_to,
                roots: vec![dir.join("proj").to_string_lossy().into_owned()],
            },
            "{tool} {args}: the refusal names the home folder's place, not the work folder's"
        );
        assert_eq!(error.name(), "outside_work_folder", "{tool}");
    }
    assert!(!dir.join("proj/~").exists(), "no folder named `~` was made");
    assert!(!home.join("www").exists(), "nothing was made in the home");
    assert!(!home.join("moved.txt").exists(), "nor moved into it");
    assert!(!dir.join("proj/moved.txt").exists(), "nor out of it");
    assert_eq!(
        fs::read_to_string(home.join("secret.txt")).expect("still there"),
        "home text\n",
        "the home folder's file is as it was"
    );
}

#[tokio::test]
async fn a_tilde_path_is_inside_when_the_home_folder_is_the_work_folder_or_inside_it() {
    let dir = TempDir::new("tilde_inside");
    dir.dir("home/proj");
    let home = dir.join("home");
    let home_text = home.to_str().expect("utf-8");
    // The home folder is the work folder.
    let equal = WorkFolder::new([&home])
        .expect("grant home")
        .with_home(home_text);
    let toolbox_equal = toolbox(cx_of(equal));
    assert_eq!(
        call(
            &toolbox_equal,
            "write",
            &json!({"path": "~/a/b.txt", "content": "in home"})
        )
        .await
        .expect("home is the work folder"),
        "created a/b.txt (7 bytes)",
        "the result shows the place it was made, relative to the work folder, as it shows every path"
    );
    assert_eq!(
        fs::read_to_string(home.join("a/b.txt")).expect("written below home"),
        "in home"
    );
    assert!(!home.join("~").exists(), "and no folder named `~`");
    let listed = call(&toolbox_equal, "list", &json!({"path": "~"}))
        .await
        .expect("`~` is the work folder itself");
    assert!(
        listed.contains("a/") && listed.contains("proj/"),
        "{listed}"
    );
    // The home folder is inside the work folder.
    let wide = WorkFolder::new([dir.path()])
        .expect("grant the parent")
        .with_home(home_text);
    let toolbox_wide = toolbox(cx_of(wide));
    let prepared = toolbox_wide
        .prepare(
            "write",
            &json!({"path": "~/proj/n.txt", "content": "x"}).to_string(),
        )
        .expect("a home inside the work folder");
    let card: Vec<String> = prepared
        .plan()
        .effects()
        .iter()
        .map(tongs_core::tools::Effect::describe)
        .collect();
    assert_eq!(
        card,
        ["write home/proj/n.txt"],
        "the approval card names the place the write goes to, never a `~` that reads as another"
    );
    call(
        &toolbox_wide,
        "write",
        &json!({"path": "~/proj/n.txt", "content": "x"}),
    )
    .await
    .expect("written");
    assert!(home.join("proj/n.txt").is_file(), "where the card said");
    assert!(!dir.join("~").exists(), "no folder named `~`");
}

#[tokio::test]
async fn a_tilde_with_a_name_is_refused_by_name_with_and_without_a_home() {
    let (dir, homed) = rig("tilde_named");
    let bare = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    for (work, label) in [(homed, "with a home"), (bare, "without one")] {
        let toolbox = toolbox(cx_of(work));
        for (tool, args, requested) in [
            ("write", json!({"path": "~bob/x", "content": "x"}), "~bob/x"),
            ("read", json!({"path": "~root"}), "~root"),
            ("list", json!({"path": "~+"}), "~+"),
        ] {
            let error = refusal(
                call(&toolbox, tool, &args)
                    .await
                    .expect_err("another user's home is not expanded"),
            );
            assert_eq!(
                error,
                WorkFolderError::OtherHome {
                    requested: requested.to_owned()
                },
                "{tool} {label}"
            );
            assert_eq!(error.name(), "other_home");
            assert!(
                error.to_string().contains(&format!("./{requested}")),
                "the way to a file of that name is in the text: {error}"
            );
        }
    }
    assert!(!dir.join("proj/~bob").exists(), "no folder was made");
}

#[tokio::test]
async fn without_a_home_a_tilde_path_is_no_home_and_never_a_folder_named_tilde() {
    let dir = TempDir::new("tilde_no_home");
    dir.dir("proj");
    let work = WorkFolder::new([dir.join("proj")]).expect("grant proj");
    let toolbox = toolbox(cx_of(work));
    for (tool, args, requested) in [
        (
            "write",
            json!({"path": "~/www/index.html", "content": "x"}),
            "~/www/index.html",
        ),
        ("read", json!({"path": "~/x"}), "~/x"),
        ("list", json!({"path": "~"}), "~"),
    ] {
        let error = refusal(
            call(&toolbox, tool, &args)
                .await
                .expect_err("no home is known"),
        );
        assert_eq!(
            error,
            WorkFolderError::NoHome {
                requested: requested.to_owned()
            },
            "{tool}"
        );
        assert_eq!(error.name(), "no_home");
    }
    assert!(
        !dir.join("proj/~").exists(),
        "`~/www/index.html` made no folder named `~` in the work folder"
    );
    let relative = WorkFolder::new([dir.join("proj")])
        .expect("grant proj")
        .with_home("not/absolute");
    let relative = crate::support::toolbox(cx_of(relative));
    assert_eq!(
        refusal(
            call(&relative, "list", &json!({"path": "~"}))
                .await
                .expect_err("a relative home is no home")
        )
        .name(),
        "no_home",
        "a home that is no absolute path is none, and says so by name"
    );
}

#[tokio::test]
async fn a_dot_slash_tilde_is_the_folder_with_that_name_and_is_shown_so_that_it_reads_back() {
    let (dir, work) = rig("tilde_literal");
    let toolbox = toolbox(cx_of(work));
    assert_eq!(
        call(
            &toolbox,
            "write",
            &json!({"path": "./~/x.txt", "content": "literal"})
        )
        .await
        .expect("a folder named ~ in the work folder"),
        "created ./~/x.txt (7 bytes)",
        "shown with its `./`, because `~/x.txt` sent back would be the home folder's"
    );
    assert_eq!(
        fs::read_to_string(dir.join("proj/~/x.txt")).expect("in the folder named ~"),
        "literal"
    );
    assert!(!dir.join("home/x.txt").exists(), "not in the home folder");
    let back = call(&toolbox, "read", &json!({"path": "./~/x.txt"}))
        .await
        .expect("the shown form reads back");
    assert!(back.starts_with("./~/x.txt (1 lines)"), "{back}");
    let home_file = call(&toolbox, "read", &json!({"path": "~/secret.txt"})).await;
    assert!(
        matches!(
            home_file.map_err(refusal),
            Err(WorkFolderError::Outside { .. })
        ),
        "while `~/secret.txt` is the home folder's file"
    );
}

#[tokio::test]
async fn a_home_granted_for_reading_is_read_through_tilde_and_follows_the_read_only_rule() {
    let dir = TempDir::new("tilde_read_only");
    dir.dir("proj");
    dir.file("home/secret.txt", "home text\n");
    let home = dir.join("home");
    let work = WorkFolder::granting([
        (dir.join("proj"), Access::ReadWrite),
        (home.clone(), Access::ReadOnly),
    ])
    .expect("grant both")
    .with_home(home.to_str().expect("utf-8"));
    let toolbox = toolbox(cx_of(work));
    let read = call(&toolbox, "read", &json!({"path": "~/secret.txt"}))
        .await
        .expect("a read-only folder is read");
    assert!(
        read.starts_with(&format!("{}/secret.txt (1 lines)", home.display())),
        "with two folders granted every path is shown in full: {read}"
    );
    let error = refusal(
        call(
            &toolbox,
            "write",
            &json!({"path": "~/new.txt", "content": "x"}),
        )
        .await
        .expect_err("a write into a read-only folder"),
    );
    assert_eq!(error.name(), "read_only_folder", "{error:?}");
    assert!(!home.join("new.txt").exists(), "nothing was written");
}
