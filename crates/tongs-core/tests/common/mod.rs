#![cfg(test)]

use tongs_core::clock::{Clock, FixedClock};
use tongs_core::digest::PrefixDigest;
use tongs_core::engine::{Answer, Call, CallId, EngineId, ModelName, ToolName};
use tongs_core::entry::{
    AssistantEntry, Entry, EntryBody, Folder, HeaderEntry, Origin, Sent, ToolEntry, ToolResult,
    UserEntry, Why,
};
use tongs_core::ids::{EntryId, Ids, SeqIds};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::units::{Tokens, UnixMillis};
use tongs_core::wire::{RequestFields, WireProfile};

pub(crate) struct PathBuilder {
    pub(crate) ids: SeqIds,
    pub(crate) clock: FixedClock,
    pub(crate) tip: Option<EntryId>,
}

impl PathBuilder {
    pub(crate) fn new() -> Self {
        Self {
            ids: SeqIds::new(),
            clock: FixedClock::new(UnixMillis::new(1_765_000_000_000)),
            tip: None,
        }
    }

    pub(crate) fn entry(&mut self, parent: Option<EntryId>, body: EntryBody) -> Entry {
        Entry {
            id: self.ids.entry(),
            parent,
            at: self.clock.now(),
            body,
        }
    }

    pub(crate) fn path(&mut self, body: EntryBody) -> Entry {
        let entry = self.entry(self.tip, body);
        self.tip = Some(entry.id);
        entry
    }
}

pub(crate) fn header(system: &str) -> EntryBody {
    EntryBody::Header(HeaderEntry {
        system: system.into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why: Why::Start,
        folder: Folder::Unrecorded,
    })
}

pub(crate) fn user(text: &str) -> EntryBody {
    EntryBody::User(UserEntry {
        text: text.into(),
        origin: Origin::Typed,
        image: None,
    })
}

pub(crate) fn engine() -> EngineId {
    EngineId {
        backend: "fake".into(),
        served_model: ModelName::new("m"),
        fingerprint: "unknown".into(),
    }
}

pub(crate) fn sent() -> Sent {
    Sent {
        digest: PrefixDigest::from_bytes([7; 32]),
        messages: 2,
        engine: engine(),
        fields: RequestFields::model(ModelName::new("m")),
    }
}

pub(crate) fn assistant(text: &str, calls: &[&str]) -> EntryBody {
    EntryBody::Assistant(AssistantEntry {
        answer: Answer {
            text: text.into(),
            reasoning: String::new(),
            calls: calls
                .iter()
                .map(|id| Call {
                    id: CallId::new(*id),
                    name: ToolName::new("read"),
                    arguments: format!(r#"{{"path":"{id}.txt"}}"#),
                })
                .collect(),
            finish: Some(
                if calls.is_empty() {
                    "stop"
                } else {
                    "tool_calls"
                }
                .into(),
            ),
        },
        request: sent(),
        usage: Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(10),
                cached: Tokens::new(8),
            },
            completion: Some(Tokens::new(3)),
        },
        speed: None,
        verdict: Verdict::NoFloor,
        model: None,
    })
}

pub(crate) fn tool(call: &str, text: &str) -> EntryBody {
    EntryBody::Tool(ToolEntry {
        call: CallId::new(call),
        result: ToolResult::output(text),
    })
}
