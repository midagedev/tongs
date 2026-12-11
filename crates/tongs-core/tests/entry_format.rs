#![cfg(test)]
//! Journal format v1, frozen (design §3): one golden line a kind (and a line for each shape of a kind's enums), written
//! byte for byte and read back to the same entry; then every way a line can fail to be v1, each by its name; then the
//! `<name>: <what> — <next step>` shape of every error's text (R3, design §12).

use tongs_core::digest::PrefixDigest;
use tongs_core::engine::{Answer, Call, CallId, EngineId, ModelName, ServerError, ToolName};
use tongs_core::entry::{
    ApproverKind, AssistantEntry, Capability, CommandEnd, CommandEntry, Compaction, CutEntry,
    Ended, EngineEntry, EngineName, Entry, EntryBody, EnvName, ErrorName, FactEntry, FactSource,
    Folder, FolderPath, FormatError, HeadEntry, HeadName, HeaderEntry, Kind, Origin, PartialEntry,
    PolicyEntry, PolicyEvent, RefusedEntry, Sent, StartedEntry, ToolEntry, ToolResult, UserEntry,
    Why,
};
use tongs_core::ids::EntryId;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::units::{Millis, Tokens, UnixMillis};
use tongs_core::wire::{
    ReasoningRule, RenderSettings, RequestFields, Temperature, ToolChoice, ToolSpecs, WireProfile,
    WireVersion,
};

fn id(n: u128) -> EntryId {
    EntryId::from_bytes(n.to_be_bytes())
}

fn entry(n: u128, parent: Option<u128>, body: EntryBody) -> Entry {
    Entry {
        id: id(n),
        parent: parent.map(id),
        at: UnixMillis::new(1_765_000_000_000),
        body,
    }
}

fn engine() -> EngineId {
    EngineId {
        backend: "bloomery-cuda".into(),
        served_model: ModelName::new("qwen"),
        fingerprint: "unknown".into(),
    }
}

fn sent() -> Sent {
    Sent {
        digest: PrefixDigest::from_bytes([0xab; 32]),
        messages: 3,
        engine: engine(),
        fields: RequestFields {
            model: ModelName::new("qwen"),
            max_tokens: Some(Tokens::new(64)),
            temperature: Some(Temperature::new(0.7).unwrap()),
            tool_choice: Some(ToolChoice::Required),
            parallel_tool_calls: Some(false),
        },
    }
}

fn reported() -> Usage {
    Usage {
        reused: Reused::Reported {
            prompt: Tokens::new(120),
            cached: Tokens::new(100),
        },
        completion: Some(Tokens::new(9)),
    }
}

fn tool(result: ToolResult) -> EntryBody {
    EntryBody::Tool(ToolEntry {
        call: CallId::new("c1"),
        result,
    })
}

/// Every kind, and every shape of the enums inside one, with its line as format v1 writes it.
/// A `command` entry that ran `make test`.
fn command(ended: CommandEnd, output: &str) -> EntryBody {
    EntryBody::Command(CommandEntry {
        command: "make test".into(),
        ended,
        output: output.into(),
    })
}

fn goldens() -> Vec<(Entry, &'static str)> {
    [
        header_goldens(),
        turn_goldens(),
        cut_goldens(),
        off_path_goldens(),
        side_goldens(),
    ]
    .concat()
}

/// The first header and a compaction header.
fn header_goldens() -> Vec<(Entry, &'static str)> {
    let header = HeaderEntry {
        system: "You are terse.".into(),
        tools: Some(
            ToolSpecs::from_json(r#"[{"type":"function","function":{"name":"read"}}]"#).unwrap(),
        ),
        settings: Some(RenderSettings::from_json(r#"{"enable_thinking":false}"#).unwrap()),
        wire: WireProfile::default(),
        why: Why::Start,
        folder: Folder::Unrecorded,
    };
    let compaction = HeaderEntry {
        system: String::new(),
        tools: None,
        settings: None,
        wire: WireProfile {
            version: WireVersion::V1,
            reasoning: ReasoningRule::Drop,
        },
        why: Why::Compaction(Compaction {
            summary: "We named red.".into(),
            tail_start: id(2),
            instruction: "Summarise.".into(),
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
        }),
        folder: Folder::Unrecorded,
    };
    let started_in = HeaderEntry {
        system: "You are terse.".into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why: Why::Start,
        folder: Folder::At(FolderPath::new("/work/a").unwrap()),
    };
    vec![
        (
            entry(1, None, EntryBody::Header(header)),
            r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1765000000000,"kind":"header","system":"You are terse.","tools":[{"type":"function","function":{"name":"read"}}],"settings":{"enable_thinking":false},"wire":{"version":1,"reasoning":"send"},"why":"start"}"#,
        ),
        (
            // The folder follows `why`, and a header that records none is the line v1 always wrote, byte for byte.
            entry(1, None, EntryBody::Header(started_in)),
            r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1765000000000,"kind":"header","system":"You are terse.","wire":{"version":1,"reasoning":"send"},"why":"start","folder":"/work/a"}"#,
        ),
        (
            entry(9, Some(8), EntryBody::Header(compaction)),
            r#"{"v":1,"id":"00000000000000000000000000000009","parent":"00000000000000000000000000000008","at":1765000000000,"kind":"header","system":"","wire":{"version":1,"reasoning":"drop"},"why":{"compaction":{"summary":"We named red.","tail_start":"00000000000000000000000000000002","instruction":"Summarise.","usage":{}}}}"#,
        ),
    ]
}

/// A user entry, an assistant entry with a call, and a tool entry of each result shape.
fn turn_goldens() -> Vec<(Entry, &'static str)> {
    let calls = Answer {
        text: String::new(),
        reasoning: "think".into(),
        calls: vec![Call {
            id: CallId::new("c1"),
            name: ToolName::new("read"),
            arguments: r#"{"path": "a"}"#.into(),
        }],
        finish: Some("tool_calls".into()),
    };
    vec![
        (
            entry(
                2,
                Some(1),
                EntryBody::User(UserEntry {
                    text: "Name one \"primary\" colour.\n".into(),
                    origin: Origin::Typed,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000002","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"user","text":"Name one \"primary\" colour.\n","origin":"typed"}"#,
        ),
        (
            entry(
                3,
                Some(2),
                EntryBody::Assistant(AssistantEntry {
                    answer: calls,
                    request: sent(),
                    usage: reported(),
                    verdict: Verdict::Met {
                        floor: Tokens::new(99),
                        cached: Tokens::new(100),
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000003","parent":"00000000000000000000000000000002","at":1765000000000,"kind":"assistant","answer":{"text":"","reasoning":"think","calls":[{"id":"c1","name":"read","arguments":"{\"path\": \"a\"}"}],"finish":"tool_calls"},"request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"usage":{"prompt":120,"cached":100,"completion":9},"verdict":{"met":{"floor":99,"cached":100}}}"#,
        ),
        (
            entry(
                4,
                Some(3),
                tool(ToolResult::Output {
                    text: "ok".into(),
                    exit: Some(0),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":{"output":{"text":"ok","exit":0}}}"#,
        ),
        (
            entry(
                4,
                Some(3),
                tool(ToolResult::Error {
                    name: ErrorName::new("unknown_tool").unwrap(),
                    message: "no tool named read".into(),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":{"error":{"name":"unknown_tool","message":"no tool named read"}}}"#,
        ),
        (
            entry(4, Some(3), tool(ToolResult::Rejected { why: None })),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":{"rejected":{}}}"#,
        ),
        (
            entry(4, Some(3), tool(ToolResult::Interrupted)),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":"interrupted"}"#,
        ),
        (
            entry(4, Some(3), tool(ToolResult::NotRun)),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":"not_run"}"#,
        ),
        (
            entry(4, Some(3), command(CommandEnd::Exited { code: 3 }, "out\n")),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"command","command":"make test","ended":{"exited":{"code":3}},"output":"out\n"}"#,
        ),
        (
            entry(4, Some(3), command(CommandEnd::Signaled { signal: 9 }, "")),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"command","command":"make test","ended":{"signaled":{"signal":9}},"output":""}"#,
        ),
        (
            entry(
                4,
                Some(3),
                command(
                    CommandEnd::TimedOut {
                        after: Millis::new(2000),
                    },
                    "slow\n",
                ),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"command","command":"make test","ended":{"timed_out":{"after":2000}},"output":"slow\n"}"#,
        ),
        (
            entry(4, Some(3), command(CommandEnd::Cancelled, "half")),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"command","command":"make test","ended":"cancelled","output":"half"}"#,
        ),
    ]
}

/// The answer a person stopped, carried: written before the entry of the prompt that follows the stop.
fn cut_goldens() -> Vec<(Entry, &'static str)> {
    vec![
        (
            entry(
                5,
                Some(4),
                EntryBody::Cut(CutEntry {
                    partial: id(6),
                    answer: Answer {
                        text: "The sea".into(),
                        ..Answer::default()
                    },
                    calls: 0,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000005","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"cut","partial":"00000000000000000000000000000006","answer":{"text":"The sea"},"calls":0}"#,
        ),
        (
            entry(
                5,
                Some(4),
                EntryBody::Cut(CutEntry {
                    partial: id(6),
                    answer: Answer {
                        text: "The sea".into(),
                        reasoning: "think".into(),
                        ..Answer::default()
                    },
                    calls: 1,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000005","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"cut","partial":"00000000000000000000000000000006","answer":{"text":"The sea","reasoning":"think"},"calls":1}"#,
        ),
    ]
}

/// The off-path kinds: a partial answer of two endings and a refused request.
fn off_path_goldens() -> Vec<(Entry, &'static str)> {
    let arrived = Answer {
        text: "The sea".into(),
        ..Answer::default()
    };
    let server_error = ServerError {
        kind: Some("server_error".into()),
        code: Some("500".into()),
        message: "tool-call markup: unclosed".into(),
    };
    vec![
        (
            entry(
                5,
                Some(4),
                EntryBody::Partial(PartialEntry {
                    request: sent(),
                    answer: arrived.clone(),
                    ended: Ended::Cancelled,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000005","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"partial","request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"answer":{"text":"The sea"},"ended":"cancelled"}"#,
        ),
        (
            entry(
                5,
                Some(4),
                EntryBody::Partial(PartialEntry {
                    request: sent(),
                    answer: Answer::default(),
                    ended: Ended::FirstTokenTimeout {
                        waited: Millis::new(30_000),
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000005","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"partial","request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"answer":{"text":""},"ended":{"first_token_timeout":{"waited":30000}}}"#,
        ),
        (
            entry(
                6,
                Some(4),
                EntryBody::Refused(RefusedEntry {
                    request: sent(),
                    answer: arrived,
                    error: server_error,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000006","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"refused","request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"answer":{"text":"The sea"},"error":{"type":"server_error","code":"500","message":"tool-call markup: unclosed"}}"#,
        ),
    ]
}

/// The side kinds: a head, a started mark, two facts and two policy events.
fn side_goldens() -> Vec<(Entry, &'static str)> {
    vec![
        (
            entry(
                7,
                Some(4),
                EntryBody::Head(HeadEntry {
                    name: HeadName::new("try-2").unwrap(),
                    to: id(2),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"head","name":"try-2","to":"00000000000000000000000000000002"}"#,
        ),
        (
            entry(
                7,
                Some(3),
                EntryBody::Started(StartedEntry {
                    entry: id(3),
                    call: CallId::new("c1"),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"started","entry":"00000000000000000000000000000003","call":"c1"}"#,
        ),
        (
            entry(
                7,
                Some(1),
                EntryBody::Fact(FactEntry {
                    engine: engine(),
                    capability: Capability::Reuse,
                    value: serde_json::json!({"live_append": {"slack": 1}}),
                    source: FactSource::Configured,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"fact","engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"capability":"reuse","value":{"live_append":{"slack":1}},"source":"configured"}"#,
        ),
        (
            entry(
                7,
                Some(1),
                EntryBody::Fact(FactEntry {
                    engine: engine(),
                    capability: Capability::RenderProbe,
                    value: serde_json::json!(true),
                    source: FactSource::Probed {
                        requests: 4,
                        server_version: "0.4.6".into(),
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"fact","engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"capability":"render_probe","value":true,"source":{"probed":{"requests":4,"server_version":"0.4.6"}}}"#,
        ),
        // 2026-12-11 (tongs105): the entry's name is an enum (`named` with the config's name, or `addressed` for a chat
        // started with an address alone), not a string that can be empty. The first form of this entry (`"name":"fast"`)
        // was never released and is not read.
        (
            entry(
                7,
                Some(3),
                EntryBody::Engine(EngineEntry {
                    name: EngineName::Named("fast".into()),
                    engine: engine(),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"engine","name":{"named":"fast"},"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"}}"#,
        ),
        (
            entry(
                7,
                Some(3),
                EntryBody::Engine(EngineEntry {
                    name: EngineName::Addressed,
                    engine: engine(),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"engine","name":"addressed","engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"}}"#,
        ),
        (
            entry(
                7,
                Some(1),
                EntryBody::Policy(PolicyEntry {
                    event: PolicyEvent::Start {
                        approver: ApproverKind::AllowAll,
                        env: vec![EnvName::new("HOME").unwrap(), EnvName::new("PATH").unwrap()],
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"policy","event":{"start":{"approver":"allow_all","env":["HOME","PATH"]}}}"#,
        ),
        (
            entry(
                7,
                Some(1),
                EntryBody::Policy(PolicyEntry {
                    event: PolicyEvent::Always {
                        tool: ToolName::new("shell"),
                        key: "cargo test".into(),
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"policy","event":{"always":{"tool":"shell","key":"cargo test"}}}"#,
        ),
    ]
}

#[test]
fn every_kind_writes_its_golden_line_and_reads_back() {
    let goldens = goldens();
    for kind in Kind::ALL {
        assert!(
            goldens.iter().any(|(entry, _)| entry.kind() == kind),
            "the golden table covers every kind; {kind} is missing"
        );
    }
    for (entry, golden) in goldens {
        let mut written = Vec::new();
        entry.write_line(&mut written).unwrap();
        assert_eq!(
            String::from_utf8(written).unwrap(),
            format!("{golden}\n"),
            "{} is written as the frozen v1 line, keys in order, with one newline",
            entry.kind()
        );
        assert_eq!(
            Entry::from_line(golden.as_bytes(), 1).unwrap(),
            entry,
            "the {} line reads back to the same entry",
            entry.kind()
        );
    }
}

/// The header golden line with `extra` spliced in before its closing brace.
fn header_with(extra: &str) -> String {
    let (line, _) = goldens().swap_remove(0);
    let mut written = Vec::new();
    line.write_line(&mut written).unwrap();
    let text = String::from_utf8(written).unwrap();
    format!("{},{extra}}}", text.trim_end().trim_end_matches('}'))
}

fn read(line: &str) -> Result<Entry, FormatError> {
    Entry::from_line(line.as_bytes(), 7)
}

#[test]
fn a_newer_version_is_refused_by_name_before_anything_else_is_read() {
    assert_eq!(
        read(r#"{"kind":"rewritten","v":2,"anything":[1,2]}"#),
        Err(FormatError::UnknownVersion {
            line: 7,
            version: 2
        }),
        "v is checked first: a v2 line is unknown_version whatever else it holds"
    );
}

#[test]
fn unknown_and_reserved_kinds_are_refused_by_name() {
    let common = r#""v":1,"id":"00000000000000000000000000000001","parent":null,"at":1"#;
    assert_eq!(
        read(&format!(r#"{{{common},"kind":"note"}}"#)),
        Err(FormatError::UnknownKind {
            line: 7,
            kind: "note".into()
        }),
        "a kind format v1 does not have is unknown_kind"
    );
    for kind in ["job", "item", "cache"] {
        assert_eq!(
            read(&format!(r#"{{{common},"kind":"{kind}"}}"#)),
            Err(FormatError::ReservedKind {
                line: 7,
                kind: kind.into()
            }),
            "{kind} is named by design §3.1 for M3 and refused as reserved, not unknown"
        );
    }
}

#[test]
fn an_undeclared_top_level_field_is_refused_by_its_name() {
    assert_eq!(
        read(&header_with(r#""colour":"red""#)),
        Err(FormatError::UnknownField {
            line: 7,
            kind: Kind::Header,
            field: "colour".into()
        }),
        "a field the kind does not declare is unknown_field, naming it"
    );
}

#[test]
fn everything_else_that_is_not_an_entry_is_malformed() {
    let header = header_with(r#""system":"again""#);
    let cases = [
        ("not JSON", "{\"v\":1".to_owned()),
        ("an array", "[1]".to_owned()),
        ("no v", r#"{"kind":"user"}"#.to_owned()),
        ("v as text", r#"{"v":"1","kind":"user"}"#.to_owned()),
        ("a repeated key", header),
        ("an empty folder", header_with(r#""folder":"""#)),
        ("a relative folder", header_with(r#""folder":"work/a""#)),
        ("a null folder", header_with(r#""folder":null"#)),
        ("a folder that is not text", header_with(r#""folder":7"#)),
        ("trailing bytes", format!("{} x", header_with(r#""z":1"#))),
        (
            "an uppercase id",
            r#"{"v":1,"id":"0000000000000000000000000000000A","parent":null,"at":1,"kind":"user","text":"","origin":"typed"}"#
                .to_owned(),
        ),
        (
            "a missing kind field",
            r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1,"kind":"user","text":""}"#
                .to_owned(),
        ),
        (
            "an unknown nested field",
            r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1,"kind":"fact","engine":{"backend":"a","served_model":"b","fingerprint":"c","port":8080},"capability":"ctx","value":4096,"source":"default"}"#
                .to_owned(),
        ),
        (
            "a line break in a tool spec",
            r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1,"kind":"header","system":"","tools":[
],"wire":{"version":1,"reasoning":"send"},"why":"start"}"#
                .to_owned(),
        ),
        (
            "half a usage report",
            r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1,"kind":"header","system":"","wire":{"version":1,"reasoning":"send"},"why":{"compaction":{"summary":"","tail_start":"00000000000000000000000000000001","instruction":"","usage":{"prompt":3}}}}"#
                .to_owned(),
        ),
    ];
    for (what, line) in cases {
        match read(&line) {
            Err(FormatError::Malformed { line: 7, detail }) => {
                assert!(!detail.is_empty(), "{what}: malformed says what is wrong");
            }
            other => panic!("{what}: expected malformed, got {other:?} for {line}"),
        }
    }
}

#[test]
fn a_folder_belongs_to_the_first_header_only_and_an_unrecorded_one_writes_no_field() {
    let later = r#"{"v":1,"id":"00000000000000000000000000000009","parent":"00000000000000000000000000000008","at":1,"kind":"header","system":"","wire":{"version":1,"reasoning":"send"},"why":"tools","folder":"/work/a"}"#;
    match read(later) {
        Err(FormatError::Malformed { line: 7, detail }) => assert!(
            detail.contains("first header only"),
            "a later header that holds a folder is refused by what it breaks: {detail}"
        ),
        other => panic!("expected malformed for a folder on a later header, got {other:?}"),
    }
    let without = later.replace(r#","folder":"/work/a""#, "");
    assert!(
        read(&without).is_ok(),
        "the same header without the folder reads: only the folder was refused"
    );
    // An unrecorded folder is the absent field, not a value that fails to write: the entry writes, and the line holds
    // no `folder`. (`Folder` itself has no `Serialize`: the rule lives on the header's field, so there is no value of
    // the type whose writing can fail.)
    let unrecorded = entry(
        1,
        None,
        EntryBody::Header(HeaderEntry {
            system: String::new(),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::Unrecorded,
        }),
    );
    let mut written = Vec::new();
    unrecorded
        .write_line(&mut written)
        .expect("an unrecorded folder is the absent field: the entry writes");
    let line = String::from_utf8(written).unwrap();
    assert!(
        !line.contains("folder"),
        "an unrecorded folder leaves the field out: {line}"
    );
}

/// Whether `text` has the shape `<name>: <what> — <next step>`, `name` in snake case.
fn named(text: &str) -> bool {
    let Some((name, rest)) = text.split_once(": ") else {
        return false;
    };
    let snake = !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    let Some((what, next)) = rest.rsplit_once(" — ") else {
        return false;
    };
    snake && !what.is_empty() && !next.trim().is_empty()
}

#[test]
fn every_format_error_names_itself_and_a_next_step() {
    let errors = [
        FormatError::Malformed {
            line: 1,
            detail: "x".into(),
        },
        FormatError::UnknownVersion {
            line: 1,
            version: 2,
        },
        FormatError::UnknownKind {
            line: 1,
            kind: "x".into(),
        },
        FormatError::ReservedKind {
            line: 1,
            kind: "job".into(),
        },
        FormatError::UnknownField {
            line: 1,
            kind: Kind::User,
            field: "x".into(),
        },
        FormatError::Unencodable {
            id: id(1),
            detail: "x".into(),
        },
    ];
    for error in errors {
        assert!(
            named(&error.to_string()),
            "`{error}` has the shape <name>: <what> — <next step>"
        );
    }
}
