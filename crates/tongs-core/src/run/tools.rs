//! A session's tools (design §7, §7.6): the list fixed when the session starts and kept in its header as the bytes
//! sent, the toolbox that plans, approves and runs their calls, and the "always" answers its journal holds.

use std::collections::HashSet;
use std::sync::Arc;

use super::harness::ToolSeat;
use crate::entry::{EntryBody, PolicyEvent};
use crate::ids::EntryId;
use crate::tools::{KeyPart, Registry, ToolError, Toolbox};
use crate::tree::Tree;
use crate::wire::{ToolSpecs, write_json_str};
use crate::workfolder::WorkFolder;

/// The tools one session lists: `None` when it lists none, and every call is then `unknown_tool`.
pub(crate) struct SessionTools {
    /// The session's registry, context and gate; shared so a run holds it while it writes the session's journal.
    toolbox: Option<Arc<Toolbox>>,
    /// The folders granted, kept to make the toolbox again after a repair.
    work: WorkFolder,
    /// The names the header lists that the harness has no tool for: they stay in the bytes sent, and their calls are
    /// answered `unknown_tool`. Empty for a session made now, whose names the harness checked.
    unavailable: Vec<String>,
}

impl SessionTools {
    /// The tools of a new session: `names`, in that order, out of the harness's.
    ///
    /// # Errors
    ///
    /// [`ToolError::UnknownTool`] for a name the harness lacks; [`ToolError::DuplicateTool`] for one listed twice.
    pub(crate) fn listed(
        seat: Option<&ToolSeat>,
        names: &[String],
        work: WorkFolder,
    ) -> Result<Self, ToolError> {
        let Some(first) = names.first() else {
            return Ok(Self {
                toolbox: None,
                work,
                unavailable: Vec::new(),
            });
        };
        let Some(seat) = seat else {
            return Err(ToolError::UnknownTool {
                name: first.clone(),
            });
        };
        let mut registry = Registry::new(seat.set.registry().subset());
        for name in names {
            registry.register(Arc::clone(seat.set.registry().get(name)?))?;
        }
        Ok(Self {
            toolbox: Some(Arc::new(seat.set.toolbox(registry, work.clone()))),
            work,
            unavailable: Vec::new(),
        })
    }

    /// The tools of a session read from its journal: the names the active path's last header lists, each the
    /// harness has, in that order (a name it lacks stays listed in the bytes sent, and its calls are answered
    /// `unknown_tool`), with the "always" answers of the `policy` entries written on the active path given back to the
    /// gate: a grant on another branch does not hold here. The
    /// header's bytes are sent as written; nothing is rendered again.
    pub(crate) fn opened(seat: Option<&ToolSeat>, tree: &Tree, work: WorkFolder) -> Self {
        let names = header_names(tree);
        let Some(seat) = seat.filter(|_| !names.is_empty()) else {
            // No toolset here: every name the header lists is one this session cannot call.
            return Self {
                toolbox: None,
                work,
                unavailable: names,
            };
        };
        let mut registry = Registry::new(seat.set.registry().subset());
        let mut unavailable = Vec::new();
        // A name the harness lacks is left out: its calls are `unknown_tool`.
        for name in &names {
            let Ok(tool) = seat.set.registry().get(name) else {
                unavailable.push(name.clone());
                continue;
            };
            // A header lists each name once (`listed` refused a second); one that lists a name twice keeps the first,
            // which is what refusing the second leaves.
            registry.register(Arc::clone(tool)).unwrap_or_default();
        }
        let toolbox = seat.set.toolbox(registry, work.clone());
        // A grant holds on the branch it was given on (design §3.3, §7.3): a `policy` entry hangs off the entry that
        // was the active head's when it was written, so the grants of the active path are those whose parent is on it.
        let path: HashSet<EntryId> = tree.path().iter().map(|entry| entry.id).collect();
        for entry in tree.entries() {
            if let EntryBody::Policy(policy) = &entry.body
                && let PolicyEvent::Always { key, .. } = &policy.event
                && entry.parent.is_some_and(|parent| path.contains(&parent))
                && let Some(part) = KeyPart::parse(key)
            {
                toolbox.gate().restore(part);
            }
        }
        Self {
            toolbox: Some(Arc::new(toolbox)),
            work,
            unavailable,
        }
    }

    /// The names the session's header lists and the harness has no tool for, in the header's order.
    pub(crate) fn unavailable(&self) -> &[String] {
        &self.unavailable
    }

    /// The toolbox, when the session lists tools.
    pub(crate) fn toolbox(&self) -> Option<Arc<Toolbox>> {
        self.toolbox.as_ref().map(Arc::clone)
    }

    /// The folders granted.
    pub(crate) fn work(&self) -> &WorkFolder {
        &self.work
    }

    /// Whether the engine can constrain a call to every listed tool, so the unreadable-call retry may force a call
    /// with `tool_choice: "required"` (design §6.3, §7.2).
    pub(crate) fn all_constrainable(&self) -> bool {
        self.toolbox.as_ref().is_some_and(|toolbox| {
            let registry = toolbox.registry();
            !registry.is_empty()
                && registry
                    .specs()
                    .all(|spec| registry.constrainable(spec.name().as_str()) == Some(true))
        })
    }

    /// The header's `tools`: `{"type":"function","function":{"name":…,"description":…,"parameters":…}}` a tool, in
    /// the list's order, each schema as its author wrote it with the whitespace between tokens left out (a journal
    /// line holds no line break); `None` for a session that lists none, whose header has no `tools` key.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the bytes are not a JSON array (a build defect: each schema parsed when its tool
    /// was made).
    pub(crate) fn specs(&self) -> Result<Option<ToolSpecs>, ToolError> {
        let Some(toolbox) = &self.toolbox else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(1024);
        out.push(b'[');
        for (at, spec) in toolbox.registry().specs().enumerate() {
            if at > 0 {
                out.push(b',');
            }
            out.extend_from_slice(br#"{"type":"function","function":{"name":"#);
            write_json_str(&mut out, spec.name().as_str());
            out.extend_from_slice(br#","description":"#);
            write_json_str(&mut out, spec.description());
            out.extend_from_slice(br#","parameters":"#);
            compact_into(&mut out, spec.schema().text());
            out.extend_from_slice(b"}}");
        }
        out.push(b']');
        let text = String::from_utf8_lossy(&out);
        ToolSpecs::from_json(&text)
            .map(Some)
            .map_err(|error| ToolError::BadSchema {
                tool: "tools".to_owned(),
                at: String::new(),
                detail: error.to_string(),
            })
    }
}

/// The tool names of the active path's last header, in its order; empty when it lists none or its bytes do not read
/// as a list of functions.
fn header_names(tree: &Tree) -> Vec<String> {
    let tools = tree
        .path()
        .iter()
        .rev()
        .find_map(|entry| match &entry.body {
            EntryBody::Header(header) => Some(header.tools.clone()),
            EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_) => None,
        });
    let Some(Some(tools)) = tools else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(specs)) = serde_json::from_str(tools.as_json()) else {
        return Vec::new();
    };
    specs
        .iter()
        .filter_map(|spec| {
            spec.pointer("/function/name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

/// Appends `json` with the whitespace between its tokens left out; strings are copied byte for byte.
fn compact_into(out: &mut Vec<u8>, json: &str) {
    let mut in_string = false;
    let mut escaped = false;
    for &byte in json.as_bytes() {
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if !matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
            in_string = byte == b'"';
            out.push(byte);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacting_leaves_strings_whole_and_drops_whitespace_between_tokens() {
        let mut out = Vec::new();
        compact_into(
            &mut out,
            "{\n  \"a b\": [ 1, \"x\\\" y\" ],\r\n\t\"c\" : {}\n}",
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"a b":[1,"x\" y"],"c":{}}"#,
            "spaces inside strings, an escaped quote among them, stay; every other space goes"
        );
    }
}
