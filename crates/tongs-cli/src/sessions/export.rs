//! `tongs sessions export`: one session's path written out, as a Markdown document or as one JSON object. A pure
//! function of the entries ([`document`]): no store, no clock and no environment, so the same journal gives the same
//! bytes every time and a test hands in the entries it made. What a person reads is written, and the journal's
//! bookkeeping is not. An image is its format, its size and its hash, never its bytes: the bytes are not in the journal,
//! and a document is made to be read and handed on.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tongs_core::entry::{Entry, EntryBody, HeadName, Origin, ToolResult, Why, fence_of, note_said};
use tongs_core::ids::SessionId;
use tongs_core::image::{BlobHash, ImageMedia};
use tongs_core::units::{Bytes, UnixMillis};

use crate::args::ExportFormat;
use crate::civil::Date;

/// The tool each call on the path so far names, by call id: a `tool` entry carries its call's id and not its tool's
/// name, which the assistant entry that made the call carries. Only looked up by id, so its order never shows.
type Tools = HashMap<String, String>;

/// Session `session`'s path, from its root to its head `head`, as `format` writes it: a Markdown document, or one JSON
/// object with sorted keys. `folder` is the folder the journal records, `turns` the turns the tree counts on that path.
pub(crate) fn document(
    session: SessionId,
    head: &HeadName,
    folder: Option<&str>,
    turns: u32,
    entries: &[Arc<Entry>],
    format: ExportFormat,
) -> String {
    let mut out = String::new();
    match format {
        ExportFormat::Markdown => markdown(&mut out, session, head, folder, turns, entries),
        ExportFormat::Json => json_document(&mut out, session, head, folder, turns, entries),
    }
    out
}

/// The session as a Markdown document: a title, what the journal records, then one section a path entry, in order.
fn markdown(
    out: &mut String,
    session: SessionId,
    head: &HeadName,
    folder: Option<&str>,
    turns: u32,
    entries: &[Arc<Entry>],
) {
    // Writing to a `String` cannot fail.
    writeln!(out, "# Session {session}\n").ok();
    writeln!(out, "- head: {head}").ok();
    if let Some(folder) = folder {
        writeln!(out, "- folder: {folder}").ok();
    }
    writeln!(out, "- entries: {}", entries.len()).ok();
    writeln!(out, "- turns: {turns}\n").ok();
    let mut tools = Tools::new();
    for entry in entries {
        markdown_entry(out, entry, &mut tools);
    }
}

/// One path entry as Markdown. The kinds the journal keeps for itself write nothing: a header that is not a compaction,
/// a cut answer the next request carries, and every entry that hangs off a path entry or a head and never renders.
fn markdown_entry(out: &mut String, entry: &Entry, tools: &mut Tools) {
    match &entry.body {
        EntryBody::Header(header) => match &header.why {
            Why::Compaction(compaction) => {
                writeln!(out, "## Compaction summary\n\n{}\n", compaction.summary).ok();
            }
            Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => {}
        },
        EntryBody::User(user) => {
            writeln!(out, "## User\n\n{}\n", user.text).ok();
            if let Some(image) = &user.image {
                writeln!(
                    out,
                    "{}\n",
                    image_note(&image.sha256, image.media, image.bytes)
                )
                .ok();
            }
        }
        EntryBody::Assistant(answer) => {
            let answer = &answer.answer;
            writeln!(out, "## Assistant\n").ok();
            if !answer.reasoning.is_empty() {
                writeln!(
                    out,
                    "<details><summary>Reasoning</summary>\n\n{}\n\n</details>\n",
                    answer.reasoning
                )
                .ok();
            }
            if !answer.text.is_empty() {
                writeln!(out, "{}\n", answer.text).ok();
            }
            for call in &answer.calls {
                tools.insert(call.id.as_str().to_owned(), call.name.as_str().to_owned());
                writeln!(out, "### Tool call: {}\n", call.name).ok();
                fenced(out, "json", &call.arguments);
            }
        }
        EntryBody::Tool(tool) => markdown_tool_entry(out, tool, tools),
        EntryBody::Command(command) => {
            writeln!(
                out,
                "## Shell (!{})\n\n$ {}\n{}\n",
                command.command,
                command.command,
                command.ended.status()
            )
            .ok();
            if !command.output.is_empty() {
                fenced(out, "", &command.output);
            }
        }
        EntryBody::Note(note) => {
            let said = format!("Note ({}): {}", note.note, note_said(&note.text));
            writeln!(out, "{}\n", quoted(&said)).ok();
        }
        EntryBody::Hook(hook) => {
            let said = format!("Hook ({}, {}): {}", hook.event.name(), hook.hook, hook.text);
            writeln!(out, "{}\n", quoted(&said)).ok();
        }
        EntryBody::Cut(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Policy(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_) => {}
    }
}

/// Formats a `tool` entry as a Markdown section.
fn markdown_tool_entry(out: &mut String, tool: &tongs_core::entry::ToolEntry, tools: &Tools) {
    let tool_name = tools
        .get(tool.call.as_str())
        .map_or("unknown", String::as_str);
    writeln!(out, "### Tool result ({tool_name} / {})\n", tool.call).ok();
    match &tool.result {
        ToolResult::Output {
            text, exit, images, ..
        } => {
            if let Some(code) = exit {
                writeln!(out, "exit_code: {code}\n").ok();
            }
            if !text.is_empty() {
                fenced(out, "", text);
            }
            for image in images {
                writeln!(
                    out,
                    "{}\n",
                    image_note(&image.sha256, image.media, image.bytes)
                )
                .ok();
            }
        }
        ToolResult::Error { name, message } => {
            writeln!(out, "error `{name}`: {message}\n").ok();
        }
        ToolResult::Rejected { why } => match why {
            Some(why) => {
                writeln!(out, "rejected by the approval hook: {why}\n").ok();
            }
            None => {
                writeln!(out, "rejected by the approval hook\n").ok();
            }
        },
        ToolResult::Cancelled => {
            writeln!(
                out,
                "cancelled: the run's token fired while the call ran or before it started\n"
            )
            .ok();
        }
        ToolResult::NotRun => {
            writeln!(
                out,
                "not run: a later call of a turn that stopped, or a call a repair found no `started` mark for\n"
            )
            .ok();
        }
        ToolResult::Interrupted => {
            writeln!(
                out,
                "interrupted: a repair found its `started` mark and no result, so it started and its effect is unknown\n"
            )
            .ok();
        }
    }
}

/// `text` in a fence with `language`, long enough that no line of the text can close it ([`fence_of`]).
fn fenced(out: &mut String, language: &str, text: &str) {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let fence = fence_of(body);
    // Writing to a `String` cannot fail.
    writeln!(out, "{fence}{language}\n{body}\n{fence}\n").ok();
}

/// `text` as a Markdown quotation: `> ` before each of its lines.
fn quoted(text: &str) -> String {
    text.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// An image as a Markdown document names it: its format, its size and the hash of its bytes.
fn image_note(sha256: &BlobHash, media: ImageMedia, bytes: Bytes) -> String {
    format!(
        "_(image attached: {}, {} B, sha256 {sha256})_",
        media.mime(),
        bytes.get()
    )
}

/// The session as one JSON object with sorted keys: the entries in order, each with its id, its time in UTC, its kind
/// and what it holds.
fn json_document(
    out: &mut String,
    session: SessionId,
    head: &HeadName,
    folder: Option<&str>,
    turns: u32,
    entries: &[Arc<Entry>],
) {
    let mut tools = Tools::new();
    let value = json!({
        "session": session.to_string(),
        "head": head.as_str(),
        "folder": folder,
        "turns": turns,
        "entries": entries
            .iter()
            .map(|entry| json_entry(entry, &mut tools))
            .collect::<Vec<_>>(),
    });
    // A `Value` writes itself in the pretty form, as `to_string_pretty` would, and nothing can fail.
    writeln!(out, "{value:#}").ok();
}

/// One path entry as a JSON object: `id`, `at`, `kind`, then what the kind holds. An image is its hash and its size,
/// and a call's arguments are the string the server sent, never parsed and written again.
fn json_entry(entry: &Entry, tools: &mut Tools) -> Value {
    let mut object = Map::new();
    object.insert("id".to_owned(), json!(entry.id.to_string()));
    object.insert("at".to_owned(), json!(utc(entry.at)));
    object.insert("kind".to_owned(), json!(entry.body.kind().as_str()));
    match &entry.body {
        EntryBody::Header(header) => {
            let why = match &header.why {
                Why::Compaction(compaction) => {
                    object.insert("summary".to_owned(), json!(compaction.summary));
                    "compaction"
                }
                Why::Start => "start",
                Why::Tools => "tools",
                Why::System => "system",
                Why::Settings => "settings",
                Why::Wire => "wire",
            };
            object.insert("why".to_owned(), json!(why));
        }
        EntryBody::User(user) => {
            object.insert("text".to_owned(), json!(user.text));
            let origin = match user.origin {
                Origin::Typed => "typed",
                Origin::Attachment => "attachment",
                Origin::Note => "note",
            };
            object.insert("origin".to_owned(), json!(origin));
            let images: Vec<Value> = user
                .image
                .iter()
                .map(|image| image_json(&image.sha256, image.media, image.bytes))
                .collect();
            if !images.is_empty() {
                object.insert("images".to_owned(), Value::Array(images));
            }
        }
        EntryBody::Assistant(answer) => {
            let answer = &answer.answer;
            object.insert("text".to_owned(), json!(answer.text));
            if !answer.reasoning.is_empty() {
                object.insert("reasoning".to_owned(), json!(answer.reasoning));
            }
            let calls: Vec<Value> = answer
                .calls
                .iter()
                .map(|call| {
                    tools.insert(call.id.as_str().to_owned(), call.name.as_str().to_owned());
                    json!({
                        "id": call.id.as_str(),
                        "name": call.name.as_str(),
                        "arguments": call.arguments,
                    })
                })
                .collect();
            if !calls.is_empty() {
                object.insert("calls".to_owned(), Value::Array(calls));
            }
        }
        EntryBody::Tool(tool) => json_tool_entry(&mut object, tool, tools),
        EntryBody::Command(command) => {
            object.insert("command".to_owned(), json!(command.command));
            object.insert("status".to_owned(), json!(command.ended.status()));
            object.insert("output".to_owned(), json!(command.output));
        }
        EntryBody::Note(note) => {
            object.insert("note".to_owned(), json!(note.note.as_str()));
            object.insert("text".to_owned(), json!(note_said(&note.text)));
        }
        EntryBody::Hook(hook) => {
            object.insert("hook_event".to_owned(), json!(hook.event.name()));
            object.insert("hook".to_owned(), json!(hook.hook));
            if let Some(tool) = &hook.tool {
                object.insert("tool".to_owned(), json!(tool.as_str()));
            }
            object.insert("text".to_owned(), json!(hook.text));
        }
        EntryBody::Cut(cut) => {
            object.insert("text".to_owned(), json!(cut.answer.text));
            object.insert("reasoning".to_owned(), json!(cut.answer.reasoning));
            object.insert("calls".to_owned(), json!(cut.calls));
        }
        EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Policy(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_) => {}
    }
    Value::Object(object)
}

/// Populates the JSON fields for a `tool` entry.
fn json_tool_entry(
    object: &mut Map<String, Value>,
    tool: &tongs_core::entry::ToolEntry,
    tools: &Tools,
) {
    object.insert("call".to_owned(), json!(tool.call.as_str()));
    object.insert(
        "tool".to_owned(),
        json!(tools.get(tool.call.as_str()).map(String::as_str)),
    );
    match &tool.result {
        ToolResult::Output {
            text, exit, images, ..
        } => {
            object.insert("result".to_owned(), json!("output"));
            object.insert("text".to_owned(), json!(text));
            if exit.is_some() {
                object.insert("exit".to_owned(), json!(exit));
            }
            let images: Vec<Value> = images
                .iter()
                .map(|image| image_json(&image.sha256, image.media, image.bytes))
                .collect();
            if !images.is_empty() {
                object.insert("images".to_owned(), Value::Array(images));
            }
        }
        ToolResult::Error { name, message } => {
            object.insert("result".to_owned(), json!("error"));
            object.insert("error".to_owned(), json!(name.as_str()));
            object.insert("message".to_owned(), json!(message));
        }
        ToolResult::Rejected { why } => {
            object.insert("result".to_owned(), json!("rejected"));
            if why.is_some() {
                object.insert("why".to_owned(), json!(why));
            }
        }
        ToolResult::Cancelled => {
            object.insert("result".to_owned(), json!("cancelled"));
        }
        ToolResult::NotRun => {
            object.insert("result".to_owned(), json!("not_run"));
        }
        ToolResult::Interrupted => {
            object.insert("result".to_owned(), json!("interrupted"));
        }
    }
}

/// An image as a JSON document names it: never its bytes.
fn image_json(sha256: &BlobHash, media: ImageMedia, bytes: Bytes) -> Value {
    json!({
        "sha256": sha256.to_string(),
        "media": media.mime(),
        "bytes": bytes.get(),
    })
}

/// `YYYY-MM-DDTHH:MM:SSZ`: the civil time in UTC to the second (the journal's millisecond is more than a document
/// needs).
fn utc(at: UnixMillis) -> String {
    let millis = at.get();
    let second = millis / 1000 % 86_400;
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        Date::of_unix_millis(millis),
        second / 3600,
        second / 60 % 60,
        second % 60
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::Value;
    use tongs_core::engine::CallId;
    use tongs_core::entry::{
        CommandEnd, CommandEntry, Compaction, Entry, EntryBody, Folder, HeadName, HeaderEntry,
        NoteEntry, NoteKind, Origin, ToolEntry, ToolResult, UserEntry, Why,
    };
    use tongs_core::ids::{EntryId, SessionId};
    use tongs_core::outcome::{Reused, Usage};
    use tongs_core::units::UnixMillis;
    use tongs_core::wire::WireProfile;

    use super::document;
    use crate::args::ExportFormat;

    fn entry(n: u64, body: EntryBody) -> Arc<Entry> {
        Arc::new(Entry {
            id: EntryId::from_bytes(u128::from(n).to_be_bytes()),
            parent: None,
            at: UnixMillis::new(1_000),
            body,
        })
    }

    fn header(why: Why) -> EntryBody {
        EntryBody::Header(HeaderEntry {
            system: String::new(),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why,
            folder: Folder::Unrecorded,
        })
    }

    /// A path of a header, a user message, a tool result, a note and a command: every kind a document writes.
    fn path() -> Vec<Arc<Entry>> {
        vec![
            entry(1, header(Why::Start)),
            entry(
                2,
                EntryBody::User(UserEntry {
                    text: "what is in src?".to_owned(),
                    origin: Origin::Typed,
                    image: None,
                }),
            ),
            entry(
                3,
                EntryBody::Tool(ToolEntry {
                    call: CallId::new("call_1"),
                    result: ToolResult::Output {
                        text: "main.rs".to_owned(),
                        exit: Some(0),
                        images: Vec::new(),
                        check: None,
                    },
                }),
            ),
            entry(
                4,
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Place,
                    "Context from tongs, not from the user: the folder is /work",
                )),
            ),
            entry(
                5,
                EntryBody::Command(CommandEntry {
                    command: "ls".to_owned(),
                    ended: CommandEnd::Exited { code: 0 },
                    output: "main.rs\n".to_owned(),
                }),
            ),
        ]
    }

    #[test]
    fn markdown_writes_a_section_a_path_entry_and_nothing_of_a_starting_header() {
        let text = document(
            SessionId::from_bytes([0; 16]),
            &HeadName::main(),
            Some("/work"),
            1,
            &path(),
            ExportFormat::Markdown,
        );
        assert!(
            text.starts_with(
                "# Session 00000000000000000000000000000000\n\n- head: main\n- folder: /work\n- entries: 5\n- turns: 1\n"
            ),
            "the title and what the journal records come first:\n{text}"
        );
        assert!(
            text.contains("## User\n\nwhat is in src?\n"),
            "a user entry is its words under a heading: {text}"
        );
        assert!(
            text.contains(
                "### Tool result (unknown / call_1)\n\nexit_code: 0\n\n```\nmain.rs\n```\n"
            ),
            "a tool result names its call and its output is fenced: {text}"
        );
        assert!(
            text.contains("> Note (place): the folder is /work\n"),
            "a note is a quotation without the words every note starts with: {text}"
        );
        assert!(
            text.contains("## Shell (!ls)\n\n$ ls\nexit_code: 0\n\n```\nmain.rs\n```\n"),
            "a command is the person's, with how it ended and its output: {text}"
        );
        assert!(
            !text.contains("## Compaction"),
            "a header that starts the session writes nothing: {text}"
        );
    }

    #[test]
    fn json_is_one_sorted_object_with_the_entries_in_order() {
        let text = document(
            SessionId::from_bytes([0; 16]),
            &HeadName::main(),
            None,
            1,
            &path(),
            ExportFormat::Json,
        );
        let read: Value = text
            .parse()
            .unwrap_or_else(|error| panic!("the document is one JSON object ({error}): {text}"));
        let Value::Object(object) = &read else {
            panic!("the document is one JSON object: {text}")
        };
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            ["entries", "folder", "head", "session", "turns"],
            "sorted keys"
        );
        assert_eq!(
            read["folder"],
            Value::Null,
            "no folder recorded is null: {text}"
        );
        let Some(entries) = read["entries"].as_array() else {
            panic!("the entries are an array: {text}")
        };
        let kinds: Vec<&str> = entries.iter().filter_map(|e| e["kind"].as_str()).collect();
        assert_eq!(
            kinds,
            ["header", "user", "tool", "note", "command"],
            "every path entry, in order"
        );
        assert_eq!(entries[2]["at"], "1970-01-01T00:00:01Z", "the time in UTC");
        assert_eq!(entries[2]["exit"], 0, "the exit status: {text}");
        assert!(
            text.ends_with("}\n"),
            "one object, ended by a newline: {text}"
        );
    }

    #[test]
    fn a_compaction_header_is_its_summary() {
        let text = document(
            SessionId::from_bytes([0; 16]),
            &HeadName::main(),
            None,
            0,
            &[entry(
                1,
                header(Why::Compaction(Compaction {
                    summary: "earlier, the model read main.rs".to_owned(),
                    tail_start: EntryId::from_bytes([0; 16]),
                    instruction: "summarize".to_owned(),
                    usage: Usage {
                        reused: Reused::NotReported,
                        completion: None,
                    },
                })),
            )],
            ExportFormat::Markdown,
        );
        assert!(
            text.contains("## Compaction summary\n\nearlier, the model read main.rs\n"),
            "a compaction header is its summary: {text}"
        );
    }
}
