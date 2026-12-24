use std::ffi::OsString;
use std::path::Path;

use tongs_core::hooks::sha256_hex;
use tongs_core::ids::SessionId;
use tongs_core::tools::Sandbox;
use tongs_tui::base64;

use super::resume::{Placement, Word, chooses, placing_of};
use crate::app::{Env, Here};
use crate::args::{ChatArgs, McpUse, Placing, ProjectFile};
use crate::config::{Origin, Resolved};
use crate::launch::RESUME_TOKEN;

// PIN(2026-12-24): the Program Resume protocol, revision 0.6: a terminal takes at least 2048 bytes, the opening and the
// ending counted, and 64 arguments.
const MAX_BYTES: usize = 2048;
const MAX_ARGUMENTS: usize = 64;

struct Token(String);

impl Token {
    fn read(env: Env<'_>) -> Option<Self> {
        let text = env(RESUME_TOKEN)?.into_string().ok()?;
        let known = text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        ((22..=64).contains(&text.len()) && known).then_some(Self(text))
    }

    fn signed(&self, body: &str) -> Vec<u8> {
        let mac = sha256_hex(format!("{body}:{}", self.0).as_bytes());
        format!("\x1b]7577;{body}:mac={mac}\x1b\\").into_bytes()
    }
}

struct Server {
    engine: Option<String>,
    flags: Vec<Word>,
}

impl Server {
    fn of(args: &ChatArgs, settings: &Resolved) -> Self {
        let by_hand = settings
            .endpoint
            .as_ref()
            .filter(|endpoint| !matches!(endpoint.origin, Origin::File(_)));
        let mut flags: Vec<Word> = [
            ("--endpoint", by_hand.map(|endpoint| &endpoint.value)),
            ("--model", args.model.as_ref()),
            ("--key-env", args.key_env.as_ref()),
            ("--reuse", args.reuse.as_ref()),
        ]
        .into_iter()
        .filter_map(|(flag, value)| value.map(|value| Word::valued(flag, value.clone())))
        .collect();
        if args.exclusive {
            flags.push(Word::Bare("--exclusive"));
        }
        Self {
            engine: settings
                .engine
                .as_ref()
                .map(|chosen| chosen.name.to_string()),
            flags,
        }
    }
}

// WHY: a restore may run with nobody watching: what held the chat back is repeated, and what gave it more is asked for
// again by a person. The added folders are the session's own: its journal grants them again, or refuses to open without.
fn limits(args: &ChatArgs) -> Vec<Word> {
    let mut words: Vec<Word> = [
        ("--no-tools", args.no_tools),
        ("--no-mcp", args.mcp == McpUse::Off),
        ("--no-memory", args.memory.is_off()),
        ("--no-skills", args.skills.is_off()),
        ("--no-hooks", args.hooks.is_off()),
        ("--no-project-file", args.project == ProjectFile::Skip),
    ]
    .into_iter()
    .filter_map(|(flag, given)| given.then_some(Word::Bare(flag)))
    .collect();
    words.extend(
        args.sandbox
            .iter()
            .filter(|level| Sandbox::parse(level) != Some(Sandbox::Off))
            .map(|level| Word::valued("--sandbox", level.clone())),
    );
    words.extend(
        args.freeze
            .iter()
            .map(|glob| Word::valued("--freeze", glob.clone())),
    );
    words.extend(
        args.add_dirs
            .iter()
            .map(|dir| Word::valued("--add-dir", dir.text())),
    );
    words
}

fn program_of(invoked: &OsString, cwd: &Path) -> Option<String> {
    let name = invoked.to_str().filter(|name| !name.is_empty())?;
    let path = Path::new(name);
    let is_bare = path.file_name() == Some(path.as_os_str());
    if is_bare && !name.starts_with('-') {
        return Some(name.to_owned());
    }
    let whole = cwd.join(path);
    whole.is_absolute().then_some(())?;
    whole.to_str().map(str::to_owned)
}

struct Command {
    program: String,
    cwd: String,
    placement: Placement,
    placed: Placing,
    server: Server,
    limits: Vec<Word>,
}

impl Command {
    fn of(
        args: &ChatArgs,
        settings: &Resolved,
        placement: &Placement,
        placed: Placing,
        invoked: &OsString,
        here: Here<'_>,
    ) -> Option<Self> {
        let cwd = here().ok()?;
        let config = settings
            .config_place
            .as_ref()
            .filter(|place| place.by_hand())
            .map(|place| place.path.as_path());
        for path in [config, args.state_dir.as_deref()].into_iter().flatten() {
            path.to_str()?;
        }
        Some(Self {
            program: program_of(invoked, &cwd)?,
            cwd: cwd.to_str()?.to_owned(),
            placement: placement.configured(config),
            placed,
            server: Server::of(args, settings),
            limits: limits(args),
        })
    }

    fn argv(&self, open: SessionId, first: SessionId, engine: Option<&str>) -> Vec<String> {
        let mut words = chooses(open, engine);
        if engine == self.server.engine.as_deref() {
            words.extend_from_slice(&self.server.flags);
        }
        words.extend_from_slice(&self.limits);
        words.extend(self.placement.words(placing_of(open, first, self.placed)));
        [self.program.clone(), "chat".to_owned()]
            .into_iter()
            .chain(words.into_iter().flat_map(Word::into_arguments))
            .collect()
    }

    fn pairs(&self, argv: &[String]) -> Option<String> {
        let sendable = |text: &String| !text.chars().any(char::is_control);
        if argv.len() > MAX_ARGUMENTS || !argv.iter().chain([&self.cwd]).all(sendable) {
            return None;
        }
        let encoded = |text: &String| String::from_utf8(base64(text.as_bytes())).ok();
        let argv = argv.iter().map(encoded).collect::<Option<Vec<_>>>()?;
        Some(format!(
            "argv={}:cwd={}",
            argv.join(","),
            encoded(&self.cwd)?
        ))
    }
}

pub(crate) struct ProgramResume {
    token: Token,
    pid: u32,
    command: Option<Command>,
    first: Option<SessionId>,
    told: Option<(SessionId, Option<String>)>,
}

impl ProgramResume {
    pub(crate) fn of(
        args: &ChatArgs,
        settings: &Resolved,
        placement: &Placement,
        placed: Placing,
        invoked: &OsString,
        env: Env<'_>,
        here: Here<'_>,
    ) -> Option<Self> {
        Some(Self {
            token: Token::read(env)?,
            pid: std::process::id(),
            command: Command::of(args, settings, placement, placed, invoked, here),
            first: None,
            told: None,
        })
    }

    pub(crate) fn changed(
        &mut self,
        open: SessionId,
        engine: Option<&str>,
        unix_ms: u64,
    ) -> Option<Vec<u8>> {
        let first = *self.first.get_or_insert(open);
        if let Some((session, on)) = &self.told
            && *session == open
            && on.as_deref() == engine
        {
            return None;
        }
        self.told = Some((open, engine.map(str::to_owned)));
        let reported = self
            .command
            .as_ref()
            .and_then(|command| command.pairs(&command.argv(open, first, engine)))
            .map(|pairs| self.signed(&pairs, unix_ms))
            .filter(|bytes| bytes.len() <= MAX_BYTES);
        Some(reported.unwrap_or_else(|| self.cleared(unix_ms)))
    }

    pub(crate) fn cleared(&self, unix_ms: u64) -> Vec<u8> {
        self.signed("clear=1", unix_ms)
    }

    fn signed(&self, pairs: &str, unix_ms: u64) -> Vec<u8> {
        self.token
            .signed(&format!("pid={}:time={}:{pairs}", self.pid, unix_ms / 1000))
    }
}

#[cfg(test)]
mod tests;
