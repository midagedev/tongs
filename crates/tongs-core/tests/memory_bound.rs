#![cfg(test)]
//! Memory bound benchmark and verification for long sessions (tongs241).
//!
//! Builds a 2,000-turn session with a compaction every 20 turns and realistic entry bodies (a tool result of a few KB,
//! an answer of a few hundred bytes, realistic system + tool specs in headers) and reports the heap held total and
//! per turn, split by entry kind.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::future::Future;
use std::mem::size_of;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Wake, Waker};

use tongs_core::BoxFuture;
use tongs_core::clock::FixedClock;
use tongs_core::compaction::{self, Line, Upkeep};
use tongs_core::digest::PrefixDigest;
use tongs_core::engine::{
    Answer, Call, CallId, CancellationToken, Completion, Delta, Engine, EngineError, EngineId,
    ModelName, Sink, ToolName,
};
use tongs_core::entry::{
    AssistantEntry, Compaction, EngineEntry, EngineName, Entry, EntryBody, Folder, HeadName,
    HeaderEntry, Kind, Origin, Sent, StartedEntry, ToolEntry, ToolResult, UserEntry, Why,
};
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::ids::{Ids, SeqIds, SessionId};
use tongs_core::journal::{Journal, JournalError, ReloadCause};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::projection::Projection;
use tongs_core::run::{
    Harness, HarnessConfig, SessionError, SessionSpec, Stop, Toolset, Unrecorded, UserInput,
};
use tongs_core::speed::Told;
use tongs_core::store::{ByteRange, DirStore, Durability, Holder, Store, StoreError, StoreLock};
use tongs_core::tools::{
    AllowAll, Decision, LocalExecutor, SchemaSubset, Scripted as ScriptedApprover, TodoTool,
    Toolbox,
};
use tongs_core::tree::{Tree, TreeError, TreeView};
use tongs_core::units::{Bytes, Millis, Tokens, UnixMillis};
use tongs_core::wire::{ChatRequest, RequestFields, ToolSpecs, WireProfile};
use tongs_core::workfolder::WorkFolder;

fn bench_engine() -> EngineId {
    EngineId {
        backend: "fake".to_owned(),
        served_model: ModelName::new("m"),
        fingerprint: "unknown".to_owned(),
    }
}

const TURNS: usize = 2_000;
const COMPACT_EVERY: usize = 20;

/// Realistic system prompt (~3 KB) and tool specs JSON (~10 KB), matching a typical coding chat header.
fn header_parts() -> (String, ToolSpecs) {
    let mut system = String::with_capacity(3_072);
    system.push_str(
        "You are a careful software engineering assistant working inside a Rust workspace.\n",
    );
    for i in 0..32 {
        writeln!(
            system,
            "- Guideline {i:02}: keep changes minimal, verify with tests, preserve wire and journal compatibility."
        )
        .expect("write guideline");
    }
    let mut tools_json = String::with_capacity(10_240);
    tools_json.push('[');
    for i in 0..10 {
        if i > 0 {
            tools_json.push(',');
        }
        let desc = format!(
            "Tool {i:02} inspects or updates workspace files with strict path bounds and deterministic output. {}",
            "Detailed schema guidance for parameters, edge cases, encoding, and error recovery. "
                .repeat(8)
        );
        write!(
            tools_json,
            r#"{{"type":"function","function":{{"name":"tool_{i:02}","description":"{desc}","parameters":{{"type":"object","properties":{{"path":{{"type":"string","description":"Workspace-relative path to inspect or modify."}},"limit":{{"type":"integer","description":"Maximum lines to read."}}}},"required":["path"]}}}}}}"#
        )
        .expect("write tool spec");
    }
    tools_json.push(']');
    let tools = ToolSpecs::from_json(&tools_json).expect("valid tool specs JSON");
    (system, tools)
}

/// Realistic ~3.5 KB tool output unique per turn.
fn tool_output(turn: usize) -> String {
    let mut out = String::with_capacity(3_600);
    writeln!(out, "// file: crates/sample/src/module_{turn:04}.rs").expect("write header");
    for line in 0..42 {
        writeln!(
            out,
            "{:4} | pub fn step_{turn:04}_{line:02}(input: &[u8]) -> usize {{ input.len().saturating_add({line}) }}",
            line + 1
        )
        .expect("write line");
    }
    out
}

/// Realistic ~380 B assistant answer text unique per turn.
fn answer_text(turn: usize) -> String {
    format!(
        "Checked module_{turn:04}.rs: the parser skips the trailing line because `take_while` stops before the \
         final newline. Replacing it with `split('\\n')` and trimming only a single trailing terminator fixes \
         turn {turn} without altering earlier lines. All targeted unit tests pass after the change, and no \
         public signatures or serialized wire fields were affected."
    )
}

/// Realistic ~1.2 KB compaction summary.
fn summary_text(compaction_idx: usize, turn: usize) -> String {
    let mut body = String::with_capacity(1_200);
    writeln!(
        body,
        "Compaction #{compaction_idx} covering turns {}..={turn}.",
        turn.saturating_sub(COMPACT_EVERY - 1)
    )
    .expect("write summary header");
    for item in 0..10 {
        writeln!(
            body,
            "- Module {}: inspected parser and verified test assertions, kept exact wire bytes and journal format.",
            turn.saturating_sub(item)
        )
        .expect("write summary item");
    }
    compaction::marked(&body)
}

fn as_f64(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

fn u64_as_f64(n: u64) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Owned heap bytes held by one `Entry` (its `Arc` inner allocation + nested Strings/Vecs/Boxes).
fn entry_heap_bytes(entry: &Entry) -> usize {
    // ArcInner holds two atomic refcounts (16 B) + Entry inline size.
    let mut total = 16 + size_of::<Entry>();
    let str_bytes = |s: &String| s.capacity();
    let sent_bytes = |s: &Sent| {
        s.engine.backend.capacity()
            + s.engine.served_model.as_str().len()
            + s.engine.fingerprint.capacity()
            + s.fields.model.as_str().len()
    };
    let answer_bytes = |a: &Answer| {
        let mut n = str_bytes(&a.text)
            + str_bytes(&a.reasoning)
            + a.calls.capacity() * size_of::<Call>()
            + a.finish.as_ref().map_or(0, str_bytes);
        for call in &a.calls {
            n += call.id.as_str().len() + call.name.as_str().len() + call.arguments.capacity();
        }
        n
    };
    let verdict_bytes = |v: &Verdict| match v {
        Verdict::Displaced { why, .. } => str_bytes(why),
        Verdict::Met { .. }
        | Verdict::Missed { .. }
        | Verdict::NoFloor
        | Verdict::NotReported
        | Verdict::Unknown { .. } => 0,
    };

    total += match &entry.body {
        EntryBody::Header(h) => {
            let mut n = str_bytes(&h.system)
                + h.tools.as_ref().map_or(0, |t| 16 + t.as_json().len())
                + h.settings.as_ref().map_or(0, |s| 16 + s.as_json().len());
            if let Why::Compaction(c) = &h.why {
                n += str_bytes(&c.summary) + str_bytes(&c.instruction);
            }
            if let Some(folder) = h.folder.recorded() {
                n += folder.as_str().len();
            }
            n
        }
        EntryBody::User(u) => str_bytes(&u.text),
        EntryBody::Assistant(a) => {
            answer_bytes(&a.answer)
                + sent_bytes(&a.request)
                + verdict_bytes(&a.verdict)
                + a.model.as_ref().map_or(0, |m| m.as_str().len())
        }
        EntryBody::Tool(t) => {
            t.call.as_str().len()
                + match &t.result {
                    ToolResult::Output { text, images, .. } => {
                        str_bytes(text) + images.capacity() * 64
                    }
                    ToolResult::Error { name, message } => name.as_str().len() + str_bytes(message),
                    ToolResult::Rejected { why } => why.as_deref().map_or(0, str::len),
                    ToolResult::Cancelled | ToolResult::NotRun | ToolResult::Interrupted => 0,
                }
        }
        EntryBody::Started(s) => s.call.as_str().len(),
        EntryBody::Head(h) => h.name.as_str().len(),
        EntryBody::Note(n) => str_bytes(&n.text),
        EntryBody::Hook(h) => {
            str_bytes(&h.hook)
                + h.tool.as_ref().map_or(0, |t| t.as_str().len())
                + str_bytes(&h.text)
        }
        EntryBody::Command(c) => str_bytes(&c.command) + str_bytes(&c.output),
        EntryBody::Cut(c) => answer_bytes(&c.answer),
        EntryBody::Partial(p) => answer_bytes(&p.answer) + sent_bytes(&p.request),
        EntryBody::Refused(r) => answer_bytes(&r.answer) + sent_bytes(&r.request),
        EntryBody::Empty(e) => {
            answer_bytes(&e.answer) + sent_bytes(&e.request) + verdict_bytes(&e.verdict)
        }
        EntryBody::Fact(_)
        | EntryBody::Policy(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_) => 64,
    };
    total
}

fn read_rss_anon_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("RssAnon:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

struct BenchState {
    ids: SeqIds,
    clock: u64,
    system: String,
    tools: ToolSpecs,
    eng: EngineId,
    fields: RequestFields,
    compactions: usize,
}

impl BenchState {
    fn tick(&mut self) -> UnixMillis {
        self.clock += 50;
        UnixMillis::new(self.clock)
    }

    async fn append_turn(
        &mut self,
        journal: &mut Journal,
        projection: &mut Projection,
        turn: usize,
    ) {
        let user_arc = journal
            .append(
                Entry {
                    id: self.ids.entry(),
                    parent: Some(journal.tree().active_entry()),
                    at: self.tick(),
                    body: EntryBody::User(UserEntry {
                        text: format!(
                            "Turn {turn:04}: inspect module_{turn:04}.rs for the trailing newline bug and verify tests."
                        ),
                        origin: Origin::Typed,
                        image: None,
                    }),
                },
                Durability::Written,
            )
            .await
            .expect("append user");
        projection
            .push_with(Arc::clone(&user_arc), journal.tree().images())
            .expect("push user");

        let call_id = CallId::new(format!("call_{turn:04}"));
        let call_arc = journal
            .append(
                Entry {
                    id: self.ids.entry(),
                    parent: Some(journal.tree().active_entry()),
                    at: self.tick(),
                    body: EntryBody::Assistant(AssistantEntry {
                        answer: Answer {
                            text: format!("Reading module_{turn:04}.rs to check its parser loop."),
                            reasoning: format!(
                                "Need to inspect module_{turn:04}.rs lines 1..50 to confirm whether take_while drops the last line."
                            ),
                            calls: vec![Call {
                                id: call_id.clone(),
                                name: ToolName::new("tool_00"),
                                arguments: format!(
                                    r#"{{"path":"crates/sample/src/module_{turn:04}.rs","limit":50}}"#
                                ),
                            }],
                            finish: Some("tool_calls".to_owned()),
                        },
                        request: Sent {
                            digest: PrefixDigest::from_bytes([1; 32]),
                            messages: u32::try_from(projection.len()).unwrap_or(u32::MAX),
                            engine: self.eng.clone(),
                            fields: self.fields.clone(),
                        },
                        usage: Usage {
                            reused: Reused::Reported {
                                prompt: Tokens::new(4_000),
                                cached: Tokens::new(3_200),
                            },
                            completion: Some(Tokens::new(90)),
                        },
                        speed: None,
                        verdict: Verdict::NoFloor,
                        model: None,
                    }),
                },
                Durability::Written,
            )
            .await
            .expect("append assistant call");
        projection
            .push_with(Arc::clone(&call_arc), journal.tree().images())
            .expect("push assistant call");

        journal
            .append(
                Entry {
                    id: self.ids.entry(),
                    parent: Some(journal.tree().active_entry()),
                    at: self.tick(),
                    body: EntryBody::Started(StartedEntry {
                        entry: call_arc.id,
                        call: call_id.clone(),
                    }),
                },
                Durability::Written,
            )
            .await
            .expect("append started");

        let tool_arc = journal
            .append(
                Entry {
                    id: self.ids.entry(),
                    parent: Some(journal.tree().active_entry()),
                    at: self.tick(),
                    body: EntryBody::Tool(ToolEntry {
                        call: call_id,
                        result: ToolResult::Output {
                            text: tool_output(turn),
                            exit: Some(0),
                            images: Vec::new(),
                            check: None,
                        },
                    }),
                },
                Durability::Written,
            )
            .await
            .expect("append tool");
        projection
            .push_with(Arc::clone(&tool_arc), journal.tree().images())
            .expect("push tool");

        self.append_answer_and_maybe_compact(journal, projection, turn, user_arc.id)
            .await;
    }

    async fn append_answer_and_maybe_compact(
        &mut self,
        journal: &mut Journal,
        projection: &mut Projection,
        turn: usize,
        tail_start: tongs_core::ids::EntryId,
    ) {
        let final_arc = journal
            .append(
                Entry {
                    id: self.ids.entry(),
                    parent: Some(journal.tree().active_entry()),
                    at: self.tick(),
                    body: EntryBody::Assistant(AssistantEntry {
                        answer: Answer {
                            text: answer_text(turn),
                            reasoning: format!(
                                "Confirmed the bug in module_{turn:04}.rs; summarizing the fix clearly for the user."
                            ),
                            calls: Vec::new(),
                            finish: Some("stop".to_owned()),
                        },
                        request: Sent {
                            digest: PrefixDigest::from_bytes([2; 32]),
                            messages: u32::try_from(projection.len()).unwrap_or(u32::MAX),
                            engine: self.eng.clone(),
                            fields: self.fields.clone(),
                        },
                        usage: Usage {
                            reused: Reused::Reported {
                                prompt: Tokens::new(5_000),
                                cached: Tokens::new(4_000),
                            },
                            completion: Some(Tokens::new(140)),
                        },
                        speed: None,
                        verdict: Verdict::NoFloor,
                        model: None,
                    }),
                },
                Durability::Written,
            )
            .await
            .expect("append final assistant");
        projection
            .push_with(Arc::clone(&final_arc), journal.tree().images())
            .expect("push final assistant");

        if turn.is_multiple_of(COMPACT_EVERY) {
            self.compactions += 1;
            let header_arc = journal
                .append(
                    Entry {
                        id: self.ids.entry(),
                        parent: Some(journal.tree().active_entry()),
                        at: self.tick(),
                        body: EntryBody::Header(HeaderEntry {
                            system: self.system.clone(),
                            tools: Some(self.tools.clone()),
                            settings: None,
                            wire: WireProfile::default(),
                            why: Why::Compaction(Compaction {
                                summary: summary_text(self.compactions, turn),
                                tail_start,
                                instruction: compaction::INSTRUCTION.to_owned(),
                                usage: Usage {
                                    reused: Reused::Reported {
                                        prompt: Tokens::new(24_000),
                                        cached: Tokens::new(20_000),
                                    },
                                    completion: Some(Tokens::new(300)),
                                },
                            }),
                            folder: Folder::Unrecorded,
                        }),
                    },
                    Durability::Written,
                )
                .await
                .expect("append compaction header");
            projection
                .push_with(Arc::clone(&header_arc), journal.tree().images())
                .expect("push compaction header");
        }
    }
}

fn report_and_assert_bench(
    journal: &Journal,
    projection: &Projection,
    compactions: usize,
    rss_before: Option<u64>,
    rss_after: Option<u64>,
) {
    let tree = journal.tree();
    let mut by_kind_count: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut by_kind_bytes: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut entries_bytes = 0_usize;
    for entry in tree.resident_entries() {
        let b = entry_heap_bytes(entry);
        *by_kind_count.entry(entry.kind()).or_default() += 1;
        *by_kind_bytes.entry(entry.kind()).or_default() += b;
        entries_bytes += b;
    }
    let slot_bytes = Tree::slot_size();
    let tree_index_overhead = tree.len() * (slot_bytes + 40);
    let proj_messages_bytes: usize = projection
        .messages()
        .iter()
        .map(|m| m.as_bytes().len() + 32)
        .sum();
    let proj_path_overhead = std::mem::size_of_val(projection.path());
    let total_heap = entries_bytes + tree_index_overhead + proj_messages_bytes + proj_path_overhead;
    let journal_bytes = journal.len().get();

    println!(
        "\n=== 2,000-turn bench ({TURNS} turns, {compactions} compactions, {} total entries, {} resident, {} shed, slot {slot_bytes} B) ===",
        tree.len(),
        tree.resident_len(),
        tree.shed_len(),
    );
    println!(
        "journal on disk: {:.2} MiB ({journal_bytes} B)",
        u64_as_f64(journal_bytes) / (1024.0 * 1024.0)
    );
    println!(
        "Tree entries heap: {:.2} MiB ({entries_bytes} B), container+index est: {:.2} MiB ({tree_index_overhead} B)",
        as_f64(entries_bytes) / (1024.0 * 1024.0),
        as_f64(tree_index_overhead) / (1024.0 * 1024.0),
    );
    println!(
        "Projection messages: {:.2} KiB ({proj_messages_bytes} B), path pointers: {} ({proj_path_overhead} B)",
        as_f64(proj_messages_bytes) / 1024.0,
        projection.path().len(),
    );
    println!(
        "TOTAL accounted heap: {:.2} MiB ({:.2} KiB/turn)",
        as_f64(total_heap) / (1024.0 * 1024.0),
        (as_f64(total_heap) / as_f64(TURNS)) / 1024.0,
    );
    if let (Some(before), Some(after)) = (rss_before, rss_after) {
        println!(
            "Linux RssAnon: before {:.2} MiB -> after {:.2} MiB (delta {:+.2} MiB)",
            u64_as_f64(before) / 1024.0,
            u64_as_f64(after) / 1024.0,
            (u64_as_f64(after) - u64_as_f64(before)) / 1024.0,
        );
    }
    println!("Breakdown by entry kind:");
    let mut rows: Vec<(Kind, usize, usize)> = by_kind_bytes
        .iter()
        .map(|(&k, &b)| (k, by_kind_count[&k], b))
        .collect();
    rows.sort_by(|a, b| b.2.cmp(&a.2));
    for (kind, count, bytes) in rows {
        println!(
            "  {:<10}: {:5} entries | {:7.2} MiB | {:7.1} B/turn | {:5.1}%",
            kind.as_str(),
            count,
            as_f64(bytes) / (1024.0 * 1024.0),
            as_f64(bytes) / as_f64(TURNS),
            100.0 * as_f64(bytes) / as_f64(entries_bytes),
        );
    }

    assert!(
        tree.resident_len() <= 8,
        "only the last compaction's live window stays resident, got {}",
        tree.resident_len()
    );
    assert!(
        tree.shed_len() >= 10_090,
        "entries before the cut and off-path entries are shed, got {}",
        tree.shed_len()
    );
    assert!(
        projection.path().len() <= 6,
        "projection.path stays bounded to the live window, got {}",
        projection.path().len()
    );
    assert!(
        entries_bytes < 64 * 1024,
        "resident entry heap stays bounded (< 64 KiB), got {entries_bytes} B"
    );
    assert!(
        total_heap < 2 * 1024 * 1024,
        "total accounted heap stays well below 2 MiB, got {total_heap} B"
    );
}

#[tokio::test]
async fn bench_2000_turns_heap_by_kind() {
    let dir = std::env::temp_dir().join(format!("tongs241-bench-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let store: Arc<dyn Store> = Arc::new(DirStore::new(&dir, Holder::fixed(1)));
    let session = SessionId::from_bytes([0x41; 16]);
    let (system, tools) = header_parts();
    let eng = bench_engine();
    let fields = RequestFields::model(eng.served_model.clone());
    let mut state = BenchState {
        ids: SeqIds::new(),
        clock: 1_700_000_000_000,
        system,
        tools,
        eng,
        fields,
        compactions: 0,
    };

    let root = Entry {
        id: state.ids.entry(),
        parent: None,
        at: state.tick(),
        body: EntryBody::Header(HeaderEntry {
            system: state.system.clone(),
            tools: Some(state.tools.clone()),
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::Unrecorded,
        }),
    };

    let rss_before = read_rss_anon_kib();
    let mut journal = Journal::create(Arc::clone(&store), session, root)
        .await
        .expect("create journal");
    let mut projection =
        Projection::open(journal.tree().path(), journal.tree().images()).expect("open projection");

    for turn in 1..=TURNS {
        state.append_turn(&mut journal, &mut projection, turn).await;
    }

    let rss_after = read_rss_anon_kib();
    report_and_assert_bench(
        &journal,
        &projection,
        state.compactions,
        rss_before,
        rss_after,
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ---------------------------------------------------------------------------
// Integration tests for shedding, on-demand reload, byte identity, and errors
// ---------------------------------------------------------------------------

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("tongs241-{name}-{}-{n}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn sub(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(&path).expect("create sub dir");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Counting wrapper around `DirStore` so tests verify targeted `read_ranges` vs whole-journal `read`.
struct CountingDirStore {
    inner: DirStore,
    full_reads: AtomicUsize,
    range_reads: AtomicUsize,
}

impl CountingDirStore {
    fn new(root: PathBuf, holder: u8) -> Self {
        Self {
            inner: DirStore::new(root, Holder::fixed(holder)),
            full_reads: AtomicUsize::new(0),
            range_reads: AtomicUsize::new(0),
        }
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.full_reads.load(Ordering::SeqCst),
            self.range_reads.load(Ordering::SeqCst),
        )
    }
}

impl Store for CountingDirStore {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.create(id, lines)
    }

    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        self.full_reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read(id)
    }

    fn read_ranges<'a>(
        &'a self,
        id: &'a SessionId,
        ranges: &'a [ByteRange],
    ) -> BoxFuture<'a, Result<Vec<Vec<u8>>, StoreError>> {
        self.range_reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read_ranges(id, ranges)
    }

    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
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

#[derive(Clone)]
struct RecordedRequest {
    body: Vec<u8>,
    digest: PrefixDigest,
    fields: RequestFields,
}

#[derive(Clone)]
struct ScriptStep {
    text: String,
    reasoning: String,
    calls: Vec<Call>,
    prompt_tokens: u64,
    cached_tokens: u64,
}

impl ScriptStep {
    fn reply(text: impl Into<String>, prompt_tokens: u64, cached_tokens: u64) -> Self {
        Self {
            text: text.into(),
            reasoning: String::new(),
            calls: Vec::new(),
            prompt_tokens,
            cached_tokens,
        }
    }

    fn with_reasoning(mut self, reasoning: impl Into<String>) -> Self {
        self.reasoning = reasoning.into();
        self
    }

    fn call(
        id: &str,
        name: &str,
        arguments: impl Into<String>,
        prompt_tokens: u64,
        cached_tokens: u64,
    ) -> Self {
        Self {
            text: String::new(),
            reasoning: String::new(),
            calls: vec![Call {
                id: CallId::new(id),
                name: ToolName::new(name),
                arguments: arguments.into(),
            }],
            prompt_tokens,
            cached_tokens,
        }
    }
}

struct ScriptedEngine {
    id: EngineId,
    steps: Mutex<VecDeque<ScriptStep>>,
    seen: Mutex<Vec<RecordedRequest>>,
}

impl ScriptedEngine {
    fn new(id: EngineId, steps: Vec<ScriptStep>) -> Arc<Self> {
        Arc::new(Self {
            id,
            steps: Mutex::new(steps.into()),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn push(&self, steps: impl IntoIterator<Item = ScriptStep>) {
        self.steps.lock().expect("steps lock").extend(steps);
    }

    fn seen(&self) -> Vec<RecordedRequest> {
        self.seen.lock().expect("seen lock").clone()
    }
}

impl Engine for ScriptedEngine {
    fn id(&self) -> &EngineId {
        &self.id
    }

    fn complete<'a>(
        &'a self,
        request: &'a ChatRequest,
        sink: &'a mut (dyn Sink + Send),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(EngineError::Cancelled {
                    partial: Box::default(),
                });
            }
            self.seen.lock().expect("seen lock").push(RecordedRequest {
                body: request.body(),
                digest: request.digest(),
                fields: request.fields().clone(),
            });
            let step = self
                .steps
                .lock()
                .expect("steps lock")
                .pop_front()
                .expect("scripted step available");
            if !step.reasoning.is_empty() {
                sink.delta(Delta::Reasoning(&step.reasoning));
            }
            if !step.text.is_empty() {
                sink.delta(Delta::Text(&step.text));
            }
            let finish = if step.calls.is_empty() {
                "stop"
            } else {
                "tool_calls"
            };
            Ok(Completion {
                answer: Answer {
                    text: step.text,
                    reasoning: step.reasoning,
                    calls: step.calls,
                    finish: Some(finish.to_owned()),
                },
                usage: Usage {
                    reused: Reused::Reported {
                        prompt: Tokens::new(step.prompt_tokens),
                        cached: Tokens::new(step.cached_tokens),
                    },
                    completion: Some(Tokens::new(40)),
                },
                cache_refused: None,
                told: Told::default(),
                model: None,
            })
        })
    }
}

/// Reads the full un-shed path on disk from `journal.jsonl` and computes the reference `ChatRequest`.
async fn reference_request_from_disk(
    store: &dyn Store,
    session: SessionId,
    fields: RequestFields,
) -> ChatRequest {
    let full_tree = Journal::view(store, session).await.expect("view journal");
    let full_path = full_tree.path();
    Projection::new(full_path)
        .expect("project full disk path")
        .request(fields)
        .expect("build reference request")
}

/// Builds a `Toolset` with built-in tools + `todo`.
fn toolset_with(approver: Arc<dyn tongs_core::tools::Approver>) -> Toolset {
    let mut registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("builtin registry");
    registry
        .register(Arc::new(TodoTool::new().expect("todo tool")))
        .expect("register todo");
    Toolset::new(
        registry,
        approver,
        Arc::new(LocalExecutor::new(Millis::new(200))),
    )
}

/// Checks that `req` sent to the scripted engine matches `Projection::new` over the un-shed disk path before the last entry.
async fn assert_request_matches_disk(
    store: &dyn Store,
    sid: SessionId,
    req: &RecordedRequest,
    context: &str,
) {
    let full = Journal::view(store, sid).await.expect("view disk");
    let fp = full.path();
    let expected = Projection::new(fp[..fp.len() - 1].to_vec())
        .expect("project disk path")
        .request(req.fields.clone())
        .expect("reference request");
    assert_eq!(req.body, expected.body(), "{context}");
    assert_eq!(req.digest, expected.digest(), "{context} digest");
}

async fn verify_price_branch_switch_and_reopen(
    session: tongs_core::run::Session,
    store: Arc<CountingDirStore>,
    engine: Arc<ScriptedEngine>,
    turn1_answer: tongs_core::ids::EntryId,
    store_dir: PathBuf,
    work: WorkFolder,
    ids: Arc<SeqIds>,
) {
    let sid = session.id();

    // Session::price on a SHED pre-compaction entry uses targeted range reads (ZERO whole-journal reads)
    // and matches Session::prices().
    let (full_before, range_before) = store.counts();
    let targeted_price = session
        .price(turn1_answer)
        .await
        .expect("price shed entry")
        .expect("turn1_answer is a branch point");
    let (full_after, range_after) = store.counts();
    assert_eq!(
        full_after, full_before,
        "targeted Session::price must not perform a whole-journal read"
    );
    assert!(
        range_after > range_before,
        "targeted Session::price reloads shed entries via read_ranges"
    );
    let all_prices = session.prices().await.expect("prices");
    let listed_price = all_prices
        .iter()
        .find(|(id, _)| *id == turn1_answer)
        .map(|(_, p)| *p)
        .expect("turn1_answer listed in prices");
    assert_eq!(targeted_price, listed_price);

    // Full Session::tree reloads all turns and labels despite shedding.
    let view = session.tree().await.expect("full tree view");
    assert!(view.tree().is_hydrated());
    assert_eq!(view.tree().shed_len(), 0);
    assert!(
        view.nodes()
            .iter()
            .any(|n| n.label.contains("first prompt")),
        "shed turn 1 prompt reloads in full TreeView"
    );
    assert!(
        view.nodes()
            .iter()
            .any(|n| n.label.contains("Turn 1 answer")),
        "shed turn 1 answer reloads in full TreeView"
    );

    // Branch to the SHED pre-compaction entry (turn1_answer) and prompt on the branch.
    session
        .branch(turn1_answer, HeadName::new("old").expect("head name"))
        .await
        .expect("branch to shed entry");
    assert!(
        session
            .snapshot()
            .expect("snap on old")
            .live_tree()
            .shed_len()
            > 0,
        "branching sheds main's off-branch tail"
    );
    engine.push([ScriptStep::reply("Branch reply from turn 1.", 1_600, 1_100)]);
    session
        .prompt(
            UserInput::typed("branch follow-up"),
            CancellationToken::new(),
        )
        .await
        .expect("branch prompt");
    let branch_req = engine.seen().pop().expect("branch request");
    assert_request_matches_disk(
        store.as_ref(),
        sid,
        &branch_req,
        "request after branching to a shed pre-compaction entry must be byte-identical",
    )
    .await;

    // Switch back to compacted `main` and prompt again.
    session
        .switch(&HeadName::new("main").expect("main"))
        .await
        .expect("switch back to main");
    engine.push([ScriptStep::reply("Back on main.", 4_800, 4_200)]);
    session
        .prompt(UserInput::typed("back on main"), CancellationToken::new())
        .await
        .expect("main prompt");
    let main_req = engine.seen().pop().expect("main request");
    assert_request_matches_disk(
        store.as_ref(),
        sid,
        &main_req,
        "request after switching back to shed main must be byte-identical",
    )
    .await;

    // Drop and reopen the session: reopened session immediately sheds inactive entries and sends identical bytes.
    drop(session);
    verify_reopen_shed_session(sid, store_dir, work, ids).await;
}

async fn verify_reopen_shed_session(
    sid: SessionId,
    store_dir: PathBuf,
    work: WorkFolder,
    ids: Arc<SeqIds>,
) {
    let eng_id = bench_engine();
    let store2 = Arc::new(CountingDirStore::new(store_dir, 2));
    let engine2 = ScriptedEngine::new(
        eng_id.clone(),
        vec![ScriptStep::reply("After reopen.", 5_100, 4_500)],
    );
    let harness2 = Harness::new(
        HarnessConfig::new(Arc::clone(&store2) as Arc<dyn Store>, ids as Arc<dyn Ids>)
            .engine(Arc::clone(&engine2) as Arc<dyn Engine>)
            .tools(toolset_with(Arc::new(AllowAll)))
            .clock(Arc::new(FixedClock::new(UnixMillis::new(
                1_700_000_050_000,
            )))),
    )
    .expect("harness2");
    let reopened = harness2
        .open_session_with(&sid, work)
        .await
        .expect("reopen session");
    let reopened_snap = reopened.snapshot().expect("reopened snap");
    assert!(
        !reopened_snap.is_hydrated() && reopened_snap.live_tree().shed_len() >= 10,
        "reopened compacted session sheds inactive entries immediately"
    );
    let expected_next = reference_request_from_disk(
        store2.as_ref(),
        sid,
        RequestFields::model(eng_id.served_model),
    )
    .await;
    assert!(!expected_next.body().is_empty());
    reopened
        .prompt(
            UserInput::typed("after reopen prompt"),
            CancellationToken::new(),
        )
        .await
        .expect("reopened prompt");
    let reopened_req = engine2.seen().pop().expect("reopened request");
    assert_request_matches_disk(
        store2.as_ref(),
        sid,
        &reopened_req,
        "request after reopening shed session must be byte-identical",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn session_compactions_shed_inactive_entries_and_keep_requests_byte_identical() {
    let dir = TempDir::new("shed-requests");
    let work_dir = dir.sub("work");
    std::fs::write(
        work_dir.join("big.txt"),
        "line of realistic workspace output for shedding verification\n".repeat(60),
    )
    .expect("write fixture file");
    let store_dir = dir.sub("sessions");
    let store = Arc::new(CountingDirStore::new(store_dir.clone(), 1));
    let eng_id = bench_engine();
    let engine = ScriptedEngine::new(
        eng_id.clone(),
        vec![
            ScriptStep::call("c1", "read", r#"{"path":"big.txt"}"#, 500, 0),
            ScriptStep::reply("Turn 1 answer after reading big.txt.", 1_200, 400)
                .with_reasoning("Checked big.txt lines."),
            ScriptStep::call("c2", "read", r#"{"path":"big.txt"}"#, 1_500, 1_100),
            ScriptStep::reply("Turn 2 answer confirming big.txt.", 2_300, 1_400),
            ScriptStep::reply(
                "Summary of earlier turns: inspected big.txt across two turns and verified all lines cleanly without errors.",
                1_400,
                1_100,
            ),
            ScriptStep::call("c3a", "read", r#"{"path":"big.txt"}"#, 3_000, 2_000),
            ScriptStep::call("c3b", "read", r#"{"path":"big.txt"}"#, 8_000, 3_000),
            ScriptStep::reply(
                "Summary of earlier tool rounds: read big.txt in round one and verified content before continuing round two.",
                7_600,
                3_000,
            ),
            ScriptStep::reply("Turn 3 finished after round compaction.", 4_000, 2_000),
            ScriptStep::reply("Turn 4 normal follow-up.", 4_500, 3_900),
        ],
    );

    let ids = Arc::new(SeqIds::new());
    let harness = Harness::new(
        HarnessConfig::new(
            Arc::clone(&store) as Arc<dyn Store>,
            Arc::clone(&ids) as Arc<dyn Ids>,
        )
        .engine(Arc::clone(&engine) as Arc<dyn Engine>)
        .facts(
            eng_id,
            EngineFacts::from_flags(Some("live-append:1"), Some(Tenancy::Exclusive))
                .expect("facts"),
        )
        .tools(toolset_with(Arc::new(AllowAll)))
        .clock(Arc::new(FixedClock::new(UnixMillis::new(
            1_700_000_000_000,
        )))),
    )
    .expect("harness");

    let work = WorkFolder::new([work_dir]).expect("work folder");
    let session = harness
        .new_session(
            SessionSpec::new()
                .system("You are a concise assistant.")
                .tools(["read", "todo"])
                .work(work.clone()),
        )
        .await
        .expect("new session");
    let sid = session.id();

    session
        .prompt(UserInput::typed("first prompt"), CancellationToken::new())
        .await
        .expect("turn 1");
    let turn1_answer = session.snapshot().expect("snap").live_tree().active_entry();
    session
        .prompt(UserInput::typed("second prompt"), CancellationToken::new())
        .await
        .expect("turn 2");

    let compacted = session
        .compact(None, CancellationToken::new())
        .await
        .expect("compact");
    assert_eq!(compacted.stop, Stop::Compacted);
    let snap = session.snapshot().expect("snap after compact");
    assert!(
        !snap.is_hydrated()
            && snap.live_tree().shed_len() >= 5
            && snap.live_tree().resident_len() <= 8,
        "manual compaction sheds pre-cut entries and keeps only live window resident"
    );

    let line = Line::new(Tokens::new(10_000), 75).expect("valid line");
    session.set_upkeep(Upkeep::Armed(line)).expect("arm upkeep");
    let seen_before_t3 = engine.seen().len();
    session
        .prompt(
            UserInput::typed("third prompt with tools"),
            CancellationToken::new(),
        )
        .await
        .expect("turn 3");
    assert_eq!(engine.seen().len() - seen_before_t3, 4);

    session
        .prompt(UserInput::typed("fourth prompt"), CancellationToken::new())
        .await
        .expect("turn 4");
    let last_t4 = engine.seen().pop().expect("turn 4 request");
    assert_request_matches_disk(
        store.as_ref(),
        sid,
        &last_t4,
        "post-round-compaction request bytes must be byte-identical to full-path projection",
    )
    .await;
    let snap_t4 = session.snapshot().expect("snap t4");
    assert!(snap_t4.live_tree().shed_len() >= 10 && snap_t4.live_tree().resident_len() <= 12);

    drop(harness);
    verify_price_branch_switch_and_reopen(
        session,
        store,
        engine,
        turn1_answer,
        store_dir,
        work,
        ids,
    )
    .await;
}

fn build_todo_policy_harness(
    store: Arc<DirStore>,
    approver: Arc<ScriptedApprover>,
) -> (Harness, EngineId) {
    let eng1_id = bench_engine();
    let eng2_id = EngineId {
        backend: "fake-2".to_owned(),
        served_model: ModelName::new("fake-model-2"),
        fingerprint: "bench-fp-2".to_owned(),
    };
    let todo_args =
        r#"{"items":[{"text":"step one","state":"done"},{"text":"step two","state":"doing"}]}"#;
    let eng1 = ScriptedEngine::new(
        eng1_id,
        vec![
            ScriptStep::call(
                "w1",
                "write",
                r#"{"path":"a.txt","content":"first\n"}"#,
                400,
                0,
            ),
            ScriptStep::reply("Wrote a.txt.", 700, 300),
            ScriptStep::call("t1", "todo", todo_args, 900, 600),
            ScriptStep::call(
                "w2",
                "write",
                r#"{"path":"b.txt","content":"second\n"}"#,
                1_100,
                800,
            ),
            ScriptStep::reply("Updated todo and wrote b.txt.", 1_300, 1_000),
            ScriptStep::reply(
                "Summary: wrote a.txt and b.txt and tracked checklist progress cleanly.",
                1_200,
                900,
            ),
            ScriptStep::call(
                "w3",
                "write",
                r#"{"path":"c.txt","content":"third\n"}"#,
                900,
                500,
            ),
            ScriptStep::reply("Wrote c.txt after compaction.", 1_100, 800),
        ],
    );
    let eng2 = ScriptedEngine::new(
        eng2_id.clone(),
        vec![
            ScriptStep::call(
                "w4",
                "write",
                r#"{"path":"d.txt","content":"fourth\n"}"#,
                800,
                0,
            ),
            ScriptStep::reply("Wrote d.txt on second engine.", 1_000, 700),
        ],
    );
    let harness = Harness::new(
        HarnessConfig::new(store as Arc<dyn Store>, Arc::new(SeqIds::new()))
            .engine(eng1 as Arc<dyn Engine>)
            .engine(eng2 as Arc<dyn Engine>)
            .tools(toolset_with(
                approver as Arc<dyn tongs_core::tools::Approver>,
            ))
            .clock(Arc::new(FixedClock::new(UnixMillis::new(
                1_700_000_000_000,
            )))),
    )
    .expect("harness");
    (harness, eng2_id)
}

#[tokio::test(flavor = "multi_thread")]
async fn todo_and_policy_grants_survive_shedding_across_compaction_engine_switch_and_branch() {
    let dir = TempDir::new("todo-policy-shed");
    let work_dir = dir.sub("work");
    let store = Arc::new(DirStore::new(dir.sub("sessions"), Holder::fixed(1)));
    let approver = Arc::new(ScriptedApprover::new(vec![Ok(Decision::AllowAlways)]));
    let (harness, eng2_id) = build_todo_policy_harness(store, Arc::clone(&approver));

    let session = harness
        .new_session(
            SessionSpec::new()
                .tools(["write", "todo"])
                .work(WorkFolder::new([work_dir.clone()]).expect("work")),
        )
        .await
        .expect("new session");

    session
        .prompt(UserInput::typed("write a"), CancellationToken::new())
        .await
        .expect("turn 1");
    assert_eq!(approver.asked().len(), 1, "asked once for write");
    assert!(session.todo().expect("todo").items().is_empty());
    let before_todo = session.snapshot().expect("snap").live_tree().active_entry();

    session
        .prompt(
            UserInput::typed("set todo and write b"),
            CancellationToken::new(),
        )
        .await
        .expect("turn 2");
    assert_eq!(approver.asked().len(), 1, "AllowAlways covered write b");
    assert_eq!(session.todo().expect("todo").items().len(), 2);

    session
        .compact(None, CancellationToken::new())
        .await
        .expect("compact");
    assert!(session.snapshot().expect("snap").live_tree().shed_len() > 0);
    assert_eq!(session.todo().expect("todo after compact").items().len(), 2);

    session
        .prompt(UserInput::typed("write c"), CancellationToken::new())
        .await
        .expect("turn 3");
    assert_eq!(approver.asked().len(), 1, "AllowAlways survives compaction");

    session
        .use_engine(
            &EngineEntry {
                name: EngineName::Named("second".to_owned()),
                engine: eng2_id,
            },
            Unrecorded::AsStarted,
        )
        .await
        .expect("use_engine");
    session
        .prompt(UserInput::typed("write d"), CancellationToken::new())
        .await
        .expect("turn 4");
    assert_eq!(approver.asked().len(), 1, "AllowAlways survives use_engine");
    assert!(work_dir.join("d.txt").exists());

    session
        .branch(before_todo, HeadName::new("early").expect("head"))
        .await
        .expect("branch to before_todo");
    assert!(session.todo().expect("todo on early").items().is_empty());

    session
        .switch(&HeadName::new("main").expect("main"))
        .await
        .expect("switch to main");
    assert_eq!(session.todo().expect("todo back on main").items().len(), 2);
}

fn assert_session_unavailable(err: &SessionError, expected: &ReloadCause) {
    assert!(
        matches!(
            err,
            SessionError::Journal(JournalError::EntryUnavailable { why, .. }) if why == expected
        ),
        "expected EntryUnavailable({expected:?}), got {err:?}"
    );
    assert!(err.to_string().starts_with("entry_unavailable:"));
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_truncated_edited_or_shed_entries_return_named_errors() {
    let dir = TempDir::new("reload-errors");
    let store_dir = dir.sub("sessions");
    let store = Arc::new(DirStore::new(store_dir.clone(), Holder::fixed(1)));
    let engine = ScriptedEngine::new(
        bench_engine(),
        vec![
            ScriptStep::reply("First reply.", 300, 0),
            ScriptStep::reply("Second reply.", 600, 250),
            ScriptStep::reply(
                "Summary covering the first turn so the journal sheds turn one cleanly.",
                500,
                250,
            ),
            ScriptStep::reply("Third reply.", 700, 400),
        ],
    );
    let harness = Harness::new(
        HarnessConfig::new(store as Arc<dyn Store>, Arc::new(SeqIds::new()))
            .engine(engine as Arc<dyn Engine>)
            .clock(Arc::new(FixedClock::new(UnixMillis::new(
                1_700_000_000_000,
            )))),
    )
    .expect("harness");

    let session = harness
        .new_session(SessionSpec::new())
        .await
        .expect("new session");
    let sid = session.id();
    session
        .prompt(UserInput::typed("ALPHA_MARKER"), CancellationToken::new())
        .await
        .expect("turn 1");
    let turn1_answer = session.snapshot().expect("snap").live_tree().active_entry();
    session
        .prompt(UserInput::typed("second turn"), CancellationToken::new())
        .await
        .expect("turn 2");
    session
        .compact(None, CancellationToken::new())
        .await
        .expect("compact");
    session
        .prompt(UserInput::typed("third turn"), CancellationToken::new())
        .await
        .expect("turn 3");

    let snap = session.snapshot().expect("snap");
    assert!(snap.live_tree().shed_len() > 0);
    assert!(matches!(
        TreeView::new(sid, snap.live_tree().clone(), Bytes::new(0)),
        Err(TreeError::EntryShed { .. })
    ));
    assert!(matches!(
        snap.live_tree().entries_all(),
        Err(TreeError::EntryShed { .. })
    ));

    let journal_file = store_dir.join(sid.to_string()).join("journal.jsonl");
    let original = std::fs::read(&journal_file).expect("read journal.jsonl");

    // 1. In-place same-length valid JSON edit of the shed Turn 1 user line -> ReloadCause::Changed
    let mut edited = original.clone();
    let needle = b"ALPHA_MARKER";
    let pos = edited
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("marker present");
    edited[pos..pos + needle.len()].copy_from_slice(b"OMEGA_MARKER");
    assert_eq!(edited.len(), original.len());
    std::fs::write(&journal_file, &edited).expect("write edited");

    assert_session_unavailable(
        &session.tree().await.expect_err("tree"),
        &ReloadCause::Changed,
    );
    assert!(matches!(
        snap.price(turn1_answer).await.expect_err("price"),
        JournalError::EntryUnavailable {
            why: ReloadCause::Changed,
            ..
        }
    ));
    assert_session_unavailable(
        &session
            .branch(turn1_answer, HeadName::new("bad").expect("head"))
            .await
            .expect_err("branch"),
        &ReloadCause::Changed,
    );
    assert_eq!(
        std::fs::read(&journal_file).expect("read after failed branch"),
        edited,
        "failed branch writes nothing to the journal"
    );

    // 2. Truncated journal -> ReloadCause::Missing
    std::fs::write(&journal_file, &original[..20]).expect("truncate");
    assert_session_unavailable(
        &session.tree().await.expect_err("trunc tree"),
        &ReloadCause::Missing,
    );
    assert_session_unavailable(
        &session
            .branch(turn1_answer, HeadName::new("bad2").expect("head"))
            .await
            .expect_err("trunc branch"),
        &ReloadCause::Missing,
    );

    // 3. Deleted journal file -> ReloadCause::Missing
    std::fs::remove_file(&journal_file).expect("remove");
    assert_session_unavailable(
        &session.tree().await.expect_err("missing"),
        &ReloadCause::Missing,
    );

    // 4. Restore original bytes -> reload succeeds again cleanly.
    std::fs::write(&journal_file, &original).expect("restore");
    let recovered = session.tree().await.expect("tree succeeds once restored");
    assert!(
        recovered
            .nodes()
            .iter()
            .any(|n| n.label.contains("ALPHA_MARKER")),
        "restored journal reloads original shed content"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn journal_bytes_are_byte_identical_across_compaction_branch_and_reopen() {
    let dir = TempDir::new("journal-bytes");
    let store_dir = dir.sub("sessions");
    let store = Arc::new(DirStore::new(store_dir.clone(), Holder::fixed(1)));
    let eng_id = bench_engine();
    let engine = ScriptedEngine::new(
        eng_id.clone(),
        vec![
            ScriptStep::reply("Reply one.", 300, 0),
            ScriptStep::reply("Reply two.", 600, 250),
            ScriptStep::reply(
                "Summary of turn one so compaction writes a v1 header entry identically.",
                500,
                250,
            ),
            ScriptStep::reply("Reply three.", 700, 400),
            ScriptStep::reply("Branch reply.", 500, 250),
        ],
    );
    let ids = Arc::new(SeqIds::new());
    let harness = Harness::new(
        HarnessConfig::new(
            Arc::clone(&store) as Arc<dyn Store>,
            Arc::clone(&ids) as Arc<dyn Ids>,
        )
        .engine(Arc::clone(&engine) as Arc<dyn Engine>)
        .clock(Arc::new(FixedClock::new(UnixMillis::new(
            1_700_000_000_000,
        )))),
    )
    .expect("harness");

    let session = harness
        .new_session(SessionSpec::new().system("Deterministic system text."))
        .await
        .expect("new session");
    let sid = session.id();

    session
        .prompt(UserInput::typed("turn one"), CancellationToken::new())
        .await
        .expect("turn 1");
    let t1_ans = session.snapshot().expect("snap").live_tree().active_entry();
    session
        .prompt(UserInput::typed("turn two"), CancellationToken::new())
        .await
        .expect("turn 2");
    session
        .compact(None, CancellationToken::new())
        .await
        .expect("compact");
    session
        .prompt(UserInput::typed("turn three"), CancellationToken::new())
        .await
        .expect("turn 3");
    session
        .branch(t1_ans, HeadName::new("b1").expect("head"))
        .await
        .expect("branch");
    session
        .prompt(UserInput::typed("branch turn"), CancellationToken::new())
        .await
        .expect("branch turn");
    session
        .switch(&HeadName::new("main").expect("main"))
        .await
        .expect("switch");

    let journal_file = store_dir.join(sid.to_string()).join("journal.jsonl");
    let before_reopen = std::fs::read(&journal_file).expect("read journal before reopen");

    // Every line parses as v1 Entry and re-serializes to the exact same bytes (no format change).
    let mut reserialized = Vec::with_capacity(before_reopen.len());
    for (idx, line) in before_reopen.split(|&b| b == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        let entry = Entry::from_line(line, (idx + 1) as u64).expect("valid v1 entry line");
        entry.write_line(&mut reserialized).expect("write v1 line");
    }
    assert_eq!(
        before_reopen, reserialized,
        "journal file bytes are byte-identical to standard v1 Entry serialization"
    );

    // Reopening and appending one more turn preserves every byte of `before_reopen` as an exact prefix.
    drop(session);
    drop(harness);

    let store2 = Arc::new(DirStore::new(store_dir, Holder::fixed(2)));
    let engine2 = ScriptedEngine::new(
        eng_id,
        vec![ScriptStep::reply("After reopen reply.", 800, 600)],
    );
    let harness2 = Harness::new(
        HarnessConfig::new(
            Arc::clone(&store2) as Arc<dyn Store>,
            Arc::clone(&ids) as Arc<dyn Ids>,
        )
        .engine(Arc::clone(&engine2) as Arc<dyn Engine>)
        .clock(Arc::new(FixedClock::new(UnixMillis::new(
            1_700_000_050_000,
        )))),
    )
    .expect("harness2");
    let reopened = harness2.open_session(&sid).await.expect("reopen");
    reopened
        .prompt(UserInput::typed("after reopen"), CancellationToken::new())
        .await
        .expect("after reopen prompt");

    let after_reopen = std::fs::read(&journal_file).expect("read journal after reopen");
    assert!(
        after_reopen.starts_with(&before_reopen),
        "reopen + append preserves all earlier journal bytes verbatim"
    );
    assert!(after_reopen.len() > before_reopen.len());
}

struct NoopWake;

impl Wake for NoopWake {
    fn wake(self: Arc<Self>) {}
}

fn noop_waker() -> Waker {
    Waker::from(Arc::new(NoopWake))
}

/// Polls `fut` once and drops it immediately to verify cancel safety (R17).
fn poll_once_and_drop<F: Future>(fut: F) {
    let mut fut = Box::pin(fut);
    let waker = noop_waker();
    let mut cx = Context::from_waker(&waker);
    drop(Pin::as_mut(&mut fut).poll(&mut cx));
    drop(fut);
}

#[tokio::test(flavor = "multi_thread")]
async fn async_reload_methods_are_cancel_safe() {
    let dir = TempDir::new("cancel-safe");
    let store_dir = dir.sub("sessions");
    let store = Arc::new(DirStore::new(store_dir.clone(), Holder::fixed(1)));
    let eng_id = bench_engine();
    let engine = ScriptedEngine::new(
        eng_id,
        vec![
            ScriptStep::reply("One.", 300, 0),
            ScriptStep::reply("Two.", 600, 250),
            ScriptStep::reply(
                "Summary of turn one so the session sheds it for cancel-safety checks.",
                500,
                250,
            ),
        ],
    );
    let ids = Arc::new(SeqIds::new());
    let harness = Harness::new(
        HarnessConfig::new(
            Arc::clone(&store) as Arc<dyn Store>,
            Arc::clone(&ids) as Arc<dyn Ids>,
        )
        .engine(Arc::clone(&engine) as Arc<dyn Engine>)
        .clock(Arc::new(FixedClock::new(UnixMillis::new(
            1_700_000_000_000,
        )))),
    )
    .expect("harness");
    let session = harness
        .new_session(SessionSpec::new())
        .await
        .expect("new session");
    let sid = session.id();

    session
        .prompt(UserInput::typed("first"), CancellationToken::new())
        .await
        .expect("t1");
    let shed_target = session.snapshot().expect("snap").live_tree().active_entry();
    session
        .prompt(UserInput::typed("second"), CancellationToken::new())
        .await
        .expect("t2");
    session
        .compact(None, CancellationToken::new())
        .await
        .expect("compact");

    let journal_file = store_dir.join(sid.to_string()).join("journal.jsonl");
    let bytes_before = std::fs::read(&journal_file).expect("read journal");

    let snap = session.snapshot().expect("snap");
    assert!(!snap.is_hydrated());

    // Poll once and drop each public async reload future on Snapshot and Session.
    poll_once_and_drop(snap.hydrate());
    poll_once_and_drop(snap.tree());
    poll_once_and_drop(snap.price(shed_target));
    poll_once_and_drop(snap.prices());
    poll_once_and_drop(session.tree());
    poll_once_and_drop(session.price(shed_target));
    poll_once_and_drop(session.prices());

    // Every call still succeeds cleanly afterwards and journal bytes are untouched.
    let hydrated = snap.hydrate().await.expect("hydrate after drop");
    assert_eq!(
        hydrated.tree().expect("tree").nodes().len(),
        session.tree().await.expect("session tree").nodes().len()
    );
    assert!(session.price(shed_target).await.expect("price").is_some());
    assert!(!session.prices().await.expect("prices").is_empty());

    // Also test Journal::reload_entry and Journal::hydrate_tree cancel safety directly.
    drop(session);
    drop(harness);
    let store2: Arc<dyn Store> = Arc::new(DirStore::new(store_dir, Holder::fixed(2)));
    let clock = FixedClock::new(UnixMillis::new(1_700_000_050_000));
    let ids = SeqIds::new();
    let (mut journal, _) = Journal::open(store2, sid, &clock, &ids)
        .await
        .expect("open journal");
    journal.shed_inactive();
    assert!(journal.tree().shed_len() > 0);
    poll_once_and_drop(journal.reload_entry(shed_target));
    poll_once_and_drop(journal.hydrate_tree());
    let reloaded = journal
        .reload_entry(shed_target)
        .await
        .expect("reload_entry after drop")
        .expect("entry present");
    assert_eq!(reloaded.id, shed_target);
    let full_tree = journal
        .hydrate_tree()
        .await
        .expect("hydrate_tree after drop");
    assert!(full_tree.is_hydrated());

    let bytes_after = std::fs::read(&journal_file).expect("read journal after");
    assert_eq!(
        bytes_before, bytes_after,
        "read-only reloads never alter journal bytes"
    );
}
