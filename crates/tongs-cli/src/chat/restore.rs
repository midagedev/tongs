use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;
use tongs_core::compaction;
use tongs_core::engine::{Answer, CallId};
use tongs_core::entry::{
    Class, CommandEnd, CommandEntry, Ended, Entry, EntryBody, Folder, HeadName, Origin, Reask,
    ToolResult, Why, note_said,
};
use tongs_core::events::Refusal;
use tongs_core::ids::EntryId;
use tongs_core::inbox::text_of;
use tongs_core::mcp::{ShownArguments, is_mcp_tool};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::skills::typed_form;
use tongs_core::todo::{Edit, Edits, TodoList};
use tongs_core::tools::{
    MEMORY_KILL_NOTICE, Recorded, STOPPED_BACKGROUND_NOTICE, Said, Sandbox, recorded_mode,
};
use tongs_core::tree::Tree;
use tongs_tui::{
    LONGEST_MOTION_MS, Mono, MoveKind, Msg, Reason, ShellEnd, Stop, TodoChange, ToolOutcome,
    UiEvent,
};

use super::map::{
    IMAGE_REFUSAL_NEXT, compacted_event, empty_row, failed_with_detail, folder_note_replayed,
    folder_refusal, image_refusal, message_row, move_read_event, named_last, note_of, note_rows,
    read_span, read_target, reason_of_refusal, reason_of_said, refusal_of, ui_image, unreadable,
    usage_event,
};
use super::todo;
use crate::mcp::SessionTools;

#[derive(Debug, Default)]
pub(crate) struct Replay {
    pub(crate) messages: Vec<Msg>,
    pub(crate) end: Mono,
    pub(crate) tools: SessionTools,
    pub(crate) mode: Recorded,
    pub(crate) todo: tongs_tui::TodoList,
    pub(crate) budget: Option<String>,
}

impl Replay {
    pub(crate) fn inform(&mut self, rows: impl IntoIterator<Item = String>) {
        self.messages.extend(
            rows.into_iter()
                .map(|text| Msg::Event(UiEvent::Info { text })),
        );
    }

    pub(crate) fn say(&mut self, rows: &[String]) {
        self.messages.extend(
            rows.iter()
                .map(|row| Msg::Event(refusal_of(&Refusal::of(row)))),
        );
    }
}

struct Call {
    id: CallId,
    tool: String,
    detail: Option<String>,
    listed: Option<tongs_tui::TodoList>,
}

enum Shows {
    Nothing,
    Command,
    Read,
    Path { none: Option<&'static str> },
    Source,
    Note,
    Skill,
}

impl Shows {
    fn of(tool: &str) -> Option<Self> {
        match tool {
            "shell" => Some(Self::Command),
            "read" => Some(Self::Read),
            "write" | "edit" | "page" => Some(Self::Path { none: None }),
            "list" | "grep" => Some(Self::Path { none: Some(".") }),
            "move" => Some(Self::Source),
            "remember" | "forget" => Some(Self::Note),
            "skill" => Some(Self::Skill),
            "tell" | "todo" => Some(Self::Nothing),
            _ => None,
        }
    }

    fn view(&self, arguments: &Value, root: Option<&str>) -> Option<String> {
        let field = |name: &str| {
            arguments
                .get(name)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
        };
        match self {
            Self::Nothing => None,
            Self::Command => field("command"),
            Self::Read => {
                field("path").map(|path| read_target(&shorten_to_root(&path, root), arguments))
            }
            Self::Path { none } => field("path")
                .map(|path| shorten_to_root(&path, root))
                .or_else(|| none.map(str::to_owned)),
            Self::Source => field("from").map(|path| shorten_to_root(&path, root)),
            Self::Note => field("text"),
            Self::Skill => field("name"),
        }
    }
}

fn work_root(tree: &Tree) -> Option<&str> {
    let entry = tree.get(tree.root_id())?;
    let EntryBody::Header(header) = &entry.body else {
        return None;
    };
    match &header.folder {
        Folder::At(path) | Folder::With { start: path, .. } => Some(path.as_str()),
        Folder::Unrecorded => None,
    }
}

fn normalize_rel(rel: &str) -> String {
    let parts: Vec<&str> = rel
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}

fn shorten_to_root(raw: &str, root: Option<&str>) -> String {
    if raw.contains("://") {
        return raw.to_owned();
    }
    if let Some(root) = root {
        let base = root.trim_end_matches(['/', '\\']);
        if !base.is_empty() {
            let trimmed = raw.trim_end_matches(['/', '\\']);
            if trimmed == base {
                return ".".to_owned();
            }
            if let Some(rest) = raw.strip_prefix(base)
                && let Some(rel) = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\'))
            {
                return normalize_rel(rel);
            }
        }
    }
    if !raw.starts_with(['/', '\\']) && (raw.starts_with("./") || raw.ends_with(['/', '\\'])) {
        return normalize_rel(raw);
    }
    raw.to_owned()
}

pub(crate) fn call_view(tool: &str, arguments: &str, root: Option<&str>) -> Option<String> {
    if is_mcp_tool(tool) {
        return Some(ShownArguments::new(arguments).to_string()).filter(|shown| !shown.is_empty());
    }
    let parsed: Value = serde_json::from_str(arguments).ok()?;
    match Shows::of(tool) {
        Some(shows) => shows.view(&parsed, root),
        None => ["path", "from"].into_iter().find_map(|name| {
            parsed
                .get(name)
                .and_then(Value::as_str)
                .map(|path| shorten_to_root(path, root))
        }),
    }
}

#[derive(Clone, Copy)]
struct Open {
    new: bool,
    typed: bool,
}

fn firsts(tree: &Tree) -> HashMap<EntryId, MoveKind> {
    let mut named = HashSet::from([HeadName::main()]);
    let mut open: Option<Open> = None;
    let mut firsts = HashMap::new();
    for entry in tree.resident_entries() {
        match &entry.body {
            EntryBody::Head(head) => {
                open = Some(Open {
                    new: named.insert(head.name.clone()),
                    typed: false,
                });
            }
            EntryBody::User(user) if user.origin == Origin::Typed => {
                if let Some(open) = open.as_mut() {
                    open.typed = true;
                }
            }
            EntryBody::Assistant(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_) => {
                if let Some(open) = open.take() {
                    let what = match (open.new, open.typed) {
                        (false, _) => MoveKind::Switch,
                        (true, true) => MoveKind::Branch,
                        (true, false) => MoveKind::Retry,
                    };
                    firsts.insert(entry.id, what);
                }
            }
            EntryBody::Header(_)
            | EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Cut(_)
            | EntryBody::Tool(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_)
            | EntryBody::Policy(_) => {}
        }
    }
    firsts
}

fn filtered_tools(tree: &Tree) -> HashMap<CallId, (String, usize)> {
    let mut map = HashMap::new();
    for entry in tree.resident_entries() {
        if let EntryBody::HookEffect(effect) = &entry.body
            && let tongs_core::entry::HookEffect::ToolFiltered {
                call,
                hook,
                origin,
                original,
            } = &effect.effect
        {
            map.insert(
                call.clone(),
                (tongs_core::hooks::hook_label(hook, *origin), original.len()),
            );
        }
    }
    map
}

fn rewritten_tools(tree: &Tree) -> HashMap<CallId, (String, String)> {
    let mut map = HashMap::new();
    for entry in tree.resident_entries() {
        if let EntryBody::HookEffect(effect) = &entry.body
            && let tongs_core::entry::HookEffect::ToolRewritten {
                call,
                hook,
                origin,
                rewritten_arguments,
                ..
            } = &effect.effect
        {
            map.insert(
                call.clone(),
                (
                    tongs_core::hooks::hook_label(hook, *origin),
                    rewritten_arguments.clone(),
                ),
            );
        }
    }
    map
}

struct Player<'a> {
    tree: &'a Tree,
    firsts: HashMap<EntryId, MoveKind>,
    rewritten: HashMap<CallId, (String, String)>,
    filtered: HashMap<CallId, (String, usize)>,
    origin: u64,
    out: Replay,
    calls: Vec<Call>,
    next: u64,
    last: Option<u64>,
    open: bool,
}

impl Player<'_> {
    fn at(&mut self, at: u64) {
        let mono = Mono(at.saturating_sub(self.origin));
        if mono > self.out.end {
            self.out.end = mono;
            self.out.messages.push(Msg::Tick { at: mono });
        }
    }

    fn event(&mut self, event: UiEvent) {
        self.out.messages.push(Msg::Event(event));
    }

    fn run(&mut self) {
        if !self.open {
            self.open = true;
            self.event(UiEvent::TurnRestored);
        }
    }

    fn close(&mut self, stop: Stop) {
        if self.open {
            self.open = false;
            self.event(UiEvent::TurnEnded { stop });
        }
    }

    fn refuse(&mut self, event: UiEvent) {
        self.open = false;
        self.event(event);
    }

    fn answer(&mut self, answer: &Answer, usage: &Usage, verdict: &Verdict) {
        self.run();
        if !answer.reasoning.is_empty() {
            self.event(UiEvent::ReasoningDelta {
                text: answer.reasoning.clone(),
            });
        }
        if !answer.text.is_empty() {
            self.event(UiEvent::TextDelta {
                text: answer.text.clone(),
            });
        }
        self.event(usage_event(usage, verdict));
        self.calls = answer
            .calls
            .iter()
            .map(|call| Call {
                id: call.id.clone(),
                tool: call.name.as_str().to_owned(),
                detail: call_view(call.name.as_str(), &call.arguments, work_root(self.tree)),
                listed: todo::is_todo(call.name.as_str())
                    .then(|| todo::listed(&call.arguments))
                    .flatten(),
            })
            .collect();
    }

    fn began(&self, answer: Option<EntryId>, call: &CallId) -> u64 {
        let started = answer.and_then(|answer| {
            self.tree
                .resident_entries()
                .find(|entry| {
                    matches!(&entry.body, EntryBody::Started(mark) if mark.entry == answer && &mark.call == call)
                })
                .map(|entry| entry.at.get())
        });
        started.or(self.last).unwrap_or(self.origin)
    }

    fn tool(&mut self, call_id: &CallId, result: &ToolResult, at: u64, answer: Option<EntryId>) {
        // WHY: the line of the time left is the run's, added after the live row was drawn; the row reads the result as the tool gave it.
        let result = &*tongs_core::run::without_time_left(result);
        let call = self.calls.iter().find(|call| &call.id == call_id);
        if let (Some(list), ToolResult::Output { .. }) =
            (call.and_then(|call| call.listed.clone()), result)
        {
            self.run();
            self.at(at);
            self.event(UiEvent::Todo {
                change: TodoChange::Written { list },
            });
            return;
        }
        let (tool, mut detail) = call.map_or_else(
            || (format!("call {}", call_id.as_str()), None),
            |call| (call.tool.clone(), call.detail.clone()),
        );
        let rewritten_hook = self
            .rewritten
            .get(call_id)
            .map(|(hook, rewritten_arguments)| {
                if let Some(view) = call_view(&tool, rewritten_arguments, work_root(self.tree)) {
                    detail = Some(view);
                }
                hook.clone()
            });
        let what = match &detail {
            Some(detail) => format!("{tool} {detail}"),
            None => tool.clone(),
        };
        let reason = reason_of(result, &tool);
        let read = match result {
            ToolResult::Output {
                text,
                images,
                exit: None | Some(0),
                ..
            } if tool == "read" && images.is_empty() => read_span(text),
            ToolResult::Output { .. }
            | ToolResult::Error { .. }
            | ToolResult::Rejected { .. }
            | ToolResult::Cancelled
            | ToolResult::NotRun
            | ToolResult::Interrupted => None,
        };
        let ran = matches!(result, ToolResult::Output { .. } | ToolResult::Interrupted)
            || (matches!(result, ToolResult::Cancelled)
                && answer.is_some_and(|answer| self.tree.started(answer, call_id)));
        self.run();
        self.next += 1;
        let id = self.next;
        let began = if ran { self.began(answer, call_id) } else { at };
        self.at(began);
        self.event(UiEvent::ToolStarted {
            id,
            name: tool,
            command: detail,
        });
        if let Some(hook) = rewritten_hook {
            self.event(UiEvent::ToolRewritten {
                id,
                hook,
                command: None,
            });
        }
        if let ToolResult::Output { text, .. } = result
            && let Some((hook, original_bytes)) = self.filtered.get(call_id).cloned()
        {
            self.event(UiEvent::ToolFiltered {
                id,
                filter: tongs_tui::ToolFilter {
                    hook,
                    original_bytes,
                    filtered_bytes: text.len(),
                },
            });
        }
        self.at(at);
        let outcome = match result {
            ToolResult::Output { exit, .. } => ToolOutcome::Done { exit: *exit },
            ToolResult::Error { name, message } => failed_with_detail(name.as_str(), message),
            ToolResult::Rejected { .. } => ToolOutcome::Rejected,
            ToolResult::Cancelled => ToolOutcome::Cancelled,
            ToolResult::NotRun => ToolOutcome::NotRun,
            ToolResult::Interrupted => ToolOutcome::Interrupted,
        };
        self.event(UiEvent::ToolFinished {
            id,
            outcome,
            took_ms: ran.then(|| at.saturating_sub(began)),
            images: result
                .images()
                .iter()
                .map(|image| ui_image(&image.image()))
                .collect(),
            reason,
            change: None,
            read,
        });
        if let ToolResult::Error { name, message } = result {
            if image_refusal(name.as_str()) {
                self.event(note_of(&Refusal::of(message), IMAGE_REFUSAL_NEXT));
            } else if folder_refusal(name.as_str()) {
                self.event(folder_note_replayed(name.as_str(), message));
            }
        }
        if matches!(result, ToolResult::Interrupted) {
            self.refuse(UiEvent::Refusal {
                reason: named_last(
                    &format!("{what} was running when its run ended"),
                    "interrupted",
                ),
                next_step: "its effect is unknown: look at the work folder before asking again"
                    .to_owned(),
            });
        }
    }

    fn moved(&mut self, entry: EntryId, usage: &Usage) {
        let read = self
            .firsts
            .get(&entry)
            .and_then(|what| move_read_event(*what, None, usage));
        if let Some(read) = read {
            self.event(read);
        }
    }

    fn entry(&mut self, entry: &Arc<Entry>, answer: &mut Option<EntryId>) {
        let at = entry.at.get();
        match &entry.body {
            EntryBody::User(user) => {
                if user.origin == Origin::Typed {
                    self.at(at);
                    self.close(Stop::Done);
                    self.event(UiEvent::UserMessage {
                        text: typed_form(&user.text).unwrap_or_else(|| user.text.clone()),
                    });
                }
            }
            EntryBody::Assistant(assistant) => {
                self.at(at);
                self.answer(&assistant.answer, &assistant.usage, &assistant.verdict);
                self.moved(entry.id, &assistant.usage);
                if assistant.answer.held_nothing() {
                    self.event(empty_row(Reask::Asked));
                }
                *answer = Some(entry.id);
            }
            EntryBody::Partial(partial) => {
                self.at(at);
                self.answer(&partial.answer, &UNREPORTED, &Verdict::NotReported);
                match partial_end(&partial.ended) {
                    Some(refusal) => self.refuse(refusal),
                    None => self.close(Stop::Cancelled),
                }
            }
            EntryBody::Cut(cut) => {
                self.at(at);
                self.answer(&cut.answer, &UNREPORTED, &Verdict::NotReported);
                self.close(Stop::Cancelled);
            }
            EntryBody::Refused(refused) => {
                self.at(at);
                self.run();
                self.event(usage_event(&UNREPORTED, &Verdict::NotReported));
                self.refuse(unreadable(
                    &refused.error,
                    "tongs asked the model once more",
                ));
            }
            EntryBody::Empty(empty) => {
                self.at(at);
                self.answer(&empty.answer, &empty.usage, &empty.verdict);
                self.moved(entry.id, &empty.usage);
                self.event(empty_row(empty.reask));
            }
            EntryBody::Tool(tool) => self.tool(&tool.call, &tool.result, at, *answer),
            EntryBody::Command(command) => {
                self.at(at);
                self.close(Stop::Done);
                self.event(shell_ran_event(command));
            }
            EntryBody::Note(note) => {
                self.at(at);
                if note.note.precedes_prompt() {
                    self.close(Stop::Done);
                }
                let rows: Vec<UiEvent> = match &note.mail {
                    Some(mail) => match text_of(&note.text, &mail.from) {
                        Some(text) => vec![message_row(&mail.from, text)],
                        None => vec![UiEvent::Noted {
                            text: note_said(&note.text).to_owned(),
                        }],
                    },
                    None => note_rows(note.note, &note.text),
                };
                for row in rows {
                    self.event(row);
                }
            }
            EntryBody::Hook(hook) => {
                self.at(at);
                if matches!(
                    hook.event,
                    tongs_core::hooks::HookEvent::SessionStart
                        | tongs_core::hooks::HookEvent::UserPrompt
                ) {
                    self.close(Stop::Done);
                }
                if let Some((line, kind)) = crate::hooks::format_hook_entry(hook) {
                    self.event(UiEvent::Hooked { line, kind });
                }
            }
            EntryBody::Header(header) => {
                if let Why::Compaction(compaction) = &header.why
                    && let Some(covered) = self
                        .tree
                        .path_to(entry.id)
                        .and_then(|full| compaction::covered(&full, full.len().checked_sub(1)?))
                {
                    self.at(at);
                    self.close(Stop::Done);
                    self.event(compacted_event(
                        covered.turns,
                        covered.kept,
                        &compaction.usage,
                    ));
                }
            }
            EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_)
            | EntryBody::Policy(_) => {}
        }
        self.last = Some(at);
    }

    fn edited(&mut self, edit: Edit<'_>) {
        // WHY: a stored list this build's bounds no longer accept is no change, as the core reads it.
        let Some(list) = TodoList::from_items(&edit.todo.items)
            .ok()
            .as_ref()
            .and_then(todo::ui_list)
        else {
            return;
        };
        let change = todo::ui_edit(&edit.todo.edit);
        self.at(edit.entry.at.get());
        self.close(Stop::Done);
        self.event(UiEvent::Todo {
            change: TodoChange::Edited { edit: change, list },
        });
        self.last = Some(edit.entry.at.get());
    }
}

fn reason_of(result: &ToolResult, tool: &str) -> Reason {
    match result {
        ToolResult::Error { name, message } => {
            reason_of_refusal(&Refusal::of(&format!("{}: {message}", name.as_str())))
        }
        ToolResult::Output {
            text,
            exit: Some(code),
            ..
        } if *code != 0 && tool == "shell" => {
            let said = sandbox_hint_of(text)
                .and_then(Sandbox::hint_forms)
                .map_or_else(|| Said::last_lines(command_lines(text)), Said::Sandbox);
            reason_of_said(&said)
        }
        ToolResult::Output { .. }
        | ToolResult::Rejected { .. }
        | ToolResult::Cancelled
        | ToolResult::NotRun
        | ToolResult::Interrupted => Reason::Unsaid,
    }
}

fn sandbox_hint_of(text: &str) -> Option<Sandbox> {
    Sandbox::ALL.into_iter().find(|&level| {
        level
            .hint()
            .is_some_and(|hint| text.lines().any(|line| line.trim() == hint))
    })
}

fn is_tool_line(line: &str) -> bool {
    const PREFIXES: [&str; 6] = [
        "(no output)",
        "note: timeout_s ",
        "[... ",
        "[output may be incomplete:",
        "[output had bytes that are not valid UTF-8",
        "[sandbox:",
    ];
    PREFIXES.iter().any(|prefix| line.starts_with(prefix))
        || line.strip_prefix("note: ").is_some_and(|rest| {
            [STOPPED_BACKGROUND_NOTICE, MEMORY_KILL_NOTICE]
                .iter()
                .any(|notice| rest.starts_with(notice))
        })
}

fn is_cut_mark(line: &str) -> bool {
    line.starts_with("[... ") && line.contains(" output bytes not shown")
}

fn command_lines(text: &str) -> impl DoubleEndedIterator<Item = &str> {
    // WHY: a call that stopped jobs first says so above the status line, which the live row does not show.
    let text = match text.split_once('\n') {
        Some((stopped, rest))
            if stopped.starts_with("stopped [") && rest.starts_with("exit_code: ") =>
        {
            rest
        }
        Some(_) | None => text,
    };
    // WHY: a result that does not lead with the status line is not one this build wrote; its whole text is read.
    let output = match text.strip_prefix("exit_code: ") {
        Some(status) => status.split_once('\n').map_or("", |(_, output)| output),
        None => text,
    };
    let is_said = |line: &&str| !is_tool_line(line.trim_start());
    let lines: Vec<&str> = output.lines().collect();
    let (head, tail) = match lines.iter().position(|line| is_cut_mark(line)) {
        Some(at) => lines.split_at(at),
        None => (lines.as_slice(), [].as_slice()),
    };
    // WHY: as in the live row, the lines before the cut are said only when none is left after it.
    let has_tail = tail
        .iter()
        .any(|line| is_said(line) && !line.trim().is_empty());
    let shown = if has_tail { tail } else { head };
    let shown: Vec<&str> = shown.iter().copied().filter(is_said).collect();
    shown.into_iter()
}

pub(crate) fn shell_ran_event(command: &CommandEntry) -> UiEvent {
    UiEvent::ShellRan {
        command: command.command.clone(),
        end: match command.ended {
            CommandEnd::Exited { code } => ShellEnd::Exited { code },
            CommandEnd::Signaled { signal } => ShellEnd::Signaled { signal },
            CommandEnd::TimedOut { after } => ShellEnd::TimedOut {
                after_ms: after.get(),
            },
            CommandEnd::Cancelled => ShellEnd::Cancelled,
        },
        output: command.output.clone(),
    }
}

const UNREPORTED: Usage = Usage {
    reused: Reused::NotReported,
    completion: None,
};

pub(crate) fn partial_end(ended: &Ended) -> Option<UiEvent> {
    let (reason, next_step) = match ended {
        Ended::Cancelled => return None,
        Ended::Cut => (
            "cut: the answer stopped before its end".to_owned(),
            "send a message to go on",
        ),
        Ended::StreamError { error } => (
            format!(
                "stream_error: {} ({})",
                error.message,
                error.kind.as_deref().unwrap_or("no type")
            ),
            "send a message to go on",
        ),
        Ended::Malformed { what } => (
            format!("malformed: the server sent bytes that are not a chat stream: {what}"),
            "check the endpoint",
        ),
        Ended::FirstTokenTimeout { waited } => (
            format!("first_token_timeout: no first token in {} ms", waited.get()),
            "send a message to try again",
        ),
        Ended::Stalled { idle } => (
            format!(
                "stream_stalled: the server sent nothing for {} ms after the answer began",
                idle.get()
            ),
            "send a message to go on",
        ),
    };
    Some(UiEvent::Refusal {
        reason,
        next_step: next_step.to_owned(),
    })
}

pub(crate) fn replay(tree: &Tree) -> Replay {
    let mut replay = replay_entries(tree, &tree.path());
    replay.mode = recorded_mode(tree);
    replay
}

pub(crate) fn replay_entries(tree: &Tree, path: &[Arc<Entry>]) -> Replay {
    let origin = path.first().map_or(0, |entry| entry.at.get());
    let mut player = Player {
        tree,
        firsts: firsts(tree),
        rewritten: rewritten_tools(tree),
        filtered: filtered_tools(tree),
        origin,
        out: Replay::default(),
        calls: Vec::new(),
        next: 0,
        last: None,
        open: false,
    };
    let carried: HashSet<EntryId> = path
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Cut(cut) = &entry.body {
                Some(cut.partial)
            } else {
                None
            }
        })
        .collect();
    let edits = Edits::of(tree);
    let mut answer = None;
    for (at, entry) in path.iter().enumerate() {
        player.entry(entry, &mut answer);
        for off in tree.resident_entries().filter(|off| {
            off.parent == Some(entry.id)
                && off.kind().class() == Class::OffPath
                && !carried.contains(&off.id)
        }) {
            player.entry(off, &mut answer);
        }
        let next = path.get(at + 1).map(|child| child.id);
        for edit in edits.before(entry.id, next) {
            player.edited(edit);
        }
    }
    player.close(Stop::Done);
    if !player.out.messages.is_empty() {
        let settled = Mono(player.out.end.0.saturating_add(LONGEST_MOTION_MS));
        player.out.messages.push(Msg::Tick { at: settled });
        player.out.end = settled;
    }
    player.out
}

#[cfg(test)]
mod tests;
