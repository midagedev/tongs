use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tongs_core::engine::Answer;
use tongs_core::entry::{
    AssistantEntry, CommandEntry, Compaction, Entry, EntryBody, HeadName, HeaderEntry, HookEntry,
    Origin, ToolEntry, UserEntry, Why, note_said,
};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::outcome::{Reused, Usage};

use super::{NoSteps, Tools, image_json, json_tool_entry, utc};

pub(crate) const SCHEMA_VERSION: &str = "ATIF-v1.8";
const AGENT_NAME: &str = "tongs";
const AGENT_VERSION: &str = env!("CARGO_PKG_VERSION");

type Object = Map<String, Value>;

#[derive(Default)]
struct Trajectory {
    steps: Vec<Object>,
    step_of_entry: HashMap<EntryId, usize>,
    step_of_call: HashMap<String, usize>,
    tool_definitions: Option<Value>,
    tool_definitions_text: Option<String>,
    model: Option<String>,
    totals: Totals,
    compactions: Totals,
}

#[derive(Default)]
struct Totals {
    prompt: Option<u64>,
    completion: Option<u64>,
    cached: Option<u64>,
}

pub(super) fn document(
    out: &mut String,
    session: SessionId,
    head: &HeadName,
    folder: Option<&str>,
    turns: u32,
    entries: &[Arc<Entry>],
) -> Result<(), NoSteps> {
    let mut trajectory = Trajectory::default();
    for at in 0..entries.len() {
        trajectory.take(entries, at);
    }
    if trajectory.steps.is_empty() {
        return Err(NoSteps);
    }
    let mut agent = Object::new();
    agent.insert("name".to_owned(), json!(AGENT_NAME));
    agent.insert("version".to_owned(), json!(AGENT_VERSION));
    put(
        &mut agent,
        "model_name",
        trajectory.model.map(Value::String),
    );
    put(&mut agent, "tool_definitions", trajectory.tool_definitions);
    put(
        &mut agent,
        "extra",
        trajectory
            .tool_definitions_text
            .map(|text| json!({"tool_definitions_text": text})),
    );
    let mut final_metrics = Object::new();
    let Totals {
        prompt,
        completion,
        cached,
    } = trajectory.totals;
    let compactions = trajectory.compactions.metrics();
    if !compactions.is_empty() {
        final_metrics.insert("extra".to_owned(), json!({"compaction": compactions}));
    }
    put(
        &mut final_metrics,
        "total_prompt_tokens",
        prompt.map(Value::from),
    );
    put(
        &mut final_metrics,
        "total_completion_tokens",
        completion.map(Value::from),
    );
    put(
        &mut final_metrics,
        "total_cached_tokens",
        cached.map(Value::from),
    );
    final_metrics.insert("total_steps".to_owned(), json!(trajectory.steps.len()));
    let value = json!({
        "schema_version": SCHEMA_VERSION,
        "session_id": session.to_string(),
        "agent": agent,
        "steps": trajectory.steps,
        "final_metrics": final_metrics,
        "extra": {
            "head": head.as_str(),
            "folder": folder,
            "turns": turns,
        },
    });
    // WHY: a `Value` writes itself in the pretty form, as `to_string_pretty` would, and nothing can fail.
    writeln!(out, "{value:#}").ok();
    Ok(())
}

fn put(object: &mut Object, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), value);
    }
}

fn put_extra(step: &mut Object, extra: Object) {
    if !extra.is_empty() {
        step.insert("extra".to_owned(), Value::Object(extra));
    }
}

fn add(total: &mut Option<u64>, tokens: u64) {
    *total = Some(total.unwrap_or(0).saturating_add(tokens));
}

impl Totals {
    fn count(&mut self, usage: Usage) {
        if let Some(prompt) = usage.reused.prompt() {
            add(&mut self.prompt, prompt.get());
        }
        if let Reused::Reported { cached, .. } = usage.reused {
            add(&mut self.cached, cached.get());
        }
        if let Some(completion) = usage.completion {
            add(&mut self.completion, completion.get());
        }
    }

    fn metrics(&self) -> Object {
        let mut metrics = Object::new();
        put(&mut metrics, "prompt_tokens", self.prompt.map(Value::from));
        put(&mut metrics, "cached_tokens", self.cached.map(Value::from));
        put(
            &mut metrics,
            "completion_tokens",
            self.completion.map(Value::from),
        );
        metrics
    }
}

fn usage_json(usage: Usage) -> Object {
    let mut counted = Totals::default();
    counted.count(usage);
    counted.metrics()
}

fn tool_call(call: &tongs_core::engine::Call) -> Value {
    let mut object = Object::new();
    object.insert("tool_call_id".to_owned(), json!(call.id.as_str()));
    object.insert("function_name".to_owned(), json!(call.name.as_str()));
    let arguments = match serde_json::from_str::<Value>(&call.arguments) {
        Ok(Value::Object(arguments)) => arguments,
        Ok(
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_),
        )
        | Err(_) => {
            // WHY: ATIF takes an object alone, so arguments that are not one are kept as the text the model wrote.
            object.insert(
                "extra".to_owned(),
                json!({"arguments_text": call.arguments}),
            );
            Object::new()
        }
    };
    object.insert("arguments".to_owned(), Value::Object(arguments));
    Value::Object(object)
}

fn observed(tool: &ToolEntry) -> Object {
    let mut held = Object::new();
    json_tool_entry(&mut held, tool, &Tools::new());
    held.remove("call");
    held.remove("tool");
    let content = ["text", "message", "why"]
        .into_iter()
        .find_map(|key| held.remove(key));
    let mut result = Object::new();
    put(&mut result, "content", content);
    put_extra(&mut result, held);
    result
}

impl Trajectory {
    fn open(&self, entry: &Entry, source: &str, message: &str) -> Object {
        let mut step = Object::new();
        step.insert(
            "step_id".to_owned(),
            json!(self.steps.len().saturating_add(1)),
        );
        step.insert("timestamp".to_owned(), json!(utc(entry.at)));
        step.insert("source".to_owned(), json!(source));
        step.insert("message".to_owned(), json!(message));
        step
    }

    fn close(&mut self, entry: &Entry, step: Object) {
        self.step_of_entry.insert(entry.id, self.steps.len());
        self.steps.push(step);
    }

    fn take(&mut self, path: &[Arc<Entry>], at: usize) {
        let Some(entry) = path.get(at) else {
            return;
        };
        match &entry.body {
            EntryBody::Header(header) => self.header(path, at, entry, header),
            EntryBody::User(user) => self.user(entry, user),
            EntryBody::Assistant(assistant) => self.assistant(entry, assistant),
            EntryBody::Tool(tool) => self.tool(entry, tool),
            EntryBody::Command(command) => self.command(entry, command),
            EntryBody::Cut(cut) => {
                let mut step = self.agent(entry, &cut.answer);
                put_extra(&mut step, {
                    let mut extra = Object::new();
                    extra.insert("kind".to_owned(), json!("cut"));
                    extra.insert("calls_dropped".to_owned(), json!(cut.calls));
                    extra
                });
                self.close(entry, step);
            }
            EntryBody::Note(note) => {
                let mut step = self.open(entry, "system", note_said(&note.text));
                step.insert(
                    "extra".to_owned(),
                    json!({"kind": "note", "note": note.note.as_str()}),
                );
                self.close(entry, step);
            }
            EntryBody::Hook(hook) => self.hook(entry, hook),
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
    }

    fn header(&mut self, path: &[Arc<Entry>], at: usize, entry: &Entry, header: &HeaderEntry) {
        let tools = header
            .tools
            .as_ref()
            .map(tongs_core::wire::ToolSpecs::as_json);
        let definitions = tools.and_then(|text| {
            serde_json::from_str::<Vec<Value>>(text)
                .ok()
                .filter(|list| list.iter().all(Value::is_object))
        });
        // WHY: ATIF takes a list of objects alone, so tools that are not one are kept as text and none is dropped unseen.
        self.tool_definitions_text = match definitions {
            Some(_) => None,
            None => tools.map(str::to_owned),
        };
        self.tool_definitions = definitions.map(Value::Array);
        let why = match &header.why {
            Why::Compaction(compaction) => {
                return self.compaction(path, at, entry, compaction);
            }
            Why::Start => "start",
            Why::System => "system",
            Why::Tools | Why::Settings | Why::Wire => return,
        };
        let mut step = self.open(entry, "system", &header.system);
        step.insert("extra".to_owned(), json!({"kind": "header", "why": why}));
        self.close(entry, step);
    }

    fn kept(&self, path: &[Arc<Entry>], at: usize, compaction: &Compaction) -> Option<Object> {
        let tail = path
            .get(..at)?
            .iter()
            .position(|entry| entry.id == compaction.tail_start)?;
        let step_of = |entry: &Arc<Entry>| {
            self.step_of_entry
                .get(&entry.id)
                .map(|step| step.saturating_add(1))
        };
        let mut kept = Object::new();
        put(
            &mut kept,
            "kept_from_step",
            path.get(tail).and_then(step_of).map(Value::from),
        );
        let mut opening: Vec<usize> = tongs_core::compaction::opening(path, tail)
            .and_then(|range| path.get(range))
            .unwrap_or_default()
            .iter()
            .filter_map(step_of)
            .collect();
        opening.dedup();
        if !opening.is_empty() {
            kept.insert("kept_opening_steps".to_owned(), json!(opening));
        }
        Some(kept)
    }

    fn compaction(
        &mut self,
        path: &[Arc<Entry>],
        at: usize,
        entry: &Entry,
        compaction: &Compaction,
    ) {
        let mut step = self.open(entry, "system", "Context compaction performed");
        step.insert(
            "observation".to_owned(),
            json!({"results": [{"content": compaction.summary}]}),
        );
        let mut extra = Object::new();
        extra.insert("kind".to_owned(), json!("header"));
        extra.insert("why".to_owned(), json!("compaction"));
        extra.insert(
            "context_management".to_owned(),
            json!({"type": "compaction", "boundary": "truncate"}),
        );
        extra.extend(self.kept(path, at, compaction).unwrap_or_default());
        self.compactions.count(compaction.usage);
        let usage = usage_json(compaction.usage);
        if !usage.is_empty() {
            extra.insert("usage".to_owned(), Value::Object(usage));
        }
        put_extra(&mut step, extra);
        self.close(entry, step);
    }

    fn user(&mut self, entry: &Entry, user: &UserEntry) {
        let mut step = self.open(entry, "user", &user.text);
        let mut extra = Object::new();
        match user.origin {
            Origin::Typed => {}
            Origin::Attachment => {
                extra.insert("origin".to_owned(), json!("attachment"));
            }
            Origin::Note => {
                extra.insert("origin".to_owned(), json!("note"));
            }
        }
        if let Some(image) = &user.image {
            extra.insert(
                "images".to_owned(),
                json!([image_json(&image.sha256, image.media, image.bytes)]),
            );
        }
        put_extra(&mut step, extra);
        self.close(entry, step);
    }

    fn agent(&self, entry: &Entry, answer: &Answer) -> Object {
        let mut step = self.open(entry, "agent", &answer.text);
        if !answer.reasoning.is_empty() {
            step.insert("reasoning_content".to_owned(), json!(answer.reasoning));
        }
        step.insert("llm_call_count".to_owned(), json!(1));
        step
    }

    fn assistant(&mut self, entry: &Entry, assistant: &AssistantEntry) {
        let answer = &assistant.answer;
        let mut step = self.agent(entry, answer);
        let model = assistant
            .model
            .as_ref()
            .unwrap_or(&assistant.request.engine.served_model)
            .as_str();
        step.insert("model_name".to_owned(), json!(model));
        self.model = Some(model.to_owned());
        if !answer.calls.is_empty() {
            let at = self.steps.len();
            for call in &answer.calls {
                self.step_of_call.insert(call.id.as_str().to_owned(), at);
            }
            step.insert(
                "tool_calls".to_owned(),
                Value::Array(answer.calls.iter().map(tool_call).collect()),
            );
        }
        self.totals.count(assistant.usage);
        let metrics = usage_json(assistant.usage);
        if !metrics.is_empty() {
            step.insert("metrics".to_owned(), Value::Object(metrics));
        }
        let mut extra = Object::new();
        put(
            &mut extra,
            "finish",
            answer.finish.as_deref().map(Value::from),
        );
        let sent = assistant.request.fields.extra_fields();
        put(
            &mut extra,
            "extra_body",
            (!sent.is_empty()).then(|| json!(sent)),
        );
        put_extra(&mut step, extra);
        self.close(entry, step);
    }

    fn tool(&mut self, entry: &Entry, tool: &ToolEntry) {
        let mut result = observed(tool);
        let call = tool.call.as_str();
        let asked = self
            .step_of_call
            .get(call)
            .and_then(|at| self.steps.get_mut(*at).map(|step| (*at, step)));
        if let Some((at, step)) = asked {
            result.insert("source_call_id".to_owned(), json!(call));
            let observation = step
                .entry("observation".to_owned())
                .or_insert_with(|| json!({"results": []}));
            if let Some(results) = observation.get_mut("results").and_then(Value::as_array_mut) {
                results.push(Value::Object(result));
            }
            self.step_of_entry.insert(entry.id, at);
            return;
        }
        // WHY: ATIF lets a result name a call of its own step alone, so a result with no call on the path stands alone.
        let mut step = self.open(entry, "system", "");
        step.insert(
            "observation".to_owned(),
            json!({"results": [Value::Object(result)]}),
        );
        step.insert("extra".to_owned(), json!({"kind": "tool", "call": call}));
        self.close(entry, step);
    }

    fn command(&mut self, entry: &Entry, command: &CommandEntry) {
        let mut step = self.open(entry, "user", &format!("!{}", command.command));
        step.insert(
            "observation".to_owned(),
            json!({"results": [{
                "content": command.output,
                "extra": {"status": command.ended.status()},
            }]}),
        );
        step.insert("extra".to_owned(), json!({"kind": "command"}));
        self.close(entry, step);
    }

    fn hook(&mut self, entry: &Entry, hook: &HookEntry) {
        let mut step = self.open(entry, "system", &hook.text);
        let mut extra = Object::new();
        extra.insert("kind".to_owned(), json!("hook"));
        extra.insert("hook_event".to_owned(), json!(hook.event.name()));
        extra.insert("hook".to_owned(), json!(hook.hook));
        put(
            &mut extra,
            "tool",
            hook.tool.as_ref().map(|tool| json!(tool.as_str())),
        );
        put_extra(&mut step, extra);
        self.close(entry, step);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::{Value, json};
    use tongs_core::digest::PrefixDigest;
    use tongs_core::engine::{Answer, Call, CallId, EngineId, ModelName, ToolName};
    use tongs_core::entry::{
        AssistantEntry, CommandEnd, CommandEntry, Compaction, CutEntry, Entry, EntryBody,
        ErrorName, Folder, HeadName, HeaderEntry, HookEntry, NoteEntry, NoteKind, Origin, Sent,
        ToolEntry, ToolResult, UserEntry, Why,
    };
    use tongs_core::hooks::{HookEvent, HookOrigin};
    use tongs_core::ids::{EntryId, SessionId};
    use tongs_core::image::{BlobHash, ImageMedia, ImageRef, ToolImage};
    use tongs_core::outcome::{Reused, Usage, Verdict};
    use tongs_core::units::{Bytes, Tokens, UnixMillis};
    use tongs_core::wire::{RequestFields, ToolSpecs, WireProfile};

    use super::SCHEMA_VERSION;
    use crate::args::ExportFormat;
    use crate::sessions::export::{NoSteps, document};

    const TOOLS: &str =
        r#"[{"type":"function","function":{"name":"read","parameters":{"type":"object"}}}]"#;

    fn id(n: u64) -> EntryId {
        EntryId::from_bytes(u128::from(n).to_be_bytes())
    }

    fn entry(n: u64, body: EntryBody) -> Arc<Entry> {
        Arc::new(Entry {
            id: id(n),
            parent: None,
            at: UnixMillis::new(n * 1_000),
            body,
        })
    }

    fn header(system: &str, why: Why) -> EntryBody {
        EntryBody::Header(HeaderEntry {
            system: system.to_owned(),
            tools: Some(ToolSpecs::from_json(TOOLS).unwrap()),
            settings: None,
            wire: WireProfile::default(),
            why,
            folder: Folder::Unrecorded,
        })
    }

    fn user(text: &str) -> EntryBody {
        EntryBody::User(UserEntry {
            text: text.to_owned(),
            origin: Origin::Typed,
            image: None,
        })
    }

    fn answer(text: &str, reasoning: &str, calls: &[(&str, &str)], usage: Usage) -> EntryBody {
        EntryBody::Assistant(AssistantEntry {
            answer: Answer {
                text: text.to_owned(),
                reasoning: reasoning.to_owned(),
                calls: calls
                    .iter()
                    .map(|(id, arguments)| Call {
                        id: CallId::new(*id),
                        name: ToolName::new("read"),
                        arguments: (*arguments).to_owned(),
                    })
                    .collect(),
                finish: Some("stop".to_owned()),
            },
            request: Sent {
                digest: PrefixDigest::from_bytes([7; 32]),
                messages: 2,
                engine: EngineId {
                    backend: "fake".to_owned(),
                    served_model: ModelName::new("served"),
                    fingerprint: "unknown".to_owned(),
                },
                fields: RequestFields::model(ModelName::new("served")),
            },
            usage,
            speed: None,
            verdict: Verdict::NoFloor,
            model: None,
        })
    }

    fn output(call: &str, text: &str) -> EntryBody {
        EntryBody::Tool(ToolEntry {
            call: CallId::new(call),
            result: ToolResult::Output {
                text: text.to_owned(),
                exit: Some(0),
                images: Vec::new(),
                check: None,
            },
        })
    }

    fn counted(prompt: u64, cached: u64, completion: u64) -> Usage {
        Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(prompt),
                cached: Tokens::new(cached),
            },
            completion: Some(Tokens::new(completion)),
        }
    }

    const SILENT: Usage = Usage {
        reused: Reused::NotReported,
        completion: None,
    };

    fn trajectory(entries: &[Arc<Entry>]) -> Value {
        let text = document(
            SessionId::from_bytes([0; 16]),
            &HeadName::main(),
            Some("/work"),
            2,
            entries,
            ExportFormat::Atif,
        )
        .unwrap();
        assert!(
            text.ends_with("}\n"),
            "one object, ended by a newline: {text}"
        );
        text.parse()
            .unwrap_or_else(|error| panic!("the document is one JSON object ({error}): {text}"))
    }

    fn session() -> Vec<Arc<Entry>> {
        vec![
            entry(1, header("be brief", Why::Start)),
            entry(2, user("what is in a.txt and b.txt?")),
            entry(
                3,
                answer(
                    "",
                    "two reads",
                    &[("c1", r#"{"path":"a.txt"}"#), ("c2", "not json")],
                    counted(100, 0, 7),
                ),
            ),
            entry(4, output("c1", "alpha")),
            entry(
                5,
                EntryBody::Tool(ToolEntry {
                    call: CallId::new("c2"),
                    result: ToolResult::NotRun,
                }),
            ),
            entry(
                6,
                answer("alpha, and b was not read", "", &[], counted(130, 100, 9)),
            ),
        ]
    }

    #[test]
    fn the_root_names_the_schema_the_session_and_the_agent_with_its_tools() {
        let read = trajectory(&session());
        assert_eq!(SCHEMA_VERSION, "ATIF-v1.8");
        assert_eq!(read["schema_version"], SCHEMA_VERSION);
        assert_eq!(read["session_id"], "00000000000000000000000000000000");
        assert_eq!(read["agent"]["name"], "tongs");
        assert_eq!(read["agent"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(read["agent"]["model_name"], "served");
        assert_eq!(
            read["agent"]["tool_definitions"],
            TOOLS.parse::<Value>().unwrap(),
            "the header's tools, as they were sent"
        );
        assert_eq!(
            read["extra"],
            json!({"head": "main", "folder": "/work", "turns": 2})
        );
        let keys: Vec<&str> = read
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "agent",
                "extra",
                "final_metrics",
                "schema_version",
                "session_id",
                "steps"
            ],
            "no key the schema does not have: it forbids the others"
        );
    }

    #[test]
    fn steps_are_numbered_from_one_in_path_order_with_their_source_and_time() {
        let read = trajectory(&session());
        let steps = read["steps"].as_array().unwrap();
        let ids: Vec<u64> = steps.iter().filter_map(|s| s["step_id"].as_u64()).collect();
        assert_eq!(
            ids,
            [1, 2, 3, 4],
            "a tool result is part of its call's step"
        );
        let sources: Vec<&str> = steps.iter().filter_map(|s| s["source"].as_str()).collect();
        assert_eq!(sources, ["system", "user", "agent", "agent"]);
        assert_eq!(steps[0]["message"], "be brief");
        assert_eq!(steps[1]["message"], "what is in a.txt and b.txt?");
        assert_eq!(steps[2]["timestamp"], "1970-01-01T00:00:03Z");
        for step in &steps[..2] {
            for key in ["model_name", "reasoning_content", "tool_calls", "metrics"] {
                assert!(
                    step.get(key).is_none(),
                    "`{key}` is for an agent step alone: {step}"
                );
            }
        }
    }

    #[test]
    fn a_call_and_its_result_are_one_step_paired_by_the_call_id() {
        let read = trajectory(&session());
        let step = &read["steps"][2];
        assert_eq!(
            step["message"], "",
            "a turn of calls alone has an empty message"
        );
        assert_eq!(step["reasoning_content"], "two reads");
        assert_eq!(step["model_name"], "served");
        assert_eq!(step["llm_call_count"], 1);
        assert_eq!(
            step["tool_calls"],
            json!([
                {"tool_call_id": "c1", "function_name": "read", "arguments": {"path": "a.txt"}},
                {
                    "tool_call_id": "c2",
                    "function_name": "read",
                    "arguments": {},
                    "extra": {"arguments_text": "not json"},
                },
            ]),
            "arguments are an object, and text that is not one is kept beside an empty one"
        );
        assert_eq!(
            step["observation"],
            json!({"results": [
                {"source_call_id": "c1", "content": "alpha", "extra": {"result": "output", "exit": 0}},
                {"source_call_id": "c2", "extra": {"result": "not_run"}},
            ]}),
            "each result names a call of its own step"
        );
        assert!(
            read["steps"][3].get("tool_calls").is_none()
                && read["steps"][3].get("observation").is_none(),
            "an answer in words has neither"
        );
    }

    #[test]
    fn metrics_are_the_counts_the_server_reported_and_the_totals_their_sums() {
        let read = trajectory(&session());
        assert_eq!(
            read["steps"][2]["metrics"],
            json!({"prompt_tokens": 100, "cached_tokens": 0, "completion_tokens": 7})
        );
        assert_eq!(
            read["steps"][3]["metrics"],
            json!({"prompt_tokens": 130, "cached_tokens": 100, "completion_tokens": 9})
        );
        assert_eq!(
            read["final_metrics"],
            json!({
                "total_prompt_tokens": 230,
                "total_cached_tokens": 100,
                "total_completion_tokens": 16,
                "total_steps": 4,
            })
        );
    }

    #[test]
    fn counts_no_server_reported_are_left_out_not_written_as_zero() {
        let read = trajectory(&[
            entry(1, header("", Why::Start)),
            entry(2, user("hello")),
            entry(3, answer("hi", "", &[], SILENT)),
        ]);
        assert!(read["steps"][2].get("metrics").is_none(), "{read}");
        assert_eq!(read["final_metrics"], json!({"total_steps": 3}));
        assert_eq!(
            read["steps"][0]["message"], "",
            "a session with no system prompt still starts with its header's step"
        );
    }

    #[test]
    fn a_result_with_no_call_on_the_path_and_a_persons_command_are_steps_of_their_own() {
        let read = trajectory(&[
            entry(1, header("", Why::Start)),
            entry(2, output("gone", "main.rs")),
            entry(
                3,
                EntryBody::Command(CommandEntry {
                    command: "ls".to_owned(),
                    ended: CommandEnd::Exited { code: 0 },
                    output: "main.rs\n".to_owned(),
                }),
            ),
            entry(
                4,
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Place,
                    "Context from tongs, not from the user: the folder is /work",
                )),
            ),
        ]);
        let steps = read["steps"].as_array().unwrap();
        assert_eq!(steps[1]["source"], "system");
        assert_eq!(
            steps[1]["observation"]["results"][0].get("source_call_id"),
            None,
            "a call id no step holds would not validate"
        );
        assert_eq!(steps[1]["extra"], json!({"kind": "tool", "call": "gone"}));
        assert_eq!(steps[2]["source"], "user");
        assert_eq!(steps[2]["message"], "!ls");
        assert_eq!(
            steps[2]["observation"],
            json!({"results": [{"content": "main.rs\n", "extra": {"status": "exit_code: 0"}}]})
        );
        assert_eq!(steps[3]["source"], "system");
        assert_eq!(steps[3]["message"], "the folder is /work");
        assert_eq!(steps[3]["extra"], json!({"kind": "note", "note": "place"}));
    }

    #[test]
    fn a_compaction_is_a_system_step_with_its_summary_and_where_the_kept_tail_starts() {
        let read = trajectory(&[
            entry(1, header("be brief", Why::Start)),
            entry(2, user("first")),
            entry(3, answer("one", "", &[], SILENT)),
            entry(4, user("second")),
            entry(
                5,
                header(
                    "be brief",
                    Why::Compaction(Compaction {
                        summary: "earlier, the model said one".to_owned(),
                        tail_start: id(4),
                        instruction: "summarize".to_owned(),
                        usage: counted(50, 0, 5),
                    }),
                ),
            ),
        ]);
        let step = &read["steps"][4];
        assert_eq!(step["source"], "system");
        assert_eq!(
            step["observation"],
            json!({"results": [{"content": "earlier, the model said one"}]})
        );
        assert_eq!(
            step["extra"],
            json!({
                "kind": "header",
                "why": "compaction",
                "context_management": {"type": "compaction", "boundary": "truncate"},
                "kept_from_step": 4,
                "usage": {"prompt_tokens": 50, "cached_tokens": 0, "completion_tokens": 5},
            })
        );
        assert_eq!(
            read["final_metrics"],
            json!({
                "total_steps": 5,
                "extra": {"compaction": {
                    "prompt_tokens": 50,
                    "cached_tokens": 0,
                    "completion_tokens": 5,
                }},
            }),
            "the totals are of the agent steps' metrics, and a summary's request is counted beside them"
        );
    }

    fn result(call: &str, result: ToolResult) -> EntryBody {
        EntryBody::Tool(ToolEntry {
            call: CallId::new(call),
            result,
        })
    }

    fn picture() -> ImageRef {
        ImageRef {
            sha256: BlobHash::of(b"picture"),
            media: ImageMedia::Png,
            bytes: Bytes::new(74),
            width: 8,
            height: 6,
        }
    }

    fn picture_json() -> Value {
        json!({"sha256": BlobHash::of(b"picture").to_string(), "media": "image/png", "bytes": 74})
    }

    #[test]
    fn every_way_a_call_ends_is_named_and_what_it_said_is_the_content() {
        let calls = [
            ("c1", "{}"),
            ("c2", "{}"),
            ("c3", "{}"),
            ("c4", "{}"),
            ("c5", "{}"),
            ("c6", "{}"),
            ("c7", "{}"),
        ];
        let read = trajectory(&[
            entry(1, header("", Why::Start)),
            entry(2, answer("", "", &calls, SILENT)),
            entry(
                3,
                result(
                    "c1",
                    ToolResult::Output {
                        text: "a picture".to_owned(),
                        exit: None,
                        images: vec![ToolImage::new("Image 1", picture())],
                        check: None,
                    },
                ),
            ),
            entry(
                4,
                result(
                    "c2",
                    ToolResult::Error {
                        name: ErrorName::new("not_found").unwrap(),
                        message: "no such file".to_owned(),
                    },
                ),
            ),
            entry(
                5,
                result(
                    "c3",
                    ToolResult::Rejected {
                        why: Some("not this one".to_owned()),
                    },
                ),
            ),
            entry(6, result("c4", ToolResult::Rejected { why: None })),
            entry(7, result("c5", ToolResult::Cancelled)),
            entry(8, result("c6", ToolResult::Interrupted)),
            entry(9, result("c7", ToolResult::NotRun)),
        ]);
        assert_eq!(
            read["steps"][1]["observation"]["results"],
            json!([
                {
                    "source_call_id": "c1",
                    "content": "a picture",
                    "extra": {"result": "output", "images": [picture_json()]},
                },
                {
                    "source_call_id": "c2",
                    "content": "no such file",
                    "extra": {"result": "error", "error": "not_found"},
                },
                {"source_call_id": "c3", "content": "not this one", "extra": {"result": "rejected"}},
                {"source_call_id": "c4", "extra": {"result": "rejected"}},
                {"source_call_id": "c5", "extra": {"result": "cancelled"}},
                {"source_call_id": "c6", "extra": {"result": "interrupted"}},
                {"source_call_id": "c7", "extra": {"result": "not_run"}},
            ]),
            "the words of a result are its content whatever the JSON form calls them, and the rest is in `extra`"
        );
    }

    #[test]
    fn a_users_image_and_origin_a_hook_and_a_cut_answer_are_steps_with_their_kind() {
        let read = trajectory(&[
            entry(1, header("", Why::Start)),
            entry(
                2,
                EntryBody::User(UserEntry {
                    text: "look".to_owned(),
                    origin: Origin::Attachment,
                    image: Some(picture()),
                }),
            ),
            entry(
                3,
                EntryBody::User(UserEntry {
                    text: "a note".to_owned(),
                    origin: Origin::Note,
                    image: None,
                }),
            ),
            entry(
                4,
                EntryBody::Hook(HookEntry {
                    event: HookEvent::PreTool,
                    hook: "guard".to_owned(),
                    origin: HookOrigin::User,
                    tool: Some(ToolName::new("write")),
                    stop_return: None,
                    text: "not in this folder".to_owned(),
                }),
            ),
            entry(
                5,
                EntryBody::Cut(CutEntry {
                    partial: id(9),
                    answer: Answer {
                        text: "half an ans".to_owned(),
                        reasoning: "thinking".to_owned(),
                        calls: Vec::new(),
                        finish: None,
                    },
                    calls: 2,
                }),
            ),
        ]);
        let steps = read["steps"].as_array().unwrap();
        assert_eq!(steps[1]["source"], "user");
        assert_eq!(
            steps[1]["extra"],
            json!({"origin": "attachment", "images": [picture_json()]})
        );
        assert_eq!(steps[2]["extra"], json!({"origin": "note"}));
        assert_eq!(steps[3]["source"], "system");
        assert_eq!(steps[3]["message"], "not in this folder");
        assert_eq!(
            steps[3]["extra"],
            json!({"kind": "hook", "hook_event": "pre_tool", "hook": "guard", "tool": "write"})
        );
        assert_eq!(steps[4]["source"], "agent");
        assert_eq!(steps[4]["message"], "half an ans");
        assert_eq!(steps[4]["reasoning_content"], "thinking");
        assert_eq!(
            steps[4]["extra"],
            json!({"kind": "cut", "calls_dropped": 2})
        );
        for key in ["metrics", "model_name", "tool_calls"] {
            assert!(
                steps[4].get(key).is_none(),
                "a cut answer has no `{key}`: {}",
                steps[4]
            );
        }
        assert!(
            read["agent"].get("model_name").is_none(),
            "no answer, no model"
        );
    }

    #[test]
    fn the_model_an_answer_names_goes_before_the_one_the_engine_serves() {
        let mut named = answer("hi", "", &[], SILENT);
        if let EntryBody::Assistant(assistant) = &mut named {
            assistant.model = Some(ModelName::new("answered"));
        }
        let read = trajectory(&[
            entry(1, header("", Why::Start)),
            entry(2, answer("hi", "", &[], SILENT)),
            entry(3, named),
        ]);
        assert_eq!(read["steps"][1]["model_name"], "served");
        assert_eq!(read["steps"][2]["model_name"], "answered");
        assert_eq!(read["agent"]["model_name"], "answered", "the last answer's");
    }

    #[test]
    fn a_tail_that_starts_at_an_answer_keeps_the_opening_of_its_turn_as_the_projection_does() {
        let path = [
            entry(1, header("be brief", Why::Start)),
            entry(2, user("old")),
            entry(3, answer("old answer", "", &[], SILENT)),
            entry(4, user("read both")),
            entry(5, answer("", "", &[("c1", "{}")], SILENT)),
            entry(6, output("c1", "alpha")),
            entry(7, answer("", "", &[("c2", "{}")], SILENT)),
            entry(8, output("c2", "beta")),
            entry(
                9,
                header(
                    "be brief",
                    Why::Compaction(Compaction {
                        summary: "the model read a".to_owned(),
                        tail_start: id(7),
                        instruction: "summarize".to_owned(),
                        usage: SILENT,
                    }),
                ),
            ),
        ];
        let kept: Vec<u64> = tongs_core::projection::projected_from(&path)
            .iter()
            .map(|entry| entry.at.get() / 1_000)
            .collect();
        assert_eq!(
            kept,
            [4, 7, 8, 9],
            "what the next request is built from: the turn's prompt, then the tail"
        );
        let read = trajectory(&path);
        let step = &read["steps"][6];
        assert_eq!(step["extra"]["why"], "compaction", "{read}");
        assert_eq!(read["steps"][3]["message"], "read both");
        assert_eq!(
            step["extra"]["kept_opening_steps"],
            json!([4]),
            "the prompt of the tail's turn is kept though it is before the tail"
        );
        assert_eq!(
            step["extra"]["kept_from_step"], 6,
            "the tail starts at the second call's step"
        );
        assert!(step["extra"].get("usage").is_none(), "{step}");
        assert_eq!(read["final_metrics"], json!({"total_steps": 7}));
    }

    #[test]
    fn nothing_says_a_step_was_kept_where_nothing_was_compacted_or_the_tail_is_not_on_the_path() {
        let read = trajectory(&session());
        for step in read["steps"].as_array().unwrap() {
            for key in ["kept_from_step", "kept_opening_steps", "context_management"] {
                assert!(step["extra"].get(key).is_none(), "`{key}` in {step}");
            }
        }
        let read = trajectory(&[
            entry(1, header("", Why::Start)),
            entry(
                2,
                header(
                    "",
                    Why::Compaction(Compaction {
                        summary: "earlier".to_owned(),
                        tail_start: id(77),
                        instruction: "summarize".to_owned(),
                        usage: SILENT,
                    }),
                ),
            ),
        ]);
        assert_eq!(
            read["steps"][1]["extra"],
            json!({
                "kind": "header",
                "why": "compaction",
                "context_management": {"type": "compaction", "boundary": "truncate"},
            })
        );
    }

    #[test]
    fn the_tools_are_the_last_headers_and_a_header_with_none_ends_the_list() {
        let mut bare = header("be brief", Why::Tools);
        if let EntryBody::Header(header) = &mut bare {
            header.tools = None;
        }
        let read = trajectory(&[entry(1, header("be brief", Why::Start)), entry(2, bare)]);
        assert!(
            read["agent"].get("tool_definitions").is_none() && read["agent"].get("extra").is_none(),
            "the last header lists no tool: {}",
            read["agent"]
        );
        assert_eq!(
            read["steps"].as_array().map(Vec::len),
            Some(1),
            "a header that changes the tools alone is not a step"
        );
    }

    #[test]
    fn tools_that_are_not_a_list_of_objects_are_kept_as_their_text_and_not_as_definitions() {
        let mut odd = header("be brief", Why::Start);
        if let EntryBody::Header(header) = &mut odd {
            header.tools = Some(ToolSpecs::from_json(r#"[{"type":"function"}, "read"]"#).unwrap());
        }
        let read = trajectory(&[entry(1, odd)]);
        assert!(
            read["agent"].get("tool_definitions").is_none(),
            "ATIF's list holds objects alone: {}",
            read["agent"]
        );
        assert_eq!(
            read["agent"]["extra"],
            json!({"tool_definitions_text": r#"[{"type":"function"}, "read"]"#}),
            "what the header holds is written as it is, and nothing is dropped"
        );
    }

    #[test]
    fn a_path_with_no_step_is_refused_and_nothing_is_written() {
        for path in [Vec::new(), vec![entry(1, header("be brief", Why::Tools))]] {
            assert_eq!(
                document(
                    SessionId::from_bytes([0; 16]),
                    &HeadName::main(),
                    None,
                    0,
                    &path,
                    ExportFormat::Atif,
                ),
                Err(NoSteps),
                "ATIF needs one step at least"
            );
        }
    }
}
