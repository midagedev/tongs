//! The work folder's overview the first context note carries (`tongs_core::tools::overview`): the lines `list` writes
//! for the top level, by the same walk, bounded, and nothing for a folder with nothing in it.

use std::fs;

use serde_json::json;
use tongs_core::tools::overview;
use tongs_core::workfolder::WorkFolder;

use crate::support::{TempDir, call, cx_over, toolbox};

fn work(dir: &TempDir) -> WorkFolder {
    WorkFolder::new([dir.path()]).expect("grant the folder")
}

#[tokio::test]
async fn the_overview_is_lists_lines_for_the_top_level_with_the_same_ignore_rules() {
    let dir = TempDir::new("overview-lines");
    dir.file("Makefile", "all:\n");
    dir.file("src/main.c", "int main(void) { return 0; }\n");
    dir.file(".gitignore", "build/\n");
    dir.file("build/out.o", "x");
    let text = overview(&work(&dir))
        .await
        .expect("listed")
        .expect("a folder with entries has an overview");
    let listed = call(&toolbox(cx_over(&[dir.path()])), "list", &json!({}))
        .await
        .expect("lists");
    let lines: Vec<&str> = text.lines().skip(1).collect();
    let listed_lines: Vec<&str> = listed.lines().skip(1).collect();
    assert_eq!(
        lines, listed_lines,
        "the same lines as `list`, the .gitignore line included: {text}"
    );
    assert!(lines.contains(&"src/"), "a folder is marked: {text}");
    assert!(
        lines.contains(&"Makefile (5 bytes)"),
        "a file has its size: {text}"
    );
    assert!(
        text.starts_with("The work folder's top level (3 entries, as `list` shows them):\n"),
        "{text}"
    );
}

#[tokio::test]
async fn an_empty_folder_has_no_overview() {
    let dir = TempDir::new("overview-empty");
    assert_eq!(overview(&work(&dir)).await.expect("listed"), None);
}

#[tokio::test]
async fn the_overview_stops_at_forty_lines_and_counts_the_rest() {
    let dir = TempDir::new("overview-many");
    for n in 0..55 {
        dir.file(&format!("f{n:02}.txt"), "");
    }
    let text = overview(&work(&dir))
        .await
        .expect("listed")
        .expect("entries");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        1 + 40 + 1,
        "a head, 40 entries, the count: {text}"
    );
    assert_eq!(lines[41], "[15 more not shown; `list` shows them]");
    assert!(lines[0].contains("(55 entries"), "{text}");
}

#[tokio::test]
async fn the_overview_stays_near_a_kilobyte_whatever_the_names() {
    let dir = TempDir::new("overview-bytes");
    for n in 0..30 {
        dir.file(&format!("{n:02}-{}.txt", "n".repeat(60)), "");
    }
    let text = overview(&work(&dir))
        .await
        .expect("listed")
        .expect("entries");
    let entries: usize = text
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with('['))
        .map(|line| line.len() + 1)
        .sum();
    assert!(entries <= 1024, "{entries} bytes of entries: {text}");
    assert!(
        text.lines()
            .any(|line| line.ends_with("more not shown; `list` shows them]")),
        "the names past the bound are counted: {text}"
    );
}

#[tokio::test]
async fn a_name_that_could_break_the_notes_lines_is_counted_not_shown() {
    let dir = TempDir::new("overview-control");
    dir.file("plain.txt", "");
    let odd = dir.path().join("two\nlines.txt");
    if fs::write(&odd, "").is_err() {
        // A file system that refuses the name cannot hold it, so there is nothing to show.
        return;
    }
    dir.file(&"l".repeat(81), "");
    let text = overview(&work(&dir))
        .await
        .expect("listed")
        .expect("entries");
    assert_eq!(
        text,
        "The work folder's top level (3 entries, as `list` shows them):\nplain.txt (0 bytes)\n[2 names not shown: over \
         80 bytes or holding a control character]",
    );
}
