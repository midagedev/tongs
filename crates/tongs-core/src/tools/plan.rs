//! Plans and their effects: what a call will do, listed before it does it, for the approval hook and the work-folder
//! limit to read (design §7.1, §7.2).

use std::collections::BTreeSet;
use std::fmt;

use super::error::ToolError;
use super::name::ToolName;
use crate::mcp::{McpToolName, ServerName};
use crate::memory::Scope;
use crate::workfolder::WorkPath;

/// What a call of the memory tools does to a notes file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryAct {
    /// Adds one line (`remember`).
    Save,
    /// Removes one line (`forget`).
    Forget,
}

/// The class an "always" for opening pages is kept under (`host:page:browser`).
const BROWSER_CLASS: &str = "browser";

/// One thing a call will do. Paths are [`WorkPath`]s, so each was resolved under a granted root before the plan existed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Reads a file or a directory.
    Read(WorkPath),
    /// Creates or changes a file.
    Write(WorkPath),
    /// Moves a file or a directory.
    Move {
        /// What moves.
        from: WorkPath,
        /// Where it goes.
        to: WorkPath,
    },
    /// Talks to a host over the network.
    Network {
        /// The host name.
        host: String,
    },
    /// Starts a process.
    Process {
        /// The command text exactly as received.
        command: String,
        /// The directory it starts in.
        cwd: WorkPath,
    },
    /// Opens a page in a headless browser: the page's scripts run there, and may reach the network.
    Browser {
        /// The page: a path of the work folder as shown, or a local web address.
        page: String,
    },
    /// Something only the host can judge (a desktop or app action), named by its class.
    Host {
        /// The class of action.
        class: String,
    },
    /// Calls a tool of an MCP server: whatever the server does with it is out of tongs's sight, so it asks every
    /// time unless an "always" covers this tool of this server.
    Mcp {
        /// The server.
        server: ServerName,
        /// The tool's own name on it.
        tool: McpToolName,
    },
    /// Adds a line to a notes file, or removes one: a file outside the work folder that the person owns and that later
    /// sessions start with (design §7.7). It is a write for the modes (`edits` lets it through, `plan` bars it) and it
    /// offers no "always": the call names its file and its line, and the person answers each.
    Memory {
        /// Whether the call adds or removes.
        act: MemoryAct,
        /// Which notes file.
        scope: Scope,
        /// The file as a person reads it.
        file: String,
        /// The note's text, as sent: at most [`crate::memory::LINE_MAX`] bytes.
        text: String,
    },
    /// Reads a named skill's `SKILL.md` and grants read-only access to its folder.
    Skill {
        /// The skill name requested.
        name: String,
    },
}

impl Effect {
    /// One line a person reads in an approval prompt: what, and exactly which.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Read(path) => format!("read {}", path.shown()),
            Self::Write(path) => format!("write {}", path.shown()),
            Self::Move { from, to } => format!("move {} to {}", from.shown(), to.shown()),
            Self::Network { host } => format!("network access to {host}"),
            Self::Process { command, cwd } => format!("run {command:?} in {}", cwd.shown()),
            Self::Browser { page } => {
                format!("open {page} in a headless browser, running its scripts")
            }
            Self::Host { class } => format!("host action {class}"),
            Self::Mcp { server, tool } => format!("call {tool} on MCP server {server}"),
            Self::Memory {
                act: MemoryAct::Save,
                scope,
                file,
                text,
            } => format!("save the note {text:?} in the notes {scope} ({file})"),
            Self::Memory {
                act: MemoryAct::Forget,
                scope,
                file,
                text,
            } => format!("remove the note {text:?} from the notes {scope} ({file})"),
            Self::Skill { name } => format!("load skill {name}"),
        }
    }

    /// Whether the effect is more than a read: every kind but [`Effect::Read`]. The one owner of the question: the loop
    /// writes such a call ahead (design §3.3, D13) and plan mode refuses it.
    #[must_use]
    pub const fn is_beyond_reading(&self) -> bool {
        match self {
            Self::Read(_) | Self::Skill { .. } => false,
            Self::Write(_)
            | Self::Move { .. }
            | Self::Network { .. }
            | Self::Process { .. }
            | Self::Browser { .. }
            | Self::Host { .. }
            | Self::Mcp { .. }
            | Self::Memory { .. } => true,
        }
    }

    /// What an "always" for this effect covers, inside `tool`'s calls.
    fn key_parts(&self, tool: &ToolName) -> Vec<KeyPart> {
        match self {
            Self::Read(path) => vec![KeyPart::Read {
                tool: tool.clone(),
                root: path.root_path().to_owned(),
            }],
            Self::Write(path) => vec![KeyPart::Write {
                tool: tool.clone(),
                root: path.root_path().to_owned(),
            }],
            Self::Move { from, to } => vec![
                KeyPart::Write {
                    tool: tool.clone(),
                    root: from.root_path().to_owned(),
                },
                KeyPart::Write {
                    tool: tool.clone(),
                    root: to.root_path().to_owned(),
                },
            ],
            Self::Network { host } => vec![KeyPart::Network {
                tool: tool.clone(),
                host: host.clone(),
            }],
            Self::Process { command, .. } => vec![KeyPart::Process {
                command: command.clone(),
            }],
            // One part for every page: an "always" lets the tool open pages, as the person read it in the prompt.
            Self::Browser { .. } => vec![KeyPart::Host {
                tool: tool.clone(),
                class: BROWSER_CLASS.to_owned(),
            }],
            Self::Host { class } => vec![KeyPart::Host {
                tool: tool.clone(),
                class: class.clone(),
            }],
            Self::Mcp { server, tool } => vec![KeyPart::Mcp {
                server: server.clone(),
                tool: tool.clone(),
            }],
            // No part: each call names its file and its line, so an "always" would cover lines nobody read.
            Self::Memory { .. } | Self::Skill { .. } => Vec::new(),
        }
    }
}

/// One thing an "always" covers (design §7.3): the exact command string for a process, never a prefix or a pattern;
/// the tool and the granted root for a write or a move; the tool and the host for the network; one tool of one server
/// for MCP.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyPart {
    /// Reads of one tool inside one root.
    Read {
        /// The tool.
        tool: ToolName,
        /// The granted root, as an absolute path.
        root: String,
    },
    /// Writes and moves of one tool inside one root.
    Write {
        /// The tool.
        tool: ToolName,
        /// The granted root, as an absolute path.
        root: String,
    },
    /// One host reached by one tool.
    Network {
        /// The tool.
        tool: ToolName,
        /// The host name.
        host: String,
    },
    /// One command, spelled exactly.
    Process {
        /// The command text.
        command: String,
    },
    /// One class of host action by one tool.
    Host {
        /// The tool.
        tool: ToolName,
        /// The class.
        class: String,
    },
    /// Calls of one tool of one MCP server.
    Mcp {
        /// The server.
        server: ServerName,
        /// The tool's own name on it.
        tool: McpToolName,
    },
}

impl KeyPart {
    /// Reads back the text [`KeyPart`]'s `Display` writes (`process:<command>`, `write:<tool>:<root>`,
    /// `mcp:<server>:<tool>`, ...), as a `policy` entry keeps it; `None` for any other text. A tool name and a server
    /// name hold no `:`, so the text after the tool is the root, host or class whole, and a command is everything after
    /// `process:`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (kind, rest) = text.split_once(':')?;
        if kind == "process" {
            return Some(Self::Process {
                command: rest.to_owned(),
            });
        }
        let (owner, what) = rest.split_once(':')?;
        if kind == "mcp" {
            let server = ServerName::new(owner).ok()?;
            let tool = McpToolName::new(&server, what).ok()?;
            return Some(Self::Mcp { server, tool });
        }
        let tool = ToolName::new(owner).ok()?;
        let what = what.to_owned();
        match kind {
            "read" => Some(Self::Read { tool, root: what }),
            "write" => Some(Self::Write { tool, root: what }),
            "network" => Some(Self::Network { tool, host: what }),
            "host" => Some(Self::Host { tool, class: what }),
            _ => None,
        }
    }
}

impl fmt::Display for KeyPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { tool, root } => write!(f, "read:{tool}:{root}"),
            Self::Write { tool, root } => write!(f, "write:{tool}:{root}"),
            Self::Network { tool, host } => write!(f, "network:{tool}:{host}"),
            Self::Process { command } => write!(f, "process:{command}"),
            Self::Host { tool, class } => write!(f, "host:{tool}:{class}"),
            Self::Mcp { server, tool } => write!(f, "mcp:{server}:{tool}"),
        }
    }
}

/// What an "always" answer covers: a sorted set of [`KeyPart`]s, so the same plan always writes the same key (R23).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlwaysKey(BTreeSet<KeyPart>);

impl AlwaysKey {
    /// The key of `effects` inside `tool`'s calls.
    pub(crate) fn of<'a>(tool: &ToolName, effects: impl IntoIterator<Item = &'a Effect>) -> Self {
        Self(
            effects
                .into_iter()
                .flat_map(|effect| effect.key_parts(tool))
                .collect(),
        )
    }

    /// The parts, in their fixed order.
    pub fn parts(&self) -> impl Iterator<Item = &KeyPart> {
        self.0.iter()
    }

    /// Whether the key covers nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for AlwaysKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for part in &self.0 {
            if !first {
                f.write_str("; ")?;
            }
            first = false;
            write!(f, "{part}")?;
        }
        Ok(())
    }
}

/// What a tool will do for one call, decided from the model's arguments and no side effect: the arguments as received
/// (a run reads them again) and the effects the approval hook and the work-folder limit judge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    tool: ToolName,
    arguments: String,
    effects: Vec<Effect>,
}

impl Plan {
    /// The error for this plan in a tool that did not make it: its effects are not the shape that tool plans.
    pub(crate) fn foreign(&self) -> ToolError {
        ToolError::BadArguments {
            tool: self.tool().to_string(),
            detail: "the plan was not made by this tool".to_owned(),
        }
    }

    /// A plan of `tool`'s call with `arguments`, as received, and its `effects`.
    #[must_use]
    pub fn new(tool: ToolName, arguments: &str, effects: Vec<Effect>) -> Self {
        Self {
            tool,
            arguments: arguments.to_owned(),
            effects,
        }
    }

    /// The tool the call is for.
    #[must_use]
    pub fn tool(&self) -> &ToolName {
        &self.tool
    }

    /// The arguments exactly as the server sent them (R24).
    #[must_use]
    pub fn arguments(&self) -> &str {
        &self.arguments
    }

    /// The effects, in the order the tool lists them.
    #[must_use]
    pub fn effects(&self) -> &[Effect] {
        &self.effects
    }

    /// Names what an "always" answer to this plan covers (design §7.2, §7.3).
    #[must_use]
    pub fn always_key(&self) -> AlwaysKey {
        AlwaysKey::of(&self.tool, &self.effects)
    }
}
