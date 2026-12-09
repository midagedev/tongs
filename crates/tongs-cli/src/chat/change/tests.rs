use std::fs;

use super::*;

fn write(content: &str) -> String {
    serde_json::json!({ "path": "src/lib.rs", "content": content }).to_string()
}

fn edit(old: &str, new: &str) -> String {
    serde_json::json!({ "path": "src/lib.rs", "old_text": old, "new_text": new }).to_string()
}

const LIB: &str = "pub fn parse(s: &str) -> i64 {\n    s.parse().unwrap()\n}\n";

#[test]
fn a_whole_file_write_is_the_file_as_it_is_against_the_content() {
    let after = "pub fn parse(s: &str) -> Result<i64, std::num::ParseIntError> {\n    s.trim().parse()\n}\n";
    let change = change("write", &write(after), Some(LIB)).unwrap();
    assert_eq!(
        change.diff,
        "@@ -1,3 +1,3 @@\n\
         -pub fn parse(s: &str) -> i64 {\n\
         -    s.parse().unwrap()\n\
         +pub fn parse(s: &str) -> Result<i64, std::num::ParseIntError> {\n\
         +    s.trim().parse()\n \
         }\n",
        "one hunk, the changed lines and their context; no file header"
    );
    assert_eq!((change.added, change.removed), (2, 2));
    assert_eq!(change.size(), "+2 −2");
}

#[test]
fn a_new_file_is_all_added_lines() {
    let change = change("write", &write("a\nb\n"), None).unwrap();
    assert_eq!(change.diff, "@@ -0,0 +1,2 @@\n+a\n+b\n");
    assert_eq!(change.size(), "+2", "a side with none is left out");
}

#[test]
fn an_edit_is_the_file_with_its_one_replacement() {
    let change = change(
        "edit",
        &edit(
            "    s.parse().unwrap()\n",
            "    s.trim()\n        .parse()\n        .unwrap()\n",
        ),
        Some(LIB),
    )
    .unwrap();
    assert_eq!((change.added, change.removed), (3, 1));
    assert_eq!(change.size(), "+3 −1");
    assert!(
        change.diff.starts_with("@@ -1,3 +1,5 @@\n pub fn parse"),
        "{}",
        change.diff
    );
}

#[test]
fn a_call_the_core_would_refuse_has_no_diff_and_says_why() {
    assert_eq!(
        change("edit", &edit("nowhere", "x"), Some(LIB)),
        Err(NoDiff::NoMatch)
    );
    assert_eq!(
        change("edit", &edit("aa", "b"), Some("aaa")),
        Err(NoDiff::Ambiguous(2)),
        "overlapping places count, as the core counts them"
    );
    assert_eq!(change("edit", &edit("x", "y"), None), Err(NoDiff::Missing));
    assert_eq!(
        change("edit", &edit("", "y"), Some(LIB)),
        Err(NoDiff::Arguments)
    );
    assert_eq!(
        change("write", &write(LIB), Some(LIB)),
        Err(NoDiff::NoChange)
    );
    assert_eq!(
        change("write", r#"{"path":"a"}"#, Some(LIB)),
        Err(NoDiff::Arguments)
    );
    assert_eq!(
        change("shell", "{}", Some(LIB)),
        Err(NoDiff::Arguments),
        "not a file tool"
    );
    assert!(previews("edit") && previews("write") && !previews("shell"));
    assert_eq!(NoDiff::Ambiguous(2).words(), "old_text matches 2 places");
}

#[test]
fn a_removed_line_that_starts_with_dashes_is_a_line_of_the_diff() {
    let change = change("write", &write("x\n"), Some("-- a comment\nx\n")).unwrap();
    assert_eq!(change.diff, "@@ -1,2 +1 @@\n--- a comment\n x\n");
    assert_eq!(change.size(), "−1");
}

#[test]
fn the_file_is_read_as_it_is_or_refused_by_name() {
    let dir = std::env::temp_dir().join(format!("tongs-change-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let text = dir.join("lib.rs");
    fs::write(&text, LIB).unwrap();
    assert_eq!(current(&text), Ok(Some(LIB.to_owned())));
    assert_eq!(current(&dir.join("none.rs")), Ok(None), "no file");
    assert_eq!(current(&dir), Err(NoDiff::Folder));
    let binary = dir.join("blob");
    fs::write(&binary, [0xff, 0xfe, 0]).unwrap();
    assert_eq!(current(&binary), Err(NoDiff::NotText));
    let large = dir.join("large");
    fs::write(&large, vec![b'a'; 1024 * 1024 + 1]).unwrap();
    assert_eq!(current(&large), Err(NoDiff::TooLarge));
    fs::remove_dir_all(&dir).unwrap();
}
