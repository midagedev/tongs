//! Folders granted beside the work folder (`WorkFolder::granting`): the file tools read, list and search a read-only one
//! and refuse a write, an edit and a move into or out of it by name, a link cannot carry a write into it or a path out
//! of it, and the one decision, `writable_roots`, is what the shell's sandbox is handed.

use std::fs;

use serde_json::json;

use crate::support::{TempDir, call, cx_of, toolbox};
use tongs_core::tools::ToolError;
use tongs_core::workfolder::{Access, RootFault, WorkFolder, WorkFolderError};

/// `proj` (read-write), `ref` (read-only, holds `doc.txt`) and `extra` (read-write), each granted by its real path.
fn rig(test: &str) -> (TempDir, WorkFolder) {
    let dir = TempDir::new(test);
    dir.dir("proj");
    dir.file("ref/doc.txt", "reference text\n");
    dir.dir("extra");
    let work = WorkFolder::granting([
        (dir.join("proj"), Access::ReadWrite),
        (dir.join("ref"), Access::ReadOnly),
        (dir.join("extra"), Access::ReadWrite),
    ])
    .expect("grant three folders");
    (dir, work)
}

fn read_only(error: &ToolError) -> bool {
    matches!(
        error,
        ToolError::WorkFolder(WorkFolderError::ReadOnly { .. })
    )
}

#[tokio::test]
async fn a_read_only_folder_is_read_listed_and_searched_and_a_write_edit_or_move_into_or_out_of_it_is_refused()
 {
    let (dir, work) = rig("added_ro");
    let toolbox = toolbox(cx_of(work));
    let doc = dir.join("ref/doc.txt");
    let doc = doc.to_str().expect("utf-8");
    let read = call(&toolbox, "read", &json!({"path": doc}))
        .await
        .expect("a read-only folder is read");
    assert!(read.contains("reference text"), "{read}");
    let listed = call(
        &toolbox,
        "list",
        &json!({"path": dir.join("ref").to_str().expect("utf-8")}),
    )
    .await
    .expect("and listed");
    assert!(listed.contains("doc.txt"), "{listed}");
    let found = call(
        &toolbox,
        "grep",
        &json!({"pattern": "reference", "path": dir.join("ref").to_str().expect("utf-8")}),
    )
    .await
    .expect("and searched");
    assert!(found.contains("doc.txt"), "{found}");

    let new = dir.join("ref/new.txt");
    let error = call(
        &toolbox,
        "write",
        &json!({"path": new.to_str().expect("utf-8"), "content": "x"}),
    )
    .await
    .expect_err("a write into a read-only folder");
    assert!(read_only(&error), "{error:?}");
    assert!(!new.exists(), "nothing was written");
    let error = call(
        &toolbox,
        "edit",
        &json!({"path": doc, "old_text": "reference", "new_text": "changed"}),
    )
    .await
    .expect_err("an edit in a read-only folder");
    assert!(read_only(&error), "{error:?}");
    assert_eq!(
        fs::read_to_string(doc).expect("still there"),
        "reference text\n",
        "the file is as it was"
    );
    fs::write(dir.join("proj/a.txt"), "a").expect("a file to move");
    for (from, to) in [
        (dir.join("proj/a.txt"), dir.join("ref/a.txt")),
        (dir.join("ref/doc.txt"), dir.join("proj/doc.txt")),
    ] {
        let error = call(
            &toolbox,
            "move",
            &json!({"from": from.to_str().expect("utf-8"), "to": to.to_str().expect("utf-8")}),
        )
        .await
        .expect_err("a move into or out of a read-only folder");
        assert!(read_only(&error), "{from:?} -> {to:?}: {error:?}");
    }
    assert!(
        dir.join("proj/a.txt").exists()
            && dir.join("ref/doc.txt").exists()
            && !dir.join("ref/a.txt").exists(),
        "no move happened"
    );
    // A read-write folder beside it takes the same calls.
    let extra = dir.join("extra/w.txt");
    call(
        &toolbox,
        "write",
        &json!({"path": extra.to_str().expect("utf-8"), "content": "w"}),
    )
    .await
    .expect("a read-write added folder takes a write");
    assert_eq!(fs::read_to_string(extra).expect("written"), "w");
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_cannot_carry_a_write_into_a_read_only_folder_or_a_path_out_of_a_granted_one() {
    let (dir, work) = rig("added_links");
    dir.dir("outside");
    dir.link("proj/into_ref", dir.join("ref"));
    dir.link("ref/out", dir.join("outside"));
    let toolbox = toolbox(cx_of(work));
    let error = call(
        &toolbox,
        "write",
        &json!({"path": "into_ref/sneaky.txt", "content": "x"}),
    )
    .await
    .expect_err("a link in the work folder that leads into a read-only one");
    assert!(read_only(&error), "{error:?}");
    assert!(!dir.join("ref/sneaky.txt").exists());
    let out = dir.join("ref/out/f.txt");
    let error = call(
        &toolbox,
        "read",
        &json!({"path": out.to_str().expect("utf-8")}),
    )
    .await
    .expect_err("a link in a granted folder that leads out of every one");
    assert!(
        matches!(
            error,
            ToolError::WorkFolder(WorkFolderError::Outside { .. })
        ),
        "{error:?}"
    );
}

#[test]
fn a_read_only_folder_that_overlaps_another_is_refused_by_name_and_two_read_write_ones_may() {
    let dir = TempDir::new("added_overlap");
    dir.dir("proj/sub");
    dir.dir("other");
    for (first, second) in [
        (
            (dir.join("proj"), Access::ReadWrite),
            (dir.join("proj/sub"), Access::ReadOnly),
        ),
        (
            (dir.join("proj/sub"), Access::ReadOnly),
            (dir.join("proj"), Access::ReadWrite),
        ),
        (
            (dir.join("proj"), Access::ReadWrite),
            (dir.join("proj"), Access::ReadOnly),
        ),
    ] {
        let Err(WorkFolderError::BadRoot { why, .. }) = WorkFolder::granting([first, second])
        else {
            panic!("an overlap with a read-only folder is a bad root");
        };
        assert!(matches!(why, RootFault::Overlaps { .. }), "{why:?}");
    }
    WorkFolder::granting([
        (dir.join("proj"), Access::ReadWrite),
        (dir.join("proj/sub"), Access::ReadWrite),
        (dir.join("other"), Access::ReadOnly),
    ])
    .expect("nested read-write folders are one decision; a disjoint read-only one is fine");
}

#[test]
fn the_writable_roots_are_the_read_write_ones_and_the_added_ones_are_all_but_the_first_with_their_access()
 {
    let (dir, work) = rig("added_decision");
    assert_eq!(
        work.writable_roots(),
        [dir.join("proj"), dir.join("extra")].map(|path| fs::canonicalize(path)
            .expect("exists")
            .to_str()
            .expect("utf-8")
            .to_owned()),
        "the one list the shell's sandbox is handed leaves the read-only folder out"
    );
    let added = work.added();
    assert_eq!(
        added.iter().map(|each| each.access).collect::<Vec<_>>(),
        [Access::ReadOnly, Access::ReadWrite]
    );
    assert_eq!(work.roots().len(), 3, "the tools still reach all three");
}

#[tokio::test]
async fn a_path_outside_every_folder_is_refused_by_name_and_both_texts_say_how_a_folder_is_granted()
{
    let (dir, work) = rig("added_outside");
    let toolbox = toolbox(cx_of(work));
    let outside = dir.join("elsewhere.txt");
    let error = call(
        &toolbox,
        "read",
        &json!({"path": outside.to_str().expect("utf-8")}),
    )
    .await
    .expect_err("a path outside every folder");
    let ToolError::WorkFolder(inner) = &error else {
        panic!("a work folder refusal: {error:?}");
    };
    assert_eq!(inner.name(), "outside_work_folder");
    for (who, text) in [
        ("the model", inner.for_model()),
        ("the person", inner.to_string()),
    ] {
        assert!(
            text.contains("--add-dir"),
            "the text {who} reads names the flag that grants a folder: {text}"
        );
    }
}
