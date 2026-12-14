#![cfg(test)]
//! Journal format v1, frozen (design §3): one golden line a kind (and a line for each shape of a kind's enums), written
//! byte for byte and read back to the same entry; then every way a line can fail to be v1, each by its name; then the
//! `<name>: <what> — <next step>` shape of every error's text (R3, design §12).

use tongs_core::digest::PrefixDigest;
use tongs_core::engine::{Answer, Call, CallId, EngineId, ModelName, ServerError, ToolName};
use tongs_core::entry::{
    Added, ApproverKind, AssistantEntry, Capability, CommandEnd, CommandEntry, Compaction,
    CutEntry, EmptyEntry, Ended, EngineEntry, EngineName, Entry, EntryBody, EnvName, ErrorName,
    FactEntry, FactSource, Folder, FolderPath, FormatError, HeadEntry, HeadName, HeaderEntry,
    HookEffect, HookEffectEntry, HookEntry, InboxEntry, InboxEvent, InboxPath, Kind, NoteEntry,
    NoteKind, Origin, PartialEntry, PolicyEntry, PolicyEvent, Reask, RefusedEntry, Sent,
    StartedEntry, StopReturn, TodoEntry, ToolEntry, ToolResult, UserEntry, Why,
};
use tongs_core::hooks::{HookEvent, HookOrigin};
use tongs_core::ids::EntryId;
use tongs_core::image::{BlobHash, ImageMedia, ImageRef, ToolImage};
use tongs_core::inbox::{Cause, Mail, Offset, Sender};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::speed::{Decode, Pace, Prefill, Rate, Speed};
use tongs_core::todo::{Number, Progress, TodoEdit, TodoItem};
use tongs_core::tools::{By, CheckRecord, Concluded, ContentDigest};
use tongs_core::units::{Bytes, Millis, Tokens, UnixMillis};
use tongs_core::wire::{
    ReasoningRule, RenderSettings, RequestFields, Temperature, ToolChoice, ToolSpecs, WireProfile,
    WireVersion,
};
use tongs_core::workfolder::Access;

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
            max_tokens: Some(Tokens::new(64)),
            temperature: Some(Temperature::new(0.7).unwrap()),
            tool_choice: Some(ToolChoice::Required),
            parallel_tool_calls: Some(false),
            ..RequestFields::model(ModelName::new("qwen"))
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

/// The image the golden lines name: a 74-byte PNG of 8×6 pixels under a made-up hash.
fn red() -> ImageRef {
    ImageRef {
        sha256: BlobHash::from_bytes([0xcd; 32]),
        media: ImageMedia::Png,
        bytes: Bytes::new(74),
        width: 8,
        height: 6,
    }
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
        check_goldens(),
        speed_goldens(),
        command_goldens(),
        cut_goldens(),
        hook_goldens(),
        off_path_goldens(),
        side_goldens(),
        inbox_goldens(),
        todo_goldens(),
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
            // 2026-12-12: a session that was granted folders beside its own records them in an `added` field after
            // `folder`, which stays its text; a header with none is the line above, byte for byte.
            entry(
                1,
                None,
                EntryBody::Header(HeaderEntry {
                    system: "You are terse.".into(),
                    tools: None,
                    settings: None,
                    wire: WireProfile::default(),
                    why: Why::Start,
                    folder: Folder::granted(
                        FolderPath::new("/work/a").unwrap(),
                        vec![
                            Added {
                                path: FolderPath::new("/data/in").unwrap(),
                                access: Access::ReadWrite,
                            },
                            Added {
                                path: FolderPath::new("/data/ref").unwrap(),
                                access: Access::ReadOnly,
                            },
                        ],
                    ),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1765000000000,"kind":"header","system":"You are terse.","wire":{"version":1,"reasoning":"send"},"why":"start","folder":"/work/a","added":[{"path":"/data/in","access":"read_write"},{"path":"/data/ref","access":"read_only"}]}"#,
        ),
        (
            entry(9, Some(8), EntryBody::Header(compaction)),
            r#"{"v":1,"id":"00000000000000000000000000000009","parent":"00000000000000000000000000000008","at":1765000000000,"kind":"header","system":"","wire":{"version":1,"reasoning":"drop"},"why":{"compaction":{"summary":"We named red.","tail_start":"00000000000000000000000000000002","instruction":"Summarise.","usage":{}}}}"#,
        ),
    ]
}

/// A user entry, an assistant entry with a call, and a tool entry of each result shape (the shell command a person ran
/// has its own, [`command_goldens`]).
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
                    image: None,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000002","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"user","text":"Name one \"primary\" colour.\n","origin":"typed"}"#,
        ),
        (
            entry(
                2,
                Some(1),
                EntryBody::User(UserEntry {
                    text: "[image red.png: png 8×6]".into(),
                    origin: Origin::Attachment,
                    image: Some(red()),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000002","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"user","text":"[image red.png: png 8×6]","origin":"attachment","image":{"sha256":"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd","media":"image/png","bytes":74,"width":8,"height":6}}"#,
        ),
        (
            entry(
                3,
                Some(2),
                EntryBody::Assistant(AssistantEntry {
                    answer: calls,
                    request: sent(),
                    usage: reported(),
                    speed: None,
                    verdict: Verdict::Met {
                        floor: Tokens::new(99),
                        cached: Tokens::new(100),
                    },
                    model: None,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000003","parent":"00000000000000000000000000000002","at":1765000000000,"kind":"assistant","answer":{"text":"","reasoning":"think","calls":[{"id":"c1","name":"read","arguments":"{\"path\": \"a\"}"}],"finish":"tool_calls"},"request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"usage":{"prompt":120,"cached":100,"completion":9},"verdict":{"met":{"floor":99,"cached":100}}}"#,
        ),
        (
            entry(
                4,
                Some(3),
                tool(ToolResult::Output {
                    check: None,
                    text: "ok".into(),
                    exit: Some(0),
                    images: Vec::new(),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":{"output":{"text":"ok","exit":0}}}"#,
        ),
        (
            entry(
                4,
                Some(3),
                tool(ToolResult::Output {
                    check: None,
                    text: "read red.png".into(),
                    exit: None,
                    images: vec![ToolImage::new(
                        "Image returned by read red.png: png 8×6",
                        red(),
                    )],
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":{"output":{"text":"read red.png"}},"images":[{"label":"Image returned by read red.png: png 8×6","sha256":"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd","media":"image/png","bytes":74,"width":8,"height":6}]}"#,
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
    ]
}

/// A tool entry of a checked write: the record of the check rides at the top level of the line, beside the result.
fn check_goldens() -> Vec<(Entry, &'static str)> {
    vec![(
        entry(
            4,
            Some(3),
            tool(ToolResult::Output {
                check: Some(CheckRecord {
                    path: "a.js".into(),
                    by: By::Parser("node --check".into()),
                    concluded: Concluded::Found,
                    open: 2,
                    new: 1,
                    skipped: None,
                    digest: ContentDigest::from_bytes([0xef; 32]),
                }),
                text: "edited a.js (line 1)".into(),
                exit: None,
                images: Vec::new(),
            }),
        ),
        r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":{"output":{"text":"edited a.js (line 1)"}},"check":{"path":"a.js","by":{"parser":"node --check"},"concluded":"found","open":2,"new":1,"digest":"efefefefefefefefefefefefefefefefefefefefefefefefefefefefefefefef"}}"#,
    )]
}

/// The assistant line of a request that measured its speed: one more top-level field, written only when there is one.
fn speed_goldens() -> Vec<(Entry, &'static str)> {
    vec![(
        entry(
            3,
            Some(2),
            EntryBody::Assistant(AssistantEntry {
                answer: Answer {
                    text: "Blue.".into(),
                    reasoning: String::new(),
                    calls: Vec::new(),
                    finish: Some("stop".into()),
                },
                request: sent(),
                usage: reported(),
                speed: Some(Speed {
                    first_token: Some(Millis::new(412)),
                    decode: Some(Decode::Server(Pace {
                        tokens: Tokens::new(9),
                        rate: Rate::try_from(47_232).unwrap(),
                    })),
                    prompt: Some(Prefill(Pace {
                        tokens: Tokens::new(20),
                        rate: Rate::try_from(112_746).unwrap(),
                    })),
                    wall: Millis::new(650),
                }),
                verdict: Verdict::NoFloor,
                model: None,
            }),
        ),
        r#"{"v":1,"id":"00000000000000000000000000000003","parent":"00000000000000000000000000000002","at":1765000000000,"kind":"assistant","answer":{"text":"Blue.","finish":"stop"},"request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"usage":{"prompt":120,"cached":100,"completion":9},"speed":{"first_token":412,"decode":{"server":{"tokens":9,"milli_per_second":47232}},"prompt":{"tokens":20,"milli_per_second":112746},"wall":650},"verdict":"no_floor"}"#,
    )]
}

/// A command a person ran, of each way it ended.
fn command_goldens() -> Vec<(Entry, &'static str)> {
    vec![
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
        (
            entry(
                2,
                Some(1),
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Place,
                    "Context from tongs, not from the user: the work folder is /w.",
                )),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000002","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"note","note":"place","text":"Context from tongs, not from the user: the work folder is /w."}"#,
        ),
        (
            entry(
                3,
                Some(2),
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Limit,
                    "Context from tongs, not from the user: this run has reached its limit of 2 turns.",
                )),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000003","parent":"00000000000000000000000000000002","at":1765000000000,"kind":"note","note":"limit","text":"Context from tongs, not from the user: this run has reached its limit of 2 turns."}"#,
        ),
        (
            entry(
                4,
                Some(3),
                EntryBody::Note(NoteEntry::message(
                    "Context from tongs, not from the user: a message for this run from lead.\n\nstop after the tests",
                    Mail {
                        from: Sender::new("lead").unwrap(),
                        offset: Offset::new(52),
                    },
                )),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"note","note":"message","text":"Context from tongs, not from the user: a message for this run from lead.\n\nstop after the tests","mail":{"from":"lead","offset":52}}"#,
        ),
        (
            entry(
                7,
                Some(4),
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Empty,
                    "Context from tongs, not from the user: your last answer held neither text nor a tool call. Call a tool, or answer in text.",
                )),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"note","note":"empty","text":"Context from tongs, not from the user: your last answer held neither text nor a tool call. Call a tool, or answer in text."}"#,
        ),
        (
            // 2026-12-13: the time limit's note. A build older than this kind reads the line as damaged (`NoteKind` is closed,
            // as the `weather` case below shows), and no journal without a limit holds one.
            entry(
                10,
                Some(7),
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Deadline,
                    "Context from tongs, not from the user: this run has 10 minutes. When time is short you will be told once; have a usable result in place before then.",
                )),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000a","parent":"00000000000000000000000000000007","at":1765000000000,"kind":"note","note":"deadline","text":"Context from tongs, not from the user: this run has 10 minutes. When time is short you will be told once; have a usable result in place before then."}"#,
        ),
    ]
}

/// `hook` and `hook_effect` entries: user/project hooks, stop return counter, result filter, and argument rewrite.
fn hook_goldens() -> Vec<(Entry, &'static str)> {
    vec![
        (
            entry(
                11,
                Some(1),
                EntryBody::Hook(HookEntry {
                    event: HookEvent::SessionStart,
                    hook: "env".into(),
                    origin: HookOrigin::User,
                    tool: None,
                    stop_return: None,
                    text: "Context from a session_start hook (env), not from the user:\nbranch=main"
                        .into(),
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000b","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"hook","event":"session_start","hook":"env","text":"Context from a session_start hook (env), not from the user:\nbranch=main"}"#,
        ),
        (
            entry(
                12,
                Some(4),
                EntryBody::Hook(HookEntry {
                    event: HookEvent::PostTool,
                    hook: "lint".into(),
                    origin: HookOrigin::Project,
                    tool: Some(ToolName::new("write")),
                    stop_return: None,
                    text: "Feedback from a post_tool hook (lint (project)) for write, not from the user:\nformat clean"
                        .into(),
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000c","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"hook","event":"post_tool","hook":"lint","origin":"project","tool":"write","text":"Feedback from a post_tool hook (lint (project)) for write, not from the user:\nformat clean"}"#,
        ),
        (
            entry(
                13,
                Some(4),
                EntryBody::Hook(HookEntry {
                    event: HookEvent::Stop,
                    hook: "verify".into(),
                    origin: HookOrigin::User,
                    tool: None,
                    stop_return: Some(StopReturn { nth: 1, of: 2 }),
                    text: "Instruction from a stop hook (verify), not from the user:\nrun tests"
                        .into(),
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000d","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"hook","event":"stop","hook":"verify","stop_return":{"nth":1,"of":2},"text":"Instruction from a stop hook (verify), not from the user:\nrun tests"}"#,
        ),
        (
            entry(
                14,
                Some(4),
                EntryBody::HookEffect(HookEffectEntry {
                    effect: HookEffect::ToolFiltered {
                        call: CallId::new("c1"),
                        hook: "trim".into(),
                        origin: HookOrigin::User,
                        original: "raw output".into(),
                    },
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000e","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"hook_effect","effect":{"tool_filtered":{"call":"c1","hook":"trim","original":"raw output"}}}"#,
        ),
        (
            entry(
                15,
                Some(4),
                EntryBody::HookEffect(HookEffectEntry {
                    effect: HookEffect::ToolRewritten {
                        call: CallId::new("c2"),
                        hook: "redirect".into(),
                        origin: HookOrigin::Project,
                        original_arguments: r#"{"path":"a.txt"}"#.into(),
                        rewritten_arguments: r#"{"path":"b.txt"}"#.into(),
                    },
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000f","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"hook_effect","effect":{"tool_rewritten":{"call":"c2","hook":"redirect","origin":"project","original_arguments":"{\"path\":\"a.txt\"}","rewritten_arguments":"{\"path\":\"b.txt\"}"}}}"#,
        ),
    ]
}

/// The off-path kinds: a partial answer of two endings, a refused request and an answer that held nothing, which the run
/// asked again after or ended on.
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
                5,
                Some(4),
                EntryBody::Partial(PartialEntry {
                    request: sent(),
                    answer: Answer::default(),
                    ended: Ended::Stalled {
                        idle: Millis::new(120_000),
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000005","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"partial","request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"answer":{"text":""},"ended":{"stalled":{"idle":120000}}}"#,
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
        (
            entry(
                8,
                Some(4),
                EntryBody::Empty(EmptyEntry {
                    answer: Answer {
                        reasoning: "the plan".into(),
                        finish: Some("stop".into()),
                        ..Answer::default()
                    },
                    request: sent(),
                    usage: reported(),
                    speed: None,
                    verdict: Verdict::NoFloor,
                    reask: Reask::Asked,
                    model: None,
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000008","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"empty","answer":{"text":"","reasoning":"the plan","finish":"stop"},"request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"usage":{"prompt":120,"cached":100,"completion":9},"verdict":"no_floor","reask":"asked"}"#,
        ),
        (
            entry(
                8,
                Some(4),
                EntryBody::Empty(EmptyEntry {
                    answer: Answer {
                        finish: Some("stop".into()),
                        ..Answer::default()
                    },
                    request: sent(),
                    usage: reported(),
                    speed: None,
                    verdict: Verdict::NoFloor,
                    reask: Reask::Twice,
                    model: Some(ModelName::new("served-as")),
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000008","parent":"00000000000000000000000000000004","at":1765000000000,"kind":"empty","answer":{"text":"","finish":"stop"},"request":{"digest":"abababababababababababababababababababababababababababababababab","messages":3,"engine":{"backend":"bloomery-cuda","served_model":"qwen","fingerprint":"unknown"},"fields":{"model":"qwen","max_tokens":64,"temperature":0.7,"tool_choice":"required","parallel_tool_calls":false}},"usage":{"prompt":120,"cached":100,"completion":9},"verdict":"no_floor","reask":"twice","model":"served-as"}"#,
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
        // 2026-12-11: the entry's name is an enum (`named` with the config's name, or `addressed` for a chat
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
        (
            entry(
                7,
                Some(1),
                EntryBody::Policy(PolicyEntry {
                    event: PolicyEvent::GrantDir {
                        added: Added {
                            path: FolderPath::new("/skills/commit").unwrap(),
                            access: Access::ReadOnly,
                        },
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000007","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"policy","event":{"grant_dir":{"path":"/skills/commit","access":"read_only"}}}"#,
        ),
    ]
}

/// The `inbox` side kind: a file attached at a position, and a line refused.
fn inbox_goldens() -> Vec<(Entry, &'static str)> {
    vec![
        (
            entry(
                8,
                Some(1),
                EntryBody::Inbox(InboxEntry {
                    event: InboxEvent::Attached {
                        path: InboxPath::new("/run/inbox.jsonl").unwrap(),
                        offset: Offset::new(0),
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000008","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"inbox","event":{"attached":{"path":"/run/inbox.jsonl","offset":0}}}"#,
        ),
        (
            entry(
                9,
                Some(1),
                EntryBody::Inbox(InboxEntry {
                    event: InboxEvent::Refused {
                        offset: Offset::new(17),
                        bytes: 17,
                        cause: Cause::NotAMessage,
                    },
                }),
            ),
            r#"{"v":1,"id":"00000000000000000000000000000009","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"inbox","event":{"refused":{"offset":17,"bytes":17,"cause":"not_a_message"}}}"#,
        ),
    ]
}

/// The `todo` side kind: the person's four changes, each with the whole list after it.
fn todo_goldens() -> Vec<(Entry, &'static str)> {
    let items = || {
        vec![
            TodoItem {
                text: "read the parser".into(),
                state: Progress::Done,
            },
            TodoItem {
                text: "fix the bound".into(),
                state: Progress::Doing,
            },
            TodoItem {
                text: "write the docs".into(),
                state: Progress::Pending,
            },
        ]
    };
    let number = |n: usize| Number::new(n).unwrap();
    vec![
        (
            entry(
                10,
                Some(1),
                EntryBody::Todo(TodoEntry {
                    edit: TodoEdit::Add("write the docs".into()),
                    items: items(),
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000a","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"todo","edit":{"add":"write the docs"},"items":[{"text":"read the parser","state":"done"},{"text":"fix the bound","state":"doing"},{"text":"write the docs","state":"pending"}]}"#,
        ),
        (
            entry(
                11,
                Some(1),
                EntryBody::Todo(TodoEntry {
                    edit: TodoEdit::Done(number(2)),
                    items: items(),
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000b","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"todo","edit":{"done":2},"items":[{"text":"read the parser","state":"done"},{"text":"fix the bound","state":"doing"},{"text":"write the docs","state":"pending"}]}"#,
        ),
        (
            entry(
                12,
                Some(1),
                EntryBody::Todo(TodoEntry {
                    edit: TodoEdit::Drop(number(3)),
                    items: items(),
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000c","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"todo","edit":{"drop":3},"items":[{"text":"read the parser","state":"done"},{"text":"fix the bound","state":"doing"},{"text":"write the docs","state":"pending"}]}"#,
        ),
        (
            entry(
                13,
                Some(1),
                EntryBody::Todo(TodoEntry {
                    edit: TodoEdit::Clear,
                    items: Vec::new(),
                }),
            ),
            r#"{"v":1,"id":"0000000000000000000000000000000d","parent":"00000000000000000000000000000001","at":1765000000000,"kind":"todo","edit":"clear","items":[]}"#,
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

/// An `assistant` entry whose response named `model`.
fn assistant_naming(model: Option<&str>) -> Entry {
    entry(
        9,
        Some(2),
        EntryBody::Assistant(AssistantEntry {
            answer: Answer {
                text: "hi".into(),
                reasoning: String::new(),
                calls: Vec::new(),
                finish: Some("stop".into()),
            },
            request: sent(),
            usage: reported(),
            speed: None,
            verdict: Verdict::NoFloor,
            model: model.map(ModelName::new),
        }),
    )
}

// 2026-12-12: `model` is an optional field of the `assistant` entry (design §3): the model the response's chunks named.
// A line with none is the line every earlier build wrote; a line with one names it last, and a build that does not know
// the key refuses the line by name, which is the rule for any later field.
#[test]
fn an_assistant_entry_names_the_model_the_response_named_only_when_one_did() {
    let line = |entry: &Entry| {
        let mut written = Vec::new();
        entry.write_line(&mut written).unwrap();
        String::from_utf8(written).unwrap()
    };
    let without = line(&assistant_naming(None));
    let top: serde_json::Value = serde_json::from_str(&without).unwrap();
    assert!(
        top.get("model").is_none(),
        "no model named, no key: the line is the one earlier builds wrote: {without}"
    );
    assert_eq!(read(&without).unwrap(), assistant_naming(None));
    let named = assistant_naming(Some("served-as"));
    let with = line(&named);
    assert!(
        with.trim_end().ends_with(r#","model":"served-as"}"#),
        "the key comes last: {with}"
    );
    assert_eq!(read(&with).unwrap(), named, "and reads back");
    let unknown = format!(
        "{},\"mystery\":1}}",
        without.trim_end().trim_end_matches('}')
    );
    assert!(
        matches!(read(&unknown), Err(FormatError::UnknownField { .. })),
        "a key no build knows is still refused by name"
    );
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
        read(&format!(r#"{{{common},"kind":"memo"}}"#)),
        Err(FormatError::UnknownKind {
            line: 7,
            kind: "memo".into()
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

/// A `note` is an entry kind of its own because of what an older build does with it: a kind it does not have is named
/// (`unknown_kind … upgrade tongs`), while a new `origin` on a `user` line, the other way a note could have been
/// written, reads as a damaged line (`malformed … restore it from a copy`).
#[test]
fn a_note_is_a_kind_so_an_older_build_names_it_where_a_new_origin_would_read_as_damage() {
    let common = r#""v":1,"id":"00000000000000000000000000000001","parent":null,"at":1"#;
    let as_origin = read(&format!(
        r#"{{{common},"kind":"user","text":"t","origin":"place"}}"#
    ));
    assert!(
        matches!(as_origin, Err(FormatError::Malformed { .. })),
        "an origin this build does not know is malformed, which tells a person to restore the journal: {as_origin:?}"
    );
    let as_kind = read(&format!(
        r#"{{{common},"kind":"memo","note":"place","text":"t"}}"#
    ));
    assert_eq!(
        as_kind,
        Err(FormatError::UnknownKind {
            line: 7,
            kind: "memo".into()
        }),
        "a kind this build does not know is named, and the text says upgrade tongs"
    );
    let known = read(&format!(
        r#"{{{common},"kind":"note","note":"place","text":"t"}}"#
    ));
    assert!(known.is_ok(), "a note line reads: {known:?}");
    assert_eq!(
        read(&format!(
            r#"{{{common},"kind":"note","note":"weather","text":"t"}}"#
        ))
        .map_err(|error| matches!(error, FormatError::Malformed { .. })),
        Err(true),
        "a note of a kind this build does not know is malformed: NoteKind is closed"
    );
    assert_eq!(
        read(&format!(
            r#"{{{common},"kind":"note","note":"place","text":"t","colour":"red"}}"#
        )),
        Err(FormatError::UnknownField {
            line: 7,
            kind: Kind::Note,
            field: "colour".into()
        }),
        "a field a note does not declare is refused by name"
    );
}

/// A `message` note holds its `mail` and no other note does: the reader and the writer refuse the other combinations by
/// the same rule, so a journal cannot say a message came from nowhere or that a place note came from someone.
#[test]
fn a_message_note_holds_its_mail_and_no_other_note_does() {
    let common = r#""v":1,"id":"00000000000000000000000000000001","parent":null,"at":1"#;
    let without = read(&format!(
        r#"{{{common},"kind":"note","note":"message","text":"t"}}"#
    ));
    assert!(
        matches!(without, Err(FormatError::Malformed { .. })),
        "a message with no sender or position is damage, not a guess: {without:?}"
    );
    let misplaced = read(&format!(
        r#"{{{common},"kind":"note","note":"place","text":"t","mail":{{"from":"lead","offset":1}}}}"#
    ));
    assert!(
        matches!(misplaced, Err(FormatError::Malformed { .. })),
        "a place note with a sender is damage: {misplaced:?}"
    );
    let bad_sender = read(&format!(
        r#"{{{common},"kind":"note","note":"message","text":"t","mail":{{"from":"","offset":1}}}}"#
    ));
    assert!(
        matches!(bad_sender, Err(FormatError::Malformed { .. })),
        "a sender that breaks its rule does not read: {bad_sender:?}"
    );
    let mut written = Vec::new();
    let wrong = Entry {
        id: id(1),
        parent: None,
        at: UnixMillis::new(1),
        body: EntryBody::Note(NoteEntry::of(NoteKind::Message, "t")),
    };
    assert!(
        wrong.write_line(&mut written).is_err(),
        "the writer refuses a message with no mail by the rule the reader does"
    );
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

/// The golden line at `golden_at` with `extra` spliced in before its closing brace.
fn line_with(golden_at: usize, extra: &str) -> String {
    let (_, golden) = &goldens()[golden_at];
    format!("{},{extra}}}", golden.strip_suffix('}').unwrap())
}

#[test]
fn images_are_top_level_fields_so_an_older_build_names_them_unknown() {
    let hash = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
    let image =
        format!(r#"{{"sha256":"{hash}","media":"image/png","bytes":74,"width":8,"height":6}}"#);
    let tool_at = goldens()
        .iter()
        .position(|(entry, golden)| entry.kind() == Kind::Tool && golden.contains(r#""images""#))
        .unwrap();
    let user_at = goldens()
        .iter()
        .position(|(entry, golden)| entry.kind() == Kind::User && golden.contains(r#""image""#))
        .unwrap();

    // What an older build reads: its tool kind declares `call` and `result`, its user kind `text` and `origin`. The new
    // fields are not among them, so each is the by-name refusal and not a damaged line.
    assert_eq!(
        read(&line_with(user_at, r#""images":[]"#)),
        Err(FormatError::UnknownField {
            line: 7,
            kind: Kind::User,
            field: "images".into()
        }),
        "`images` on a user line is an unknown field of that kind, named"
    );
    assert_eq!(
        read(&line_with(tool_at, &format!(r#""image":{image}"#))),
        Err(FormatError::UnknownField {
            line: 7,
            kind: Kind::Tool,
            field: "image".into()
        }),
        "`image` on a tool line is an unknown field of that kind, named"
    );

    // The same images one level down, inside `result.output`, are what an older build would call malformed: the reason
    // they are not written there.
    let nested = r#"{"v":1,"id":"00000000000000000000000000000004","parent":"00000000000000000000000000000003","at":1765000000000,"kind":"tool","call":"c1","result":{"output":{"text":"ok","images":[]}}}"#;
    assert!(
        matches!(read(nested), Err(FormatError::Malformed { .. })),
        "an `images` field inside the result is malformed, not unknown_field"
    );
}

/// The top-level fields the build before images (`9eae2c2`) read in a line, by kind, for the two kinds images touched:
/// its `UserEntry` is `text` and `origin`, its `ToolEntry` `call` and `result`, behind `v`, `id`, `parent`, `at` and `kind`;
/// and, since 2026-12-12, for the header, whose fields were `system`, `tools`, `settings`, `wire`, `why` and `folder` before
/// the folders granted beside the first (`added`) were recorded.
/// A test cannot run that build, so this is its list, copied from its `declared_fields` sources, and a line of this build
/// is judged by it; the review ran the real build once on a session with a picture and got the same two refusals.
///
/// 2026-12-12: the assistant kind joins, with the fields it had before `speed` (`answer`, `request`, `usage`,
/// `verdict`); a line with a speed adds that one top-level field, which the build before refuses by name as it refuses a
/// picture, and a line with none is written as before.
const PREVIOUS_FIELDS: [(Kind, &[&str]); 4] = [
    (Kind::User, &["text", "origin"]),
    (Kind::Tool, &["call", "result"]),
    (Kind::Assistant, &["answer", "request", "usage", "verdict"]),
    (
        Kind::Header,
        &["system", "tools", "settings", "wire", "why", "folder"],
    ),
];

/// The fields of every line.
const COMMON_FIELDS: [&str; 5] = ["v", "id", "parent", "at", "kind"];

#[test]
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the kinds that hold a new field are named; every other kind holds none"
)]
fn every_line_of_this_build_is_read_by_the_previous_reader_or_refused_by_name_for_its_new_fields_alone()
 {
    let mut judged = (0_usize, 0_usize);
    for (entry, golden) in goldens() {
        let Some((_, declared)) = PREVIOUS_FIELDS
            .iter()
            .find(|(kind, _)| *kind == entry.kind())
        else {
            continue;
        };
        let line: serde_json::Value = serde_json::from_str(golden).unwrap();
        let unknown: Vec<&str> = line
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .filter(|field| !COMMON_FIELDS.contains(field) && !declared.contains(field))
            .collect();
        let added: Vec<&str> = match &entry.body {
            EntryBody::User(user) => user
                .image
                .is_some()
                .then_some("image")
                .into_iter()
                .collect(),
            EntryBody::Tool(tool) => {
                let mut fields = Vec::new();
                if !tool.result.images().is_empty() {
                    fields.push("images");
                }
                if tool.result.check().is_some() {
                    fields.push("check");
                }
                fields
            }
            EntryBody::Assistant(answer) => answer
                .speed
                .is_some()
                .then_some("speed")
                .into_iter()
                .collect(),
            // 2026-12-12: folders granted beside the work folder are the optional field `added`, which the previous
            // build refuses by name like the picture fields: the one new top-level field, and `folder` keeps its type.
            EntryBody::Header(header) => (!header.folder.added().is_empty())
                .then_some("added")
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        if added.is_empty() {
            assert!(
                unknown.is_empty(),
                "a line with none of the new fields is written as before, so the previous build reads it; its extra fields: {unknown:?} in {golden}"
            );
            judged.0 += 1;
        } else {
            assert_eq!(
                unknown, added,
                "a line with a new field adds that top-level field and no other, which the previous build refuses by name (unknown_field): {golden}"
            );
            judged.1 += 1;
        }
    }
    // RE-PIN(2026-12-12): the pictures and the speed were three judged lines; the header with folders beside the first is a
    // fourth: it adds the one field `added`, which the previous reader refuses by name. The tool line of a checked write
    // is a fifth: it adds the one field `check` (the golden `check` line: one more entry in the table, one more judged line).
    // Pre-edited with the golden, no red run of the old count; the golden itself was red while it held a placeholder.
    assert!(
        judged.0 > 0 && judged.1 == 5,
        "the goldens hold lines of both kinds, with and without a picture, a speed, a check or folders beside the first (the two pictures, the one speed, the one check and the one header): {judged:?}"
    );
}

#[test]
fn a_line_whose_images_cannot_be_what_it_says_is_malformed() {
    let tool_at = goldens()
        .iter()
        .position(|(entry, golden)| entry.kind() == Kind::Tool && golden.contains(r#""images""#))
        .unwrap();
    let user_at = goldens()
        .iter()
        .position(|(entry, golden)| entry.kind() == Kind::User && golden.contains(r#""image""#))
        .unwrap();
    let golden = |at: usize| goldens()[at].1;
    let emptied = {
        let line = golden(tool_at);
        let at = line.find(r#","images":"#).unwrap();
        format!(r#"{}"images":[]}}"#, &line[..=at])
    };
    let cases = [
        (
            emptied,
            "an empty `images` list says nothing and is refused",
        ),
        (
            golden(user_at).replace(r#""origin":"attachment""#, r#""origin":"typed""#),
            "an image on a typed user entry: only an attachment carries one",
        ),
        (
            golden(user_at).replace(r#""media":"image/png""#, r#""media":"image/webp""#),
            "a media type tongs does not send",
        ),
    ];
    for (line, why) in cases {
        let refused = read(&line);
        assert!(
            matches!(refused, Err(FormatError::Malformed { .. })),
            "{why}: {refused:?}"
        );
    }
    let results_without_output = golden(tool_at).replace(
        r#""result":{"output":{"text":"read red.png"}}"#,
        r#""result":"interrupted""#,
    );
    assert!(
        matches!(
            read(&results_without_output),
            Err(FormatError::Malformed { .. })
        ),
        "images on a result that is not an output are refused: no image comes from a call that did not return"
    );
}

/// 2026-12-12: the record of a check is a top-level field of the tool line, on the terms of `images`: an output holds it,
/// no other result does, and one written inside the result is damage, not an unknown field.
#[test]
fn a_check_belongs_to_an_output_at_the_top_level_and_nowhere_else() {
    let at = goldens()
        .iter()
        .position(|(entry, golden)| entry.kind() == Kind::Tool && golden.contains(r#""check""#))
        .unwrap();
    let golden = goldens()[at].1;
    let not_an_output = golden.replace(
        r#""result":{"output":{"text":"edited a.js (line 1)"}}"#,
        r#""result":"interrupted""#,
    );
    assert!(
        matches!(read(&not_an_output), Err(FormatError::Malformed { .. })),
        "a check on a result that is not an output is refused: no file was written by a call that did not return"
    );
    let nested = golden.replace(
        r#""result":{"output":{"text":"edited a.js (line 1)"}},"check":"#,
        r#""result":{"output":{"text":"edited a.js (line 1)","check":"#,
    );
    let nested = nested.replacen("}}", "}}}", 1);
    assert!(
        matches!(read(&nested), Err(FormatError::Malformed { .. })),
        "a `check` inside the result is malformed, not unknown_field: the check is the line's"
    );
    let unknown_inside = golden.replace(r#""open":2,"#, r#""open":2,"opened":2,"#);
    assert!(
        matches!(read(&unknown_inside), Err(FormatError::Malformed { .. })),
        "a field the record does not have is damage"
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
        (
            "folders beside no folder",
            header_with(r#""added":[{"path":"/d","access":"read_only"}]"#),
        ),
        (
            "a folder beside the folder that is an object, as the field no build wrote",
            header_with(r#""folder":{"start":"/w","added":[]}"#),
        ),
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

/// The review's F4 class: the rule that a folder is recorded on a session's first header only was the reader's alone, so
/// the writer wrote a later header with a folder and the same build refused the line when it read it back. Writer and
/// reader keep it through one rule (`entry_rule`): the writer refuses the entry with the words the reader refuses the
/// line with, and writes nothing; the first header, which has no parent, writes with its folder.
#[test]
fn the_writer_refuses_a_folder_on_a_later_header_by_the_rule_the_reader_refuses_it_by() {
    let header = |n: u128, parent: Option<u128>| {
        entry(
            n,
            parent,
            EntryBody::Header(HeaderEntry {
                system: String::new(),
                tools: None,
                settings: None,
                wire: WireProfile::default(),
                why: Why::Tools,
                folder: Folder::At(FolderPath::new("/work/a").unwrap()),
            }),
        )
    };
    let mut first = Vec::new();
    header(1, None)
        .write_line(&mut first)
        .expect("the first header records the folder: it writes");
    assert!(
        Entry::from_line(&first, 7).is_ok(),
        "and the reader reads what the writer wrote"
    );

    let later = header(9, Some(8));
    let mut out = Vec::new();
    let Err(FormatError::Unwritable { id: refused, rule }) = later.write_line(&mut out) else {
        panic!("a later header that holds a folder is refused by the writer, not written");
    };
    assert_eq!(refused, later.id, "the entry is named");
    assert!(
        out.is_empty(),
        "nothing was written for the refused entry: {out:?}"
    );
    // The line the writer would have written, as the reader's golden spells it: the reader refuses it with the same rule.
    let line = r#"{"v":1,"id":"00000000000000000000000000000009","parent":"00000000000000000000000000000008","at":1765000000000,"kind":"header","system":"","wire":{"version":1,"reasoning":"send"},"why":"tools","folder":"/work/a"}"#;
    match read(line) {
        Err(FormatError::Malformed { detail, .. }) => assert_eq!(
            detail, rule,
            "the reader's words are the writer's: one rule, written once"
        ),
        other => panic!("the reader refuses the same entry as a line, got {other:?}"),
    }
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
        FormatError::Unwritable {
            id: id(1),
            rule: "x",
        },
    ];
    for error in errors {
        assert!(
            named(&error.to_string()),
            "`{error}` has the shape <name>: <what> — <next step>"
        );
    }
}
