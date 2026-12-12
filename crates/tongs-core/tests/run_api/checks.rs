#![cfg(test)]
//! The check after a write, through the loop: what the model reads after `write` and `edit`, and what the journal keeps
//! of it with the call (design §7.1). The scripted engine calls the real tools on a temporary directory.

use std::sync::Arc;

use serde_json::json;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, ToolResult};
use tongs_core::run::UserInput;
use tongs_core::tools::{AllowAll, CheckRecord, Concluded, ContentDigest, last_check};

use super::support::{Step, TempDir, result_of, rig, tool_spec};

#[tokio::test]
async fn a_write_cut_off_is_named_to_the_model_and_the_check_is_kept_with_the_call() {
    let dir = TempDir::new("check-in-run");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call(
            "c1",
            "write",
            &json!({"path": "add.js", "content": "function add(a, b) {\n  return a + b;\n"}),
        ),
        Step::reply(&[]).call(
            "c2",
            "edit",
            &json!({"path": "add.js", "old_text": "a + b;\n", "new_text": "a + b;\n}\n"}),
        ),
        Step::reply(&["Fixed."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session
        .prompt(UserInput::typed("Write add."), CancellationToken::new())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;

    let ToolResult::Output { text, check, .. } = result_of(&entries, "c1") else {
        panic!("the write returned");
    };
    assert_eq!(
        text,
        "created add.js (37 bytes)\nnote: check add.js (balance scan): 1 new\nadd.js:1: `{` opened here is never closed\n    function add(a, b) {",
        "the model reads which opener was never closed, and on which line"
    );
    let first = check.expect("the journal keeps the check with the call");
    assert_eq!(
        (first.concluded, first.open, first.new),
        (Concluded::Found, 1, 1),
        "one finding, new"
    );

    let ToolResult::Output { text, check, .. } = result_of(&entries, "c2") else {
        panic!("the edit returned");
    };
    assert_eq!(
        text,
        "edited add.js (lines 2-3)\nnote: check add.js (balance scan): no findings now; 1 were open",
        "the edit that closed the block is told the finding is gone"
    );
    let second = check.expect("and so is this one");
    assert_eq!(second.concluded, Concluded::Clean, "clean now");

    // What a later feature asks of the journal: the last check of a file, and whether the file is still what it checked.
    let records: Vec<CheckRecord> = entries
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Tool(tool) = &entry.body {
                tool.result.check().cloned()
            } else {
                None
            }
        })
        .collect();
    let on_disk = std::fs::read(dir.path().join("add.js")).unwrap();
    let last = last_check(&records, "add.js", ContentDigest::of(&on_disk)).expect("a check");
    assert_eq!(last.record, &second, "the edit's check is the last");
    assert!(!last.stale, "the file is what was checked");
    std::fs::write(dir.path().join("add.js"), b"changed by a command\n").unwrap();
    let changed = std::fs::read(dir.path().join("add.js")).unwrap();
    assert!(
        last_check(&records, "add.js", ContentDigest::of(&changed))
            .expect("a check")
            .stale,
        "a change the tools did not make is seen as one"
    );
}
