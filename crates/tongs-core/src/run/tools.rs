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
use crate::units::Tokens;
use crate::wire::{ToolSpecs, write_json_str};
use crate::workfolder::{GrantOutcome, WorkFolder, WorkFolderError};

pub(crate) struct SessionTools {
    toolbox: Option<Arc<Toolbox>>,
    base_work: WorkFolder,
    work: WorkFolder,
    unavailable: Vec<String>,
    names: Vec<String>,
    changed: Vec<String>,
}

impl SessionTools {
    pub(crate) fn listed(
        seat: Option<&ToolSeat>,
        names: &[String],
        work: WorkFolder,
        sight: Sight,
        window: Option<Tokens>,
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
            toolbox: Some(Arc::new(seat.set.toolbox(
                registry,
                work.clone(),
                sight,
                window,
            ))),
            base_work: work.clone(),
            work,
            unavailable: Vec::new(),
            names: names.to_vec(),
            changed: Vec::new(),
        })
    }

    pub(crate) fn opened(
        seat: Option<&ToolSeat>,
        tree: &Tree,
        work: WorkFolder,
        sight: Sight,
        window: Option<Tokens>,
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
        Self::opened_with_policies(seat, tree, &policies, work, sight, window)
    }

    pub(crate) fn opened_with_policies(
        seat: Option<&ToolSeat>,
        tree: &Tree,
        policies: &[Arc<Entry>],
        work: WorkFolder,
        sight: Sight,
        window: Option<Tokens>,
    ) -> Self {
        let header = header_specs(tree);
        let names: Vec<String> = header.iter().map(|(name, _)| name.clone()).collect();
        let Some(seat) = seat.filter(|_| !names.is_empty()) else {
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
        for (name, bytes) in &header {
            let Ok(tool) = seat.set.registry().get(name) else {
                unavailable.push(name.clone());
                continue;
            };
            if spec_bytes(tool.spec()) != bytes.get().as_bytes() {
                changed.push(name.clone());
            }
            // WHY: a header lists each name once (`listed` refused a second); one that lists a name twice keeps the first,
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
        let toolbox = seat.set.toolbox(registry, work.clone(), sight, window);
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

    pub(crate) fn unavailable(&self) -> &[String] {
        &self.unavailable
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.toolbox
            .as_ref()
            .is_some_and(|toolbox| toolbox.registry().get(name).is_ok())
    }

    pub(crate) fn names(&self) -> &[String] {
        &self.names
    }

    pub(crate) fn changed(&self) -> &[String] {
        &self.changed
    }

    pub(crate) fn toolbox(&self) -> Option<Arc<Toolbox>> {
        self.toolbox.as_ref().map(Arc::clone)
    }

    pub(crate) fn base_work(&self) -> &WorkFolder {
        &self.base_work
    }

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

    pub(crate) fn work(&self) -> &WorkFolder {
        &self.work
    }

    pub(crate) fn all_constrainable(&self) -> bool {
        self.toolbox.as_ref().is_some_and(|toolbox| {
            let registry = toolbox.registry();
            !registry.is_empty()
                && registry
                    .specs()
                    .all(|spec| registry.constrainable(spec.name().as_str()) == Some(true))
        })
    }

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

fn write_spec(out: &mut Vec<u8>, spec: &ToolSpec) {
    out.extend_from_slice(br#"{"type":"function","function":{"name":"#);
    write_json_str(out, spec.name().as_str());
    out.extend_from_slice(br#","description":"#);
    write_json_str(out, spec.description());
    out.extend_from_slice(br#","parameters":"#);
    compact_into(out, spec.schema().text());
    out.extend_from_slice(b"}}");
}

fn spec_bytes(spec: &ToolSpec) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    write_spec(&mut out, spec);
    out
}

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
