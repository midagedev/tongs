//! A reopened session's transcript, replayed from its journal into the UI (design §11.4: resume is the same function
//! over the journal). The active path is turned into the messages a person would have seen: each typed prompt as if
//! typed and sent, each answer as its deltas, its meter and its end, each call as its row.
//!
//! Time comes from the journal: every entry is played at its own instant (`at`, the clock seat's), counted from the
//! session's first entry, so a call's row shows how long it really ran: from its `started` entry, or for a call that
//! only read, from the entry before it. The live clock goes on from the last of these instants.
//!
//! A call a dead run left `started` was answered `interrupted` by the repair at open; its row closes as interrupted
//! and a refusal row says its effect is unknown.

use std::sync::Arc;

use serde_json::Value;
use tongs_core::engine::{Answer, CallId};
use tongs_core::entry::{Class, Entry, EntryBody, Origin, ToolResult};
use tongs_core::ids::EntryId;
use tongs_core::tree::Tree;
use tongs_tui::{Key, KeyCode, Mono, Msg, UiEvent};

use super::map::{meter, partial_end, unreadable};

/// The transcript's messages, and the UI instant its last one was played at (the live clock starts after it).
#[derive(Debug, Default)]
pub(crate) struct Replay {
    /// The messages, in order.
    pub(crate) messages: Vec<Msg>,
    /// The instant of the last.
    pub(crate) end: Mono,
}

/// A call of the answer being replayed.
struct Call {
    id: CallId,
    tool: String,
    /// What its row shows beside the tool: the command, or the path.
    detail: Option<String>,
}

/// What a call's argument string says its row shows: the command of a `shell` call, else the path it names (`path`,
/// or a move's `from`); `None` when it names neither. A view only; the arguments themselves are never rewritten (R24).
pub(crate) fn call_view(tool: &str, arguments: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(arguments).ok()?;
    let field = |name: &str| parsed.get(name).and_then(Value::as_str).map(str::to_owned);
    if tool == "shell" {
        return field("command");
    }
    field("path").or_else(|| field("from"))
}

/// The replay being built.
struct Player<'a> {
    tree: &'a Tree,
    /// The session's first instant, in the clock seat's milliseconds.
    origin: u64,
    out: Replay,
    /// The calls of the last answer.
    calls: Vec<Call>,
    /// The id the next row gets.
    next: u64,
    /// The last entry's instant.
    last: Option<u64>,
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

    /// An answer's text and reasoning.
    fn answer(&mut self, answer: &Answer) {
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
        self.calls = answer
            .calls
            .iter()
            .map(|call| Call {
                id: call.id.clone(),
                tool: call.name.as_str().to_owned(),
                detail: call_view(call.name.as_str(), &call.arguments),
            })
            .collect();
    }

    /// When the call `call` of the answer `answer` began to run: its `started` entry's instant when it had an effect,
    /// else the instant of the entry before its result.
    fn began(&self, answer: Option<EntryId>, call: &CallId) -> u64 {
        let started = answer.and_then(|answer| {
            self.tree
                .entries()
                .iter()
                .find(|entry| {
                    matches!(&entry.body, EntryBody::Started(mark) if mark.entry == answer && &mark.call == call)
                })
                .map(|entry| entry.at.get())
        });
        started.or(self.last).unwrap_or(self.origin)
    }

    /// A call's result.
    fn tool(&mut self, call_id: &CallId, result: &ToolResult, at: u64, answer: Option<EntryId>) {
        let call = self.calls.iter().find(|call| &call.id == call_id);
        let (tool, detail) = call.map_or_else(
            || (format!("call {}", call_id.as_str()), None),
            |call| (call.tool.clone(), call.detail.clone()),
        );
        let what = match &detail {
            Some(detail) => format!("{tool} {detail}"),
            None => tool.clone(),
        };
        let ran = matches!(result, ToolResult::Output { .. } | ToolResult::Interrupted)
            || (matches!(result, ToolResult::Cancelled)
                && answer.is_some_and(|answer| self.tree.started(answer, call_id)));
        if !ran {
            match result {
                ToolResult::Error { name, .. } => self.event(UiEvent::Refusal {
                    reason: format!("{}: {what}", name.as_str()),
                    next_step: "the model was told why".to_owned(),
                }),
                ToolResult::Rejected { why } => self.event(UiEvent::Refusal {
                    reason: format!("rejected: {what}"),
                    next_step: why.as_ref().map_or_else(
                        || "the model was told".to_owned(),
                        |why| format!("the model was told: {why}"),
                    ),
                }),
                ToolResult::Output { .. }
                | ToolResult::Cancelled
                | ToolResult::NotRun
                | ToolResult::Interrupted => {}
            }
            return;
        }
        self.next += 1;
        let id = self.next;
        let began = self.began(answer, call_id);
        self.at(began);
        self.event(UiEvent::ToolStarted {
            id,
            name: tool,
            command: detail,
        });
        self.at(at);
        match result {
            ToolResult::Output { exit, .. } => {
                self.event(UiEvent::ToolFinished { id, exit: *exit });
            }
            ToolResult::Interrupted => {
                self.event(UiEvent::TurnEnded);
                self.event(UiEvent::Refusal {
                    reason: format!("interrupted: {what} was running when its run ended"),
                    next_step: "its effect is unknown: look at the work folder before asking again"
                        .to_owned(),
                });
            }
            ToolResult::Cancelled
            | ToolResult::Error { .. }
            | ToolResult::Rejected { .. }
            | ToolResult::NotRun => self.event(UiEvent::TurnEnded),
        }
    }

    /// One entry of the path.
    fn entry(&mut self, entry: &Arc<Entry>, answer: &mut Option<EntryId>) {
        let at = entry.at.get();
        match &entry.body {
            EntryBody::User(user) => {
                if user.origin == Origin::Typed {
                    self.at(at);
                    // The prompt is echoed as the composer echoes a send: the UI must be idle to take it.
                    self.event(UiEvent::TurnEnded);
                    self.out.messages.push(Msg::Paste {
                        text: user.text.clone(),
                    });
                    self.out.messages.push(Msg::Key(Key::plain(KeyCode::Enter)));
                }
            }
            EntryBody::Assistant(assistant) => {
                self.at(at);
                self.event(UiEvent::TurnStarted);
                self.answer(&assistant.answer);
                if let Some(usage) = meter(&assistant.usage, &assistant.verdict) {
                    self.event(usage);
                }
                self.event(UiEvent::TurnEnded);
                *answer = Some(entry.id);
            }
            EntryBody::Partial(partial) => {
                self.at(at);
                self.event(UiEvent::TurnStarted);
                self.answer(&partial.answer);
                self.event(UiEvent::TurnEnded);
                self.event(partial_end(&partial.ended));
            }
            EntryBody::Refused(refused) => {
                self.at(at);
                self.event(UiEvent::TurnEnded);
                self.event(unreadable(
                    &refused.error,
                    "tongs asked the model once more",
                ));
            }
            EntryBody::Tool(tool) => self.tool(&tool.call, &tool.result, at, *answer),
            EntryBody::Header(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_) => {}
        }
        self.last = Some(at);
    }
}

/// The messages that put `tree`'s active path on screen (see [`replay_entries`]).
pub(crate) fn replay(tree: &Tree) -> Replay {
    replay_entries(tree, &tree.path())
}

/// The messages that put `path`, a run of one path's entries, on screen: each entry, then the off-path entries that
/// hang off it (a cancelled or cut answer, an answer tongs could not use), in the order they were written; they never
/// render to the model, but the person saw them. The clock starts at 0 at the first entry.
pub(crate) fn replay_entries(tree: &Tree, path: &[Arc<Entry>]) -> Replay {
    let origin = path.first().map_or(0, |entry| entry.at.get());
    let mut player = Player {
        tree,
        origin,
        out: Replay::default(),
        calls: Vec::new(),
        next: 0,
        last: None,
    };
    let mut answer = None;
    for entry in path {
        player.entry(entry, &mut answer);
        for off in tree
            .entries()
            .iter()
            .filter(|off| off.parent == Some(entry.id) && off.kind().class() == Class::OffPath)
        {
            player.entry(off, &mut answer);
        }
    }
    player.event(UiEvent::TurnEnded);
    player.out
}

#[cfg(test)]
mod tests;
