//! `ServerSpec`: one MCP server as the host describes it. The host fills it from its own configuration; nothing here
//! reads a file or the environment (R18).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::name::ServerName;
use crate::units::{Bytes, Millis};

// PIN(2026-12-10): design values. A server started through a package runner (`npx`, `uvx`) may fetch its package on
// the first start, which takes seconds; 30 s covers that and still ends a hung start. A call gets the shell tool's
// default timeout (design §7.5). The output cap is the shell tool's: 30 KB is about 8k tokens at 4 bytes a token [d].
const DEFAULT_START_TIMEOUT: Millis = Millis::new(30_000);
const DEFAULT_CALL_TIMEOUT: Millis = Millis::new(120_000);
const DEFAULT_OUTPUT_CAP: Bytes = Bytes::new(30_000);
// PIN(2026-12-10): design value, MCP's stdio shutdown ("a reasonable time"); the shell tool gives a terminated group the
// same two seconds (design §7.5). A spec's own value exists so a test can end a server that ignores both steps in
// milliseconds; the default is what every host gets.
const DEFAULT_SHUTDOWN_GRACE: Millis = Millis::new(2_000);

/// How to start one MCP server over stdio, and its limits.
///
/// The child's environment is the variables the host passes to [`connect`](super::connect) (the allow-list it gives
/// `shell`) and this spec's own [`env`](Self::env) on top; nothing else of the host's environment reaches it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSpec {
    name: ServerName,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: Option<PathBuf>,
    start_timeout: Millis,
    call_timeout: Millis,
    output_cap: Bytes,
    shutdown_grace: Millis,
}

impl ServerSpec {
    /// A server called `name`, started as `command` with no arguments, no variables of its own, the host's working
    /// directory, and the default limits (30 s to start, 120 s a call, 30 KB of output a call, 2 s to end at each step
    /// of a shutdown).
    #[must_use]
    pub fn new(name: ServerName, command: &str) -> Self {
        Self {
            name,
            command: command.to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            start_timeout: DEFAULT_START_TIMEOUT,
            call_timeout: DEFAULT_CALL_TIMEOUT,
            output_cap: DEFAULT_OUTPUT_CAP,
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
        }
    }

    /// This spec with `args` as the command's arguments.
    #[must_use]
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// This spec with `env` as the server's own variables, set over the ones the host passes.
    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    /// This spec with the server started in `cwd`.
    #[must_use]
    pub fn with_cwd(mut self, cwd: PathBuf) -> Self {
        self.cwd = Some(cwd);
        self
    }

    /// This spec with `limit` for the whole start: spawn, handshake and every page of the tool list.
    #[must_use]
    pub fn with_start_timeout(mut self, limit: Millis) -> Self {
        self.start_timeout = limit;
        self
    }

    /// This spec with `limit` for one tool call.
    #[must_use]
    pub fn with_call_timeout(mut self, limit: Millis) -> Self {
        self.call_timeout = limit;
        self
    }

    /// This spec with `cap` as the most output bytes a call's result keeps (head and tail); the rest is named as
    /// dropped.
    #[must_use]
    pub fn with_output_cap(mut self, cap: Bytes) -> Self {
        self.output_cap = cap;
        self
    }

    /// This spec with `grace` as how long the server has to exit at each step of
    /// [`McpServer::shutdown`](super::McpServer::shutdown): after its input is closed, and after its group is
    /// terminated. The same bound holds the wait for room to queue the input's close (none, unless the server has
    /// stopped reading with its queue full), so a shutdown takes three graces at most.
    #[must_use]
    pub fn with_shutdown_grace(mut self, grace: Millis) -> Self {
        self.shutdown_grace = grace;
        self
    }

    /// The server's name.
    #[must_use]
    pub fn name(&self) -> &ServerName {
        &self.name
    }

    /// The program that starts the server.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    /// Its arguments.
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The server's own variables.
    #[must_use]
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// The directory it starts in; `None` is the host's working directory.
    #[must_use]
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    /// The limit on the whole start.
    #[must_use]
    pub fn start_timeout(&self) -> Millis {
        self.start_timeout
    }

    /// The limit on one call.
    #[must_use]
    pub fn call_timeout(&self) -> Millis {
        self.call_timeout
    }

    /// The most output bytes a call's result keeps.
    #[must_use]
    pub fn output_cap(&self) -> Bytes {
        self.output_cap
    }

    /// How long the server has to exit at each step of a shutdown.
    #[must_use]
    pub fn shutdown_grace(&self) -> Millis {
        self.shutdown_grace
    }
}
