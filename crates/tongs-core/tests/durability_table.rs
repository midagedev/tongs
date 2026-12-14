#![cfg(test)]
//! The table "What a crash can lose" in `docs/design.md` §3.3 says what the code does. Its kinds are the journal's kinds,
//! and each `floor` cell is the durability the journal gives the kind when a caller asks only for `Written`: every kind is
//! appended that way to a store that records what it was asked, and the answers are read off the store.
//!
//! The `run asks` cells are what the run loop asks above the floor. They are not read here: that needs a run that
//! writes every kind, and they are read from the call sites by review (the document says so). What this test holds of
//! them is that no row claims less than its floor: a row whose floor is `Synced` has nothing to ask.

use std::sync::{Arc, Mutex};

use tongs_core::BoxFuture;
use tongs_core::entry::{Entry, Kind};
use tongs_core::ids::SessionId;
use tongs_core::journal::Journal;
use tongs_core::store::{Durability, MemStore, Store, StoreError, StoreLock};
use tongs_core::units::Bytes;

const DESIGN: &str = include_str!("../../../docs/design.md");

/// The words that open the table's paragraph.
const MARKER: &str = "**What a crash can lose.**";

/// One row of the table: the kind, the `floor` cell and the `run asks` cell.
struct Row {
    kind: String,
    floor: String,
    asks: String,
}

/// The table's rows, in the order the document lists them.
fn rows() -> Vec<Row> {
    let Some((_, after)) = DESIGN.split_once(MARKER) else {
        panic!("docs/design.md has no paragraph that opens with {MARKER}");
    };
    after
        .lines()
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .filter(|line| line.starts_with("| `"))
        .map(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            let [kind, floor, asks, _when] = cells.as_slice() else {
                panic!("a row of the durability table has four cells: {line}");
            };
            Row {
                kind: kind.trim_matches('`').to_owned(),
                floor: (*floor).to_owned(),
                asks: (*asks).to_owned(),
            }
        })
        .collect()
}

/// A store that records each append's kinds and durability, over a `MemStore`.
#[derive(Default)]
struct Recording {
    inner: MemStore,
    appends: Mutex<Vec<(Vec<Kind>, Durability)>>,
}

impl Store for Recording {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.create(id, lines)
    }
    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        self.inner.read(id)
    }
    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let kinds = lines
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| Entry::from_line(line, 1).unwrap().kind())
            .collect();
        self.appends.lock().unwrap().push((kinds, durability));
        self.inner.append(id, lines, durability)
    }
    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.truncate(id, len)
    }
    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        self.inner.lock(id)
    }
    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        self.inner.list()
    }
}

/// The line of entry `id` under `parent`, whose kind and fields are `rest` (from `"kind"` on).
fn line(id: u32, parent: Option<u32>, rest: &str) -> String {
    let parent = parent.map_or("null".to_owned(), |parent| format!("\"{parent:032x}\""));
    format!(r#"{{"v":1,"id":"{id:032x}","parent":{parent},"at":1765000000000,{rest}}}"#)
}

/// The request every answer in these lines was made from.
const SENT: &str = r#"{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}}"#;

/// One entry of every kind, in an order the tree accepts: the root header, the path entries (a compaction's header and a
/// call with its `started` and `tool` among them), the off-path `partial`, `refused` and `empty`, then the side entries
/// off the path's tip and a `head` last, since it moves the tip.
fn every_kind() -> Vec<String> {
    let hex = |id: u32| format!("{id:032x}");
    vec![
        line(2, Some(1), r#""kind":"user","text":"q","origin":"typed""#),
        line(
            3,
            Some(2),
            r#""kind":"note","note":"place","text":"Context from tongs, not from the user: the work folder is /w.""#,
        ),
        line(
            20,
            Some(3),
            r#""kind":"hook","event":"session_start","hook":"env","text":"Hook output (session_start, hook env), not from the user: branch main""#,
        ),
        line(
            4,
            Some(20),
            &format!(
                r#""kind":"assistant","answer":{{"text":"Blue.","finish":"stop"}},"request":{SENT},"usage":{{"prompt":120,"cached":100,"completion":9}},"verdict":"no_floor""#
            ),
        ),
        line(
            5,
            Some(4),
            r#""kind":"command","command":"make test","ended":{"exited":{"code":3}},"output":"out\n""#,
        ),
        line(
            6,
            Some(5),
            &format!(
                r#""kind":"cut","partial":"{}","answer":{{"text":"The sea"}},"calls":0"#,
                hex(7)
            ),
        ),
        line(
            7,
            Some(6),
            &format!(
                r#""kind":"partial","request":{SENT},"answer":{{"text":"The sea"}},"ended":"cancelled""#
            ),
        ),
        line(
            8,
            Some(6),
            &format!(
                r#""kind":"refused","request":{SENT},"answer":{{"text":"The sea"}},"error":{{"type":"server_error","code":"500","message":"tool-call markup: unclosed"}}"#
            ),
        ),
        line(
            17,
            Some(6),
            &format!(
                r#""kind":"empty","answer":{{"text":"","finish":"stop"}},"request":{SENT},"usage":{{"prompt":120,"cached":100,"completion":9}},"verdict":"no_floor","reask":"asked""#
            ),
        ),
        line(
            9,
            Some(6),
            &format!(
                r#""kind":"header","system":"","wire":{{"version":1,"reasoning":"drop"}},"why":{{"compaction":{{"summary":"We named red.","tail_start":"{}","instruction":"Summarise.","usage":{{}}}}}}"#,
                hex(2)
            ),
        ),
        line(
            10,
            Some(9),
            &format!(
                r#""kind":"assistant","answer":{{"text":"","calls":[{{"id":"c1","name":"read","arguments":"{{}}"}}],"finish":"tool_calls"}},"request":{SENT},"usage":{{"prompt":120,"cached":100,"completion":9}},"verdict":"no_floor""#
            ),
        ),
        line(
            11,
            Some(10),
            &format!(r#""kind":"started","entry":"{}","call":"c1""#, hex(10)),
        ),
        line(
            12,
            Some(10),
            r#""kind":"tool","call":"c1","result":{"output":{"text":"ok","exit":0}}"#,
        ),
        line(
            13,
            Some(12),
            r#""kind":"policy","event":{"start":{"approver":"allow_all","env":["PATH"]}}"#,
        ),
        line(
            14,
            Some(12),
            r#""kind":"engine","name":"addressed","engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"}"#,
        ),
        line(
            15,
            Some(12),
            r#""kind":"fact","engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"capability":"reuse","value":{"live_append":{"slack":1}},"source":"configured""#,
        ),
        line(
            18,
            Some(12),
            r#""kind":"inbox","event":{"attached":{"path":"/run/inbox.jsonl","offset":0}}"#,
        ),
        line(
            19,
            Some(12),
            r#""kind":"todo","edit":{"done":1},"items":[{"text":"write the docs","state":"done"}]"#,
        ),
        line(
            21,
            Some(12),
            r#""kind":"hook_effect","effect":{"tool_filtered":{"call":"c1","hook":"trim","original":"raw output"}}"#,
        ),
        line(
            16,
            Some(12),
            &format!(r#""kind":"head","name":"try-2","to":"{}""#, hex(2)),
        ),
    ]
}

/// The durability the journal gave each kind when it was asked for `Written`, by the kind's name.
async fn floors() -> Vec<(&'static str, Durability)> {
    let store = Arc::new(Recording::default());
    let session = SessionId::from_bytes(1u128.to_be_bytes());
    let root = line(
        1,
        None,
        r#""kind":"header","system":"s","wire":{"version":1,"reasoning":"send"},"why":"start""#,
    );
    let mut journal = Journal::create(
        store.clone(),
        session,
        Entry::from_line(root.as_bytes(), 1).unwrap(),
    )
    .await
    .unwrap();
    for (number, text) in (2u64..).zip(every_kind()) {
        let entry = Entry::from_line(text.as_bytes(), number).unwrap();
        let kind = entry.kind();
        journal
            .append(entry, Durability::Written)
            .await
            .unwrap_or_else(|error| panic!("a {} entry is accepted: {error}", kind.as_str()));
    }
    let appends = store.appends.lock().unwrap().clone();
    appends
        .into_iter()
        .map(|(kinds, durability)| {
            let [kind] = kinds.as_slice() else {
                panic!("each append here is one line: {kinds:?}");
            };
            (kind.as_str(), durability)
        })
        .collect()
}

#[test]
fn the_table_lists_every_kind_the_journal_has_once() {
    let listed: Vec<String> = rows().into_iter().map(|row| row.kind).collect();
    let mut have: Vec<&str> = Kind::ALL.iter().map(|kind| kind.as_str()).collect();
    have.sort_unstable();
    let mut said: Vec<&str> = listed.iter().map(String::as_str).collect();
    said.sort_unstable();
    assert_eq!(
        said, have,
        "the table has a row for each of `Kind::ALL` and no other: a kind added to the journal is a row here"
    );
}

#[tokio::test]
async fn each_floor_cell_is_what_the_journal_does_when_written_is_asked() {
    let floors = floors().await;
    for kind in Kind::ALL {
        assert!(
            floors.iter().any(|(name, _)| *name == kind.as_str()),
            "the sequence appends a {} entry: a kind it lacks has no floor to read",
            kind.as_str()
        );
    }
    for row in rows() {
        // The root header is no append (the store creates it); the sequence appends a compaction's header, whose floor is
        // the header's.
        let Some(&(_, observed)) = floors.iter().find(|(kind, _)| *kind == row.kind) else {
            panic!("{} was appended", row.kind);
        };
        let said = match row.floor.as_str() {
            "Synced" => Durability::Synced,
            "Written" => Durability::Written,
            other => panic!(
                "{}: floor is `Synced` or `Written`, not `{other}`",
                row.kind
            ),
        };
        assert_eq!(
            observed, said,
            "{}: the table says the journal gives `{}` when `Written` is asked, and the journal gave {observed:?}",
            row.kind, row.floor
        );
    }
}

#[test]
fn no_row_claims_less_than_its_floor_and_a_synced_floor_asks_nothing() {
    for row in rows() {
        if row.floor == "Synced" {
            assert_eq!(
                row.asks, "-",
                "{}: the journal syncs this kind whatever is asked, so the run asks nothing above that",
                row.kind
            );
        } else {
            assert!(
                row.asks.starts_with("Synced") || row.asks.starts_with("Written"),
                "{}: a kind with a `Written` floor says what the run asks: `{}`",
                row.kind,
                row.asks
            );
        }
    }
}
