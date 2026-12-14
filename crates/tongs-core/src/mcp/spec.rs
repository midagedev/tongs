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

    #[must_use]
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: PathBuf) -> Self {
        self.cwd = Some(cwd);
        self
    }

    #[must_use]
    pub fn with_start_timeout(mut self, limit: Millis) -> Self {
        self.start_timeout = limit;
        self
    }

    #[must_use]
    pub fn with_call_timeout(mut self, limit: Millis) -> Self {
        self.call_timeout = limit;
        self
    }

    #[must_use]
    pub fn with_output_cap(mut self, cap: Bytes) -> Self {
        self.output_cap = cap;
        self
    }

    #[must_use]
    pub fn with_shutdown_grace(mut self, grace: Millis) -> Self {
        self.shutdown_grace = grace;
        self
    }

    #[must_use]
    pub fn name(&self) -> &ServerName {
        &self.name
    }

    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    #[must_use]
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    #[must_use]
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    #[must_use]
    pub fn start_timeout(&self) -> Millis {
        self.start_timeout
    }

    #[must_use]
    pub fn call_timeout(&self) -> Millis {
        self.call_timeout
    }

    #[must_use]
    pub fn output_cap(&self) -> Bytes {
        self.output_cap
    }

    #[must_use]
    pub fn shutdown_grace(&self) -> Millis {
        self.shutdown_grace
    }
}
