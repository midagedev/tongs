//! A reopened session's transcript, replayed from its journal into the UI (design §11.4: resume is the same function
//! over the journal). The active path is turned into the events a person would have seen: each typed prompt as a
//! restored message, each run's answers as their deltas and request counts, each call as its row, and the run closed
//! as it ended, so a restored run draws its one meter as the live one did.
//!
//! Time comes from the journal: every entry is played at its own instant (`at`, the clock seat's), counted from the
//! session's first entry, so a call's row shows how long it really ran: from its `started` entry, or for a call that
//! only read, from the entry before it. The live clock goes on from the last of these instants.
//!
//! A call a dead run left `started` was answered `interrupted` by the repair at open; its row closes as interrupted
//! and a refusal row says its effect is unknown.
//!
//! The first request after a move (a `head` entry) gets its row under the meter again: what it re-read, from its own
//! counts. The bound the screen quoted for the move is not drawn again, since it depended on what the engine held then.
//!
//! The todo list is drawn as it was committed: a `todo` call that set it is the list it set (the UI writes its row when
//! the list changed), and a person's edit (a `todo` side entry) is its row after the entry it hangs off. A replay never
//! draws a live checklist: a restored run is not one going now.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;
use tongs_core::compaction;
use tongs_core::engine::{Answer, CallId};
use tongs_core::entry::{
    Class, CommandEnd, CommandEntry, Ended, Entry, EntryBody, HeadName, Origin, ToolResult, Why,
    note_said,
};
use tongs_core::events::Refusal;
use tongs_core::ids::EntryId;
use tongs_core::inbox::text_of;
use tongs_core::mcp::{ShownArguments, is_mcp_tool};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::todo::{Edit, Edits, TodoList};
use tongs_core::tools::{Recorded, STOPPED_BACKGROUND_NOTICE, Said, Sandbox, recorded_mode};
use tongs_core::tree::Tree;
use tongs_tui::{
    Mono, MoveKind, Msg, Reason, SETTLE_MS, ShellEnd, Stop, TodoChange, ToolOutcome, UiEvent,
};

use super::map::{
    IMAGE_REFUSAL_NEXT, compacted_event, empty_row, failed_with_detail, image_refusal, message_row,
    move_read_event, note_of, note_rows, read_span, read_target, reason_of_refusal, reason_of_said,
    refusal_of, ui_image, unreadable, usage_event,
};
use super::todo;
use crate::mcp::SessionTools;

/// The transcript's messages, and the UI instant its last one was played at (the live clock starts after it).
#[derive(Debug, Default)]
pub(crate) struct Replay {
    /// The messages, in order.
    pub(crate) messages: Vec<Msg>,
    /// The instant of the last.
    pub(crate) end: Mono,
    /// How the MCP tools of the session this transcript is of stand against the tools of this process: what its header
    /// lists, for `/mcp`, when it was saved before; a session made now has every one of them.
    pub(crate) tools: SessionTools,
    /// What the session's journal records of the mode it was left in ([`recorded_mode`]); [`Recorded::Never`] for a
    /// session that never recorded one, and for a path replayed after a move.
    pub(crate) mode: Recorded,
    /// The todo list as the journal holds it where these messages start: empty for a transcript played from its first
    /// entry, and the list at the parting for the rows a move replays past it ([`super::tree::switched`]). The screen's
    /// list is set to it before the messages play, and the rows set it as they were committed.
    pub(crate) todo: tongs_tui::TodoList,
}

impl Replay {
    /// `rows`, each a sentence drawn as dim information after the transcript, as the opening's information rows are: the
    /// chat's own words, never a journal entry and never sent.
    pub(crate) fn inform(&mut self, rows: impl IntoIterator<Item = String>) {
        self.messages.extend(
            rows.into_iter()
                .map(|text| Msg::Event(UiEvent::Info { text })),
        );
    }

    /// `rows`, each in the refusal grammar `<name>: <what> — <next step>`, drawn after the transcript, as named rows the
    /// person reads before the prompt. They are the chat's own words (an MCP tool this session lists is not here now),
    /// never a journal entry and never sent.
    pub(crate) fn say(&mut self, rows: &[String]) {
        self.messages.extend(
            rows.iter()
                .map(|row| Msg::Event(refusal_of(&Refusal::of(row)))),
        );
    }
}

/// A call of the answer being replayed.
struct Call {
    id: CallId,
    tool: String,
    /// What its row shows beside the tool: the command, or the path.
    detail: Option<String>,
    /// For a `todo` call, the list its arguments set, when they make one.
    listed: Option<tongs_tui::TodoList>,
}

/// What a built-in tool's row shows beside its name, as the effect its plan makes says it for the live row: a command is
/// a `Process`'s, a path is the one a `Read`, `Write` or `Move` names as the call wrote it (a move shows its source), a
/// note is a `Memory`'s line. The replay has the recorded arguments and no plan, so this table says which argument each
/// tool's row takes. It is a second owner beside the live row's (`Mapper::plan` reads the effects the plan made), held
/// equal by `a_reopened_calls_row_is_the_live_rows_text_for_every_tool_the_chat_registers`, which plans every tool the
/// chat registers apart from the servers' and compares both rows: a tool added or changed without a row here fails it.
enum Shows {
    /// A call whose plan makes no effect: its row shows nothing beside the name (`tell`).
    Nothing,
    /// `command`.
    Command,
    /// `path`, with any requested `start_line`/`end_line` formatted via [`read_target`].
    Read,
    /// `path`; a listing or a search with none (or a blank one) works from the folder, and says `.` as its plan does.
    Path {
        /// What a call that names no path says.
        none: Option<&'static str>,
    },
    /// `from`: a move's source.
    Source,
    /// `text`: the note's line.
    Note,
    /// `name`: the skill's name.
    Skill,
}

impl Shows {
    /// What `tool`'s row shows; `None` for a tool this table does not know (a host's own).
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

    /// The row's text from the call's `arguments`. A blank value is none, as the plan refuses it and a call whose plan was
    /// refused has no row text live.
    fn view(&self, arguments: &Value) -> Option<String> {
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
            Self::Read => field("path").map(|path| read_target(&path, arguments)),
            Self::Path { none } => field("path").or_else(|| none.map(str::to_owned)),
            Self::Source => field("from"),
            Self::Note => field("text"),
            Self::Skill => field("name"),
        }
    }
}

/// What a call's argument string says its row shows: for an MCP tool the arguments as the live row and the approval card
/// show them ([`ShownArguments`], bounded, with the count of what it leaves out); for a built-in tool what its row takes
/// ([`Shows`]); for a tool of the host's own the argument named `path` or `from`, which approximates the effect its plan
/// makes live; `None` when it shows nothing. A view only; the arguments themselves are never rewritten (R24).
pub(crate) fn call_view(tool: &str, arguments: &str) -> Option<String> {
    if is_mcp_tool(tool) {
        return Some(ShownArguments::new(arguments).to_string()).filter(|shown| !shown.is_empty());
    }
    let parsed: Value = serde_json::from_str(arguments).ok()?;
    match Shows::of(tool) {
        Some(shows) => shows.view(&parsed),
        None => ["path", "from"]
            .into_iter()
            .find_map(|name| parsed.get(name).and_then(Value::as_str).map(str::to_owned)),
    }
}

/// A move whose first request is not written yet, as the journal shows it.
#[derive(Clone, Copy)]
struct Open {
    /// Its head is one the journal names for the first time: a new branch.
    new: bool,
    /// A typed message opened the run after it.
    typed: bool,
}

/// The first request after each move, by its entry, with the move's word. A `head` entry moves the conversation, and
/// the first request written after it, on whatever path, is that move's first. A head the journal names for the first
/// time (`main` is named from the start) is a new branch: a branch when a typed message opens its run, a retry when
/// none does; a head it named before is a switch. The live chat names its moves by the same facts.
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
            // A `cut` carries a request already recorded by its `partial` entry: it is no request of its own.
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

/// `post_tool` result filters recorded as `HookEffect::ToolFiltered` side entries, keyed by `CallId`:
/// `(display_hook_label, original_bytes)`. Keyed by `CallId` rather than parent `EntryId` because the side entry is
/// appended before the `tool` entry so a crash between them never loses the original output.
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

/// `pre_tool` argument rewrites recorded as `HookEffect::ToolRewritten` side entries, keyed by `CallId`:
/// `(display_hook_label, rewritten_arguments)`.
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

/// The replay being built.
struct Player<'a> {
    tree: &'a Tree,
    /// The first request after each move, and the move's word.
    firsts: HashMap<EntryId, MoveKind>,
    /// `pre_tool` argument rewrites keyed by call id.
    rewritten: HashMap<CallId, (String, String)>,
    /// `post_tool` result filters keyed by call id.
    filtered: HashMap<CallId, (String, usize)>,
    /// The session's first instant, in the clock seat's milliseconds.
    origin: u64,
    out: Replay,
    /// The calls of the last answer.
    calls: Vec<Call>,
    /// The id the next row gets.
    next: u64,
    /// The last entry's instant.
    last: Option<u64>,
    /// A run is open on screen: its answers come until the next typed message or the transcript's end closes it.
    open: bool,
}

impl Player<'_> {
    /// Moves the UI's clock to the journal instant `at`.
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

    /// Opens a run on screen when none is: a restored one, which starts nothing (an edit in progress outlives it).
    fn run(&mut self) {
        if !self.open {
            self.open = true;
            self.event(UiEvent::TurnRestored);
        }
    }

    /// Closes the open run with `stop`.
    fn close(&mut self, stop: Stop) {
        if self.open {
            self.open = false;
            self.event(UiEvent::TurnEnded { stop });
        }
    }

    /// Ends the open run with a refusal row (which ends it on screen).
    fn refuse(&mut self, event: UiEvent) {
        self.open = false;
        self.event(event);
    }

    /// An answer's text and reasoning, and its request's counts.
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
                detail: call_view(call.name.as_str(), &call.arguments),
                listed: todo::is_todo(call.name.as_str())
                    .then(|| todo::listed(&call.arguments))
                    .flatten(),
            })
            .collect();
    }

    /// When the call `call` of the answer `answer` began to run: its `started` entry's instant when it had an effect,
    /// else the instant of the entry before its result.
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

    /// A call's result: its row, opened where the call began and closed with its outcome; the time is the journal's,
    /// for a call that ran.
    fn tool(&mut self, call_id: &CallId, result: &ToolResult, at: u64, answer: Option<EntryId>) {
        let call = self.calls.iter().find(|call| &call.id == call_id);
        // A `todo` call that set the list is the list it set, as it was live.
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
                if let Some(view) = call_view(&tool, rewritten_arguments) {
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
            // 2026-12-13: before, a reopened row said nothing under it whatever its result; the reason is now read off
            // the journal's result as the live run read it off the call's ([`reason_of`]).
            reason,
            // The journal does not store the before-bytes or applied diff: a resumed session shows the edit row as today.
            change: None,
            read,
        });
        if let ToolResult::Error { name, message } = result
            && image_refusal(name.as_str())
        {
            self.event(note_of(&Refusal::of(message), IMAGE_REFUSAL_NEXT));
        }
        if matches!(result, ToolResult::Interrupted) {
            self.refuse(UiEvent::Refusal {
                reason: format!("interrupted: {what} was running when its run ended"),
                next_step: "its effect is unknown: look at the work folder before asking again"
                    .to_owned(),
            });
        }
    }

    /// One entry of the path.
    fn entry(&mut self, entry: &Arc<Entry>, answer: &mut Option<EntryId>) {
        let at = entry.at.get();
        match &entry.body {
            EntryBody::User(user) => {
                if user.origin == Origin::Typed {
                    self.at(at);
                    self.close(Stop::Done);
                    self.event(UiEvent::UserMessage {
                        text: user.text.clone(),
                    });
                }
            }
            EntryBody::Assistant(assistant) => {
                self.at(at);
                self.answer(&assistant.answer, &assistant.usage, &assistant.verdict);
                if let Some(read) = self
                    .firsts
                    .get(&entry.id)
                    .and_then(|what| move_read_event(*what, None, &assistant.usage))
                {
                    self.event(read);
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
            // A cut answer is drawn as the cancelled one it repeats was, at the same place: it hangs off the same entry.
            // The `partial` it carries is not drawn where a `cut` on the replayed path carries it ([`replay_entries`]).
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
            // An answer that held nothing: its meter, as an answer's, and the row that says what the run did next, where
            // the journal holds it. It ends no turn: the request after it is the same turn's.
            EntryBody::Empty(empty) => {
                self.at(at);
                self.answer(&empty.answer, &empty.usage, &empty.verdict);
                if let Some(read) = self
                    .firsts
                    .get(&entry.id)
                    .and_then(|what| move_read_event(*what, None, &empty.usage))
                {
                    self.event(read);
                }
                self.event(empty_row(empty.reask));
            }
            EntryBody::Tool(tool) => self.tool(&tool.call, &tool.result, at, *answer),
            // A command the person ran: drawn as it was when it ended, between the turns around it.
            EntryBody::Command(command) => {
                self.at(at);
                self.close(Stop::Done);
                self.event(shell_ran_event(command));
            }
            // A note is one dim row where the journal holds it. The notes written before a prompt end the run before them,
            // as a command does; the limit's note is in the middle of a run and ends nothing.
            EntryBody::Note(note) => {
                self.at(at);
                if note.note.precedes_prompt() {
                    self.close(Stop::Done);
                }
                // A message's row is its sender's text, which the note holds after the words it adds for the model; a note
                // this build did not word is shown whole. The `empty` note has no row: its answer's row says what the run
                // did next, as it did live, and the note's words are the model's.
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
            // A journaled hook output is replayed without ever re-running any hook.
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
            // A compaction is drawn as it was live: the rule where it happened, with the counts its header kept. The
            // turns it covered are read from the path, which the header does not count.
            EntryBody::Header(header) => {
                // The whole path to the header, not the part being replayed: a switch replays only what parts from the old
                // path, and the covered turns start at the last compaction before this one.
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

    /// A person's edit of the todo list, between runs: its row.
    fn edited(&mut self, edit: Edit<'_>) {
        // A stored list this build's bounds no longer accept is no change, as the core reads it.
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

/// What a reopened call's row says under it, from the result the journal keeps: what the live row read off the result, as
/// far as the journal holds it (2026-12-13: before, a reopened row said nothing, whatever its result). A failure says its
/// refusal's first sentence, `<name>: <what>`, by the live row's own rule ([`reason_of_refusal`]; plan mode's row has
/// nothing to add); the journal keeps the model's text after the name, so the name is put back first. A `shell` call that
/// ended with anything but 0 says the sandbox's hint when the result carries one ([`Sandbox::hint_forms`]), else the last
/// line the command wrote ([`last_output_line`]), matching [`tongs_core::tools::ShellReport::said`] live. Every other
/// result says nothing: the row of a call that succeeded, never ran, was stopped or whose effect is unknown says all
/// there is.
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
                .map_or_else(
                    || last_output_line(text).map_or(Said::Nothing, Said::line),
                    Said::Sandbox,
                );
            reason_of_said(&said)
        }
        ToolResult::Output { .. }
        | ToolResult::Rejected { .. }
        | ToolResult::Cancelled
        | ToolResult::NotRun
        | ToolResult::Interrupted => Reason::Unsaid,
    }
}

/// The sandbox whose denial hint appears on its own line in `text`, matching [`tongs_core::tools::ShellReport::render`].
fn sandbox_hint_of(text: &str) -> Option<Sandbox> {
    Sandbox::ALL.into_iter().find(|&level| {
        level
            .hint()
            .is_some_and(|hint| text.lines().any(|line| line.trim() == hint))
    })
}

/// Whether `line` is one of the lines the `shell` tool writes around a command's own output in the result the journal
/// keeps ([`tongs_core::tools::ShellReport::render`]): `(no output)`, the clamped-timeout note, the stopped-background
/// note, the cap's cut, the incomplete-output notice, the non-UTF-8 notice, and the sandbox's hint. Matching only those
/// specific `note: ` forms keeps a command's own `note: …` diagnostics (such as `rustc`) intact on replay.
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
        || line
            .strip_prefix("note: ")
            .is_some_and(|rest| rest.starts_with(STOPPED_BACKGROUND_NOTICE))
}

/// The last line of what `text`, a `shell` call's result as the journal keeps it, holds of the command's own output,
/// trimmed; `None` when it keeps none. The first line is the exit's status ([`CommandEnd::status`]); a line the tool
/// added ([`is_tool_line`]) is not the command's, wherever it stands.
fn last_output_line(text: &str) -> Option<&str> {
    // R4 reason: a result that does not lead with the status line is not one this build wrote; its whole text is read.
    let output = match text.strip_prefix("exit_code: ") {
        Some(status) => status.split_once('\n').map_or("", |(_, output)| output),
        None => text,
    };
    output
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty() && !is_tool_line(line))
}

/// The event that draws a command the person ran, as a journal's `command` entry says it ended. The output is what the
/// journal holds, which is what the model read.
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

/// The counts of a request no count came for.
const UNREPORTED: Usage = Usage {
    reused: Reused::NotReported,
    completion: None,
};

/// The refusal row of an answer that did not finish, as a journal's `partial` entry names its end; `None` for a
/// cancel, which is the person's own act and closes the run with the calm stop mark instead.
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

/// The messages that put `tree`'s active path on screen (see [`replay_entries`]).
pub(crate) fn replay(tree: &Tree) -> Replay {
    let mut replay = replay_entries(tree, &tree.path());
    replay.mode = recorded_mode(tree);
    replay
}

/// The messages that put `path`, a run of one path's entries, on screen: each entry, then the off-path entries that
/// hang off it (a cancelled or cut answer, an answer tongs could not use), in the order they were written; they never
/// render to the model, but the person saw them. The clock starts at 0 at the first entry.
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
    // The `partial` entries a `cut` of this path carries: the cut draws them, at the same place.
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
    // Replayed turns are drawn as they ended: the replay ends past its last entry by the longest animation the UI
    // starts, so the live clock starts after it and the last meter is final, not filling from zero.
    if !player.out.messages.is_empty() {
        let settled = Mono(player.out.end.0.saturating_add(SETTLE_MS));
        player.out.messages.push(Msg::Tick { at: settled });
        player.out.end = settled;
    }
    player.out
}

#[cfg(test)]
mod tests;
