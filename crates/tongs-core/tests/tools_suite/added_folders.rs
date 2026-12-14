use std::fs;

use serde_json::json;

use crate::support::{TempDir, call, cx_of, toolbox};
use tongs_core::tools::ToolError;
use tongs_core::workfolder::{Access, RootFault, WorkFolder, WorkFolderError};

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
    let outside_str = outside.to_str().expect("utf-8");
    let cases = [
        ("read", json!({"path": outside_str})),
        ("list", json!({"path": outside_str})),
        ("grep", json!({"pattern": "x", "path": outside_str})),
        ("write", json!({"path": outside_str, "content": "x"})),
        (
            "edit",
            json!({"path": outside_str, "old_text": "a", "new_text": "b"}),
        ),
        ("move", json!({"from": outside_str, "to": "inside.txt"})),
        ("move", json!({"from": "inside.txt", "to": outside_str})),
    ];
    for (tool, args) in cases {
        let error = call(&toolbox, tool, &args)
            .await
            .expect_err("a path outside every folder");
        let ToolError::WorkFolder(inner) = &error else {
            panic!("{tool}: a work folder refusal: {error:?}");
        };
        assert_eq!(inner.name(), "outside_work_folder", "{tool}");
        let person = inner.to_string();
        assert!(
            person.contains("--add-dir") && person.contains("add_dirs"),
            "{tool}: the text the person reads names both `--add-dir` and `add_dirs`: {person}"
        );
        let model = inner.for_model();
        assert!(
            model.contains("--add-dir"),
            "{tool}: the text the model reads names `--add-dir`: {model}"
        );
    }
}

#[tokio::test]
async fn a_write_into_a_read_only_folder_names_both_the_flag_and_the_config_key() {
    let (dir, work) = rig("added_ro_text");
    let ro_file = dir.join("ref/doc.txt");
    let ro_str = ro_file.to_str().expect("utf-8");
    let toolbox = toolbox(cx_of(work));
    for (tool, args) in [
        ("write", json!({"path": ro_str, "content": "x"})),
        (
            "edit",
            json!({"path": ro_str, "old_text": "reference", "new_text": "changed"}),
        ),
        ("move", json!({"from": ro_str, "to": "moved.txt"})),
    ] {
        let error = call(&toolbox, tool, &args)
            .await
            .expect_err("a write into a read-only folder");
        let ToolError::WorkFolder(inner) = &error else {
            panic!("{tool}: a work folder refusal: {error:?}");
        };
        assert_eq!(inner.name(), "read_only_folder", "{tool}");
        let person = inner.to_string();
        assert!(
            person.contains("--add-dir") && person.contains("add_dirs"),
            "{tool}: the text the person reads names both `--add-dir` and `add_dirs`: {person}"
        );
    }
}
