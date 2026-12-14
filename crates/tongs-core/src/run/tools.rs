//! A session's tools (design §7, §7.6): the list fixed when the session starts and kept in its header as the bytes
//! sent, the toolbox that plans, approves and runs their calls, and the "always" answers its journal holds.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::harness::ToolSeat;
use crate::entry::{Added, Entry, EntryBody, PolicyEvent};
use crate::ids::EntryId;
use crate::sight::Sight;
use crate::tools::{KeyPart, Registry, ToolError, ToolSpec, Toolbox};
use crate::tree::Tree;
use crate::wire::{ToolSpecs, write_json_str};
use crate::workfolder::{GrantOutcome, WorkFolder, WorkFolderError};

/// The tools one session lists: `None` when it lists none, and every call is then `unknown_tool`.
pub(crate) struct SessionTools {
    /// The session's registry, context and gate; shared so a run holds it while it writes the session's journal.
    toolbox: Option<Arc<Toolbox>>,
    /// The folders granted when the session started or opened, kept so branch switches rebuild
    /// dynamic folder grants from the active path alone.
    base_work: WorkFolder,
    /// The folders granted now (base plus any dynamic read-only grants on the active path).
    work: WorkFolder,
    /// The names the header lists that the harness has no tool for: they stay in the bytes sent, and their calls are
    /// answered `unknown_tool`. Empty for a session made now, whose names the harness checked.
    unavailable: Vec<String>,
    /// Every name the header lists, in its order: the tools the session was made with.
    names: Vec<String>,
    /// The names the header lists whose bytes there are not what the harness's tool of that name lists now (a server
    /// described the tool differently): the model reads the header's, and the tool's own rules are the new ones. Empty
    /// for a session made now.
    changed: Vec<String>,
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
        sight: Sight,
    ) -> Result<Self, ToolError> {
        let Some(first) = names.first() else {
            return Ok(Self {
                toolbox: None,
                base_work: work.clone(),
                work,
                unavailable: Vec::new(),
                names: Vec::new(),
                changed: Vec::new(),
            });
        };
        let Some(seat) = seat else {
            return Err(ToolError::UnknownTool {
                name: first.clone(),
                known: Vec::new(),
            });
        };
        let mut registry = Registry::new(seat.set.registry().subset());
        for name in names {
            registry.register(Arc::clone(seat.set.registry().get(name)?))?;
        }
        Ok(Self {
            toolbox: Some(Arc::new(seat.set.toolbox(registry, work.clone(), sight))),
            base_work: work.clone(),
            work,
            unavailable: Vec::new(),
            names: names.to_vec(),
            changed: Vec::new(),
        })
    }

    /// The tools of a session read from its journal: the names the active path's last header lists, each the
    /// harness has, in that order (a name it lacks stays listed in the bytes sent, and its calls are answered
    /// `unknown_tool`), with the "always" answers of the `policy` entries written on the active path given back to the
    /// gate: a grant on another branch does not hold here. The
    /// header's bytes are sent as written; nothing is rendered again.
    pub(crate) fn opened(
        seat: Option<&ToolSeat>,
        tree: &Tree,
        work: WorkFolder,
        sight: Sight,
    ) -> Self {
        let path: HashSet<EntryId> = tree
            .path_ids(tree.active_entry())
            .unwrap_or_default()
            .into_iter()
            .collect();
        let policies: Vec<Arc<Entry>> = tree
            .resident_entries()
            .filter(|entry| {
                matches!(
                    &entry.body,
                    EntryBody::Policy(policy)
                        if matches!(
                            policy.event,
                            PolicyEvent::Always { .. } | PolicyEvent::GrantDir { .. }
                        )
                ) && entry.parent.is_some_and(|parent| path.contains(&parent))
            })
            .cloned()
            .collect();
        Self::opened_with_policies(seat, tree, &policies, work, sight)
    }

    /// [`SessionTools::opened`] using an explicit slice of active-path `policy(always)` entries (reloaded on demand
    /// across shedding during branch moves and engine switches).
    pub(crate) fn opened_with_policies(
        seat: Option<&ToolSeat>,
        tree: &Tree,
        policies: &[Arc<Entry>],
        work: WorkFolder,
        sight: Sight,
    ) -> Self {
        let header = header_specs(tree);
        let names: Vec<String> = header.iter().map(|(name, _)| name.clone()).collect();
        let Some(seat) = seat.filter(|_| !names.is_empty()) else {
            // No toolset here: every name the header lists is one this session cannot call.
            return Self {
                toolbox: None,
                base_work: work.clone(),
                work,
                unavailable: names.clone(),
                names,
                changed: Vec::new(),
            };
        };
        let mut registry = Registry::new(seat.set.registry().subset());
        let mut unavailable = Vec::new();
        let mut changed = Vec::new();
        // A name the harness lacks is left out: its calls are `unknown_tool`.
        for (name, bytes) in &header {
            let Ok(tool) = seat.set.registry().get(name) else {
                unavailable.push(name.clone());
                continue;
            };
            if spec_bytes(tool.spec()) != bytes.get().as_bytes() {
                changed.push(name.clone());
            }
            // A header lists each name once (`listed` refused a second); one that lists a name twice keeps the first,
            // which is what refusing the second leaves.
            registry.register(Arc::clone(tool)).unwrap_or_default();
        }
        let base_work = work;
        let mut work = base_work.clone();
        for entry in policies {
            if let EntryBody::Policy(policy) = &entry.body
                && let PolicyEvent::GrantDir { added } = &policy.event
                && let Ok(GrantOutcome::Granted { folder, .. }) =
                    work.grant_read_only(Path::new(added.path.as_str()))
            {
                work = folder;
            }
        }
        let toolbox = seat.set.toolbox(registry, work.clone(), sight);
        for entry in policies {
            if let EntryBody::Policy(policy) = &entry.body
                && let PolicyEvent::Always { key, .. } = &policy.event
                && let Some(part) = KeyPart::parse(key)
            {
                toolbox.gate().restore(part);
            }
        }
        Self {
            toolbox: Some(Arc::new(toolbox)),
            base_work,
            work,
            unavailable,
            names,
            changed,
        }
    }

    /// The names the session's header lists and the harness has no tool for, in the header's order.
    pub(crate) fn unavailable(&self) -> &[String] {
        &self.unavailable
    }

    /// Whether the session lists the tool `name` and the harness has it: a call of it can run.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.toolbox
            .as_ref()
            .is_some_and(|toolbox| toolbox.registry().get(name).is_ok())
    }

    /// Every name the session's header lists, in its order.
    pub(crate) fn names(&self) -> &[String] {
        &self.names
    }

    /// The names the header lists whose bytes differ from what the harness's tool of that name lists now.
    pub(crate) fn changed(&self) -> &[String] {
        &self.changed
    }

    /// The toolbox, when the session lists tools.
    pub(crate) fn toolbox(&self) -> Option<Arc<Toolbox>> {
        self.toolbox.as_ref().map(Arc::clone)
    }

    /// The folders granted when the session started or opened.
    pub(crate) fn base_work(&self) -> &WorkFolder {
        &self.base_work
    }

    /// Grants `dir` read-only on top of the session's active folders, returning `Some(added)` when
    /// a new root was added so the caller can journal [`PolicyEvent::GrantDir`].
    pub(crate) fn grant_read_only(&mut self, dir: &Path) -> Result<Option<Added>, WorkFolderError> {
        match self.work.grant_read_only(dir)? {
            GrantOutcome::AlreadyCovered => Ok(None),
            GrantOutcome::Granted { folder, added } => {
                if let Some(toolbox) = &self.toolbox {
                    self.toolbox = Some(Arc::new(toolbox.with_work(folder.clone())));
                }
                self.work = folder;
                Ok(Some(added))
            }
        }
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
            write_spec(&mut out, spec);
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

/// One tool as the header lists it: `{"type":"function","function":{"name":…,"description":…,"parameters":…}}`, the
/// schema as its author wrote it with the whitespace between tokens left out.
fn write_spec(out: &mut Vec<u8>, spec: &ToolSpec) {
    out.extend_from_slice(br#"{"type":"function","function":{"name":"#);
    write_json_str(out, spec.name().as_str());
    out.extend_from_slice(br#","description":"#);
    write_json_str(out, spec.description());
    out.extend_from_slice(br#","parameters":"#);
    compact_into(out, spec.schema().text());
    out.extend_from_slice(b"}}");
}

/// The bytes [`write_spec`] writes for `spec`.
fn spec_bytes(spec: &ToolSpec) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    write_spec(&mut out, spec);
    out
}

/// The name a header's tool has: its `function.name`.
#[derive(Deserialize)]
struct Listed<'a> {
    #[serde(borrow)]
    function: Function<'a>,
}

#[derive(Deserialize)]
struct Function<'a> {
    #[serde(borrow)]
    name: Cow<'a, str>,
}

/// The tools of the active path's last header, in its order, each its name and the bytes of its entry; empty when the
/// header lists none or its bytes do not read as a list of functions (an entry with no name is left out).
fn header_specs(tree: &Tree) -> Vec<(String, Box<RawValue>)> {
    let tools = tree.active_header().and_then(|entry| match &entry.body {
        EntryBody::Header(header) => header.tools.clone(),
        EntryBody::User(_)
        | EntryBody::Command(_)
        | EntryBody::Note(_)
        | EntryBody::Hook(_)
        | EntryBody::Cut(_)
        | EntryBody::Assistant(_)
        | EntryBody::Tool(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_)
        | EntryBody::Policy(_) => None,
    });
    let Some(tools) = tools else {
        return Vec::new();
    };
    let Ok(entries) = serde_json::from_str::<Vec<Box<RawValue>>>(tools.as_json()) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter_map(|bytes| {
            let listed: Listed<'_> = serde_json::from_str(bytes.get()).ok()?;
            let name = listed.function.name.into_owned();
            Some((name, bytes))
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
