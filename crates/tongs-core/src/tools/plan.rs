use std::collections::BTreeSet;
use std::fmt;

use super::error::ToolError;
use super::name::ToolName;
use crate::mcp::{McpToolName, ServerName};
use crate::memory::Scope;
use crate::workfolder::WorkPath;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryAct {
    Save,
    Forget,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Runs {
    #[default]
    Foreground,
    Background,
    Kept,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Read(WorkPath),
    ReadOutside(WorkPath),
    Write(WorkPath),
    Network {
        host: String,
    },
    Process {
        command: String,
        cwd: WorkPath,
        runs: Runs,
    },
    Host {
        class: String,
    },
    Mcp {
        server: ServerName,
        tool: McpToolName,
    },
    Memory {
        act: MemoryAct,
        scope: Scope,
        file: String,
        text: String,
    },
    Skill {
        name: String,
    },
}

impl Effect {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Read(path) => format!("read {}", path.shown()),
            Self::ReadOutside(path) => format!("read {} outside the work folder", path.shown()),
            Self::Write(path) => format!("write {}", path.shown()),
            Self::Network { host } => format!("network access to {host}"),
            Self::Process { command, cwd, runs } => {
                let how = match runs {
                    Runs::Foreground => "",
                    Runs::Background => " as a background job",
                    Runs::Kept => " as a job that keeps running after tongs ends",
                };
                format!("run {command:?} in {}{how}", cwd.shown())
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

    #[must_use]
    pub const fn is_beyond_reading(&self) -> bool {
        match self {
            Self::Read(_) | Self::ReadOutside(_) | Self::Skill { .. } => false,
            Self::Write(_)
            | Self::Network { .. }
            | Self::Process { .. }
            | Self::Host { .. }
            | Self::Mcp { .. }
            | Self::Memory { .. } => true,
        }
    }

    #[must_use]
    pub const fn runs_in_plan_mode(&self) -> bool {
        !self.is_beyond_reading() && !matches!(self, Self::ReadOutside(_))
    }

    fn key_parts(&self, tool: &ToolName) -> Vec<KeyPart> {
        match self {
            Self::Read(path) => vec![KeyPart::Read {
                tool: tool.clone(),
                root: path.root_path().to_owned(),
            }],
            Self::ReadOutside(path) => vec![KeyPart::ReadOutside {
                tool: tool.clone(),
                path: path.shown().to_owned(),
            }],
            Self::Write(path) => vec![KeyPart::Write {
                tool: tool.clone(),
                root: path.root_path().to_owned(),
            }],
            Self::Network { host } => vec![KeyPart::Network {
                tool: tool.clone(),
                host: host.clone(),
            }],
            Self::Process { command, runs, .. } => vec![KeyPart::Process {
                command: command.clone(),
                runs: *runs,
            }],
            Self::Host { class } => vec![KeyPart::Host {
                tool: tool.clone(),
                class: class.clone(),
            }],
            Self::Mcp { server, tool } => vec![KeyPart::Mcp {
                server: server.clone(),
                tool: tool.clone(),
            }],
            Self::Memory { .. } | Self::Skill { .. } => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyPart {
    Read {
        tool: ToolName,
        root: String,
    },
    ReadOutside {
        tool: ToolName,
        path: String,
    },
    Write {
        tool: ToolName,
        root: String,
    },
    Network {
        tool: ToolName,
        host: String,
    },
    Process {
        command: String,
        runs: Runs,
    },
    Host {
        tool: ToolName,
        class: String,
    },
    Mcp {
        server: ServerName,
        tool: McpToolName,
    },
}

impl KeyPart {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (kind, rest) = text.split_once(':')?;
        let runs = match kind {
            "process" => Some(Runs::Foreground),
            "background" => Some(Runs::Background),
            "kept" => Some(Runs::Kept),
            _ => None,
        };
        if let Some(runs) = runs {
            return Some(Self::Process {
                command: rest.to_owned(),
                runs,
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
            "read_outside" => Some(Self::ReadOutside { tool, path: what }),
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
            Self::ReadOutside { tool, path } => write!(f, "read_outside:{tool}:{path}"),
            Self::Write { tool, root } => write!(f, "write:{tool}:{root}"),
            Self::Network { tool, host } => write!(f, "network:{tool}:{host}"),
            Self::Process { command, runs } => {
                let kind = match runs {
                    Runs::Foreground => "process",
                    Runs::Background => "background",
                    Runs::Kept => "kept",
                };
                write!(f, "{kind}:{command}")
            }
            Self::Host { tool, class } => write!(f, "host:{tool}:{class}"),
            Self::Mcp { server, tool } => write!(f, "mcp:{server}:{tool}"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlwaysKey(BTreeSet<KeyPart>);

impl AlwaysKey {
    pub(crate) fn of<'a>(tool: &ToolName, effects: impl IntoIterator<Item = &'a Effect>) -> Self {
        Self(
            effects
                .into_iter()
                .flat_map(|effect| effect.key_parts(tool))
                .collect(),
        )
    }

    pub fn parts(&self) -> impl Iterator<Item = &KeyPart> {
        self.0.iter()
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    tool: ToolName,
    arguments: String,
    effects: Vec<Effect>,
}

impl Plan {
    pub(crate) fn foreign(&self) -> ToolError {
        ToolError::BadArguments {
            tool: self.tool().to_string(),
            detail: "the plan was not made by this tool".to_owned(),
        }
    }

    #[must_use]
    pub fn new(tool: ToolName, arguments: &str, effects: Vec<Effect>) -> Self {
        Self {
            tool,
            arguments: arguments.to_owned(),
            effects,
        }
    }

    #[must_use]
    pub fn tool(&self) -> &ToolName {
        &self.tool
    }

    #[must_use]
    pub fn arguments(&self) -> &str {
        &self.arguments
    }

    #[must_use]
    pub fn effects(&self) -> &[Effect] {
        &self.effects
    }

    #[must_use]
    pub fn always_key(&self) -> AlwaysKey {
        AlwaysKey::of(&self.tool, &self.effects)
    }
}
