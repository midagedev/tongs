mod error;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod probe;
#[cfg(any(target_os = "macos", test))]
mod seatbelt;

#[cfg(any(unix, test))]
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::tools::{FrozenRules, Protected};

pub use error::{SandboxError, Unavailable};
pub use probe::{Engine, Probe};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sandbox {
    Off,
    WorkFolder,
}

const LEVEL_WORDS: [(&str, Sandbox); 2] =
    [("work-folder", Sandbox::WorkFolder), ("off", Sandbox::Off)];

const DENIAL_PHRASES: [&str; 3] = [
    "Operation not permitted",
    "Permission denied",
    "Read-only file system",
];

const SHARED_TEMP: [&str; 2] = ["/tmp/", "/private/tmp/"];

const SSH_AUTH_PHRASES: [&str; 2] = ["Permission denied (", "Permission denied, please try again"];

const REMOTE_COMMANDS: [&str; 3] = ["ssh", "sftp", "mosh"];

const BENIGN_COMPANIONS: [&str; 14] = [
    "cd", "set", "export", "unset", "true", ":", "cat", "head", "tail", "grep", "rg", "wc", "tr",
    "cut",
];

const WRAPPER_COMMANDS: [&str; 7] = ["env", "command", "exec", "nohup", "nice", "time", "timeout"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanQuote {
    Plain,
    Single,
    Double,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RedirectState {
    None,
    AwaitingTarget,
    Confirmed,
}

struct ScannedSegment {
    words: Vec<String>,
    has_local_write_redirect: bool,
}

struct SegmentScanner {
    segments: Vec<ScannedSegment>,
    words: Vec<String>,
    current: Option<String>,
    redirect: RedirectState,
    quote: ScanQuote,
}

impl SegmentScanner {
    fn new() -> Self {
        Self {
            segments: Vec::new(),
            words: Vec::new(),
            current: None,
            redirect: RedirectState::None,
            quote: ScanQuote::Plain,
        }
    }

    fn push_char(&mut self, ch: char) {
        self.current.get_or_insert_with(String::new).push(ch);
    }

    fn start_word(&mut self) {
        let _ = self.current.get_or_insert_with(String::new);
    }

    fn flush_word(&mut self) {
        let Some(word) = self.current.take() else {
            return;
        };
        match self.redirect {
            RedirectState::AwaitingTarget => {
                self.redirect = if word == "/dev/null" {
                    RedirectState::None
                } else {
                    RedirectState::Confirmed
                };
            }
            RedirectState::None | RedirectState::Confirmed => {
                self.words.push(word);
            }
        }
    }

    fn finish_segment(&mut self) {
        self.flush_word();
        let has_local_write_redirect = matches!(
            self.redirect,
            RedirectState::AwaitingTarget | RedirectState::Confirmed
        );
        self.redirect = RedirectState::None;
        if !self.words.is_empty() || has_local_write_redirect {
            self.segments.push(ScannedSegment {
                words: std::mem::take(&mut self.words),
                has_local_write_redirect,
            });
        }
    }

    fn scan_redirect(&mut self, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
        if self
            .current
            .as_deref()
            .is_some_and(|word| !word.is_empty() && word.bytes().all(|c| c.is_ascii_digit()))
        {
            self.current = None;
        } else {
            self.flush_word();
        }
        match chars.peek().copied() {
            Some('&') => {
                let _ = chars.next();
                while chars
                    .peek()
                    .is_some_and(|c| c.is_ascii_digit() || *c == '-')
                {
                    let _ = chars.next();
                }
            }
            Some('>' | '|') => {
                let _ = chars.next();
                if self.redirect == RedirectState::None {
                    self.redirect = RedirectState::AwaitingTarget;
                }
            }
            _ => {
                if self.redirect == RedirectState::None {
                    self.redirect = RedirectState::AwaitingTarget;
                }
            }
        }
    }

    fn feed(&mut self, ch: char, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
        match self.quote {
            ScanQuote::Single if ch == '\'' => self.quote = ScanQuote::Plain,
            ScanQuote::Double if ch == '\\' => {
                if let Some(next) = chars.next() {
                    self.push_char(next);
                }
            }
            ScanQuote::Double if ch == '"' => self.quote = ScanQuote::Plain,
            ScanQuote::Single | ScanQuote::Double => self.push_char(ch),
            ScanQuote::Plain => match ch {
                '\\' => {
                    if let Some(next) = chars.next() {
                        self.push_char(next);
                    }
                }
                '\'' => {
                    self.start_word();
                    self.quote = ScanQuote::Single;
                }
                '"' => {
                    self.start_word();
                    self.quote = ScanQuote::Double;
                }
                ' ' | '\t' | '\r' => self.flush_word(),
                ';' | '\n' => self.finish_segment(),
                '|' => {
                    if chars.peek() == Some(&'|') {
                        let _ = chars.next();
                    }
                    self.finish_segment();
                }
                '&' => {
                    if chars.peek() == Some(&'&') {
                        let _ = chars.next();
                    }
                    self.finish_segment();
                }
                '>' => self.scan_redirect(chars),
                other => self.push_char(other),
            },
        }
    }

    fn finish(mut self) -> Vec<ScannedSegment> {
        self.finish_segment();
        self.segments
    }
}

fn scan_shell_segments(command: &str) -> Vec<ScannedSegment> {
    let mut scanner = SegmentScanner::new();
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        scanner.feed(ch, &mut chars);
    }
    scanner.finish()
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    name.as_bytes()
        .first()
        .is_some_and(|first| !first.is_ascii_digit())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn segment_command(words: &[String]) -> Option<&str> {
    let mut i = 0;
    while let Some(word) = words.get(i) {
        if is_env_assignment(word) {
            i += 1;
            continue;
        }
        let base = word.rsplit('/').next().unwrap_or(word.as_str());
        if WRAPPER_COMMANDS.contains(&base) {
            i += 1;
            while let Some(arg) = words.get(i) {
                if arg == "--" {
                    i += 1;
                    break;
                }
                if arg.starts_with('-') {
                    let takes_value = matches!(
                        (base, arg.as_str()),
                        ("timeout", "-k" | "-s") | ("env", "-u" | "-C") | ("nice", "-n")
                    );
                    i += if takes_value { 2 } else { 1 };
                    continue;
                }
                if base == "timeout" && arg.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
                    i += 1;
                    break;
                }
                if base == "env" && is_env_assignment(arg) {
                    i += 1;
                    continue;
                }
                break;
            }
            continue;
        }
        return Some(base);
    }
    None
}

fn line_may_be_denial(line: &str) -> bool {
    DENIAL_PHRASES.iter().any(|phrase| line.contains(phrase))
        && !SSH_AUTH_PHRASES.iter().any(|ssh| line.contains(ssh))
}

fn names_shared_temp(line: &str) -> bool {
    line.split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '`' | ':' | '\u{2018}'))
        .any(|word| SHARED_TEMP.iter().any(|temp| word.starts_with(temp)))
}

const WORK_FOLDER_HINT: &str = "[sandbox: a command here can write only in the work folder and in the session's temp folder, $TMPDIR; every other place, the shared system temp folder and toolchain caches among them, is read-only to it. An \"Operation not permitted\", \"Permission denied\" or \"Read-only file system\" above may come from that. Do not run the command again unchanged: write inside the work folder or $TMPDIR, or tell the user what has to run outside the sandbox and why.]";

// PIN(2026-12-13): design value, under 64 cells so that an 80-column row (two of them the indent) shows it whole.
const WORK_FOLDER_HINT_SHORT: &str =
    "sandbox: commands can write only in the work folder and $TMPDIR";

// PIN(2026-12-13): design value, the short form without ` and $TMPDIR`: under 53 cells, so that a row of 64 columns
// (two of them the indent) shows it whole where the short form is cut.
const WORK_FOLDER_HINT_SHORTER: &str = "sandbox: commands can write only in the work folder";

impl Sandbox {
    pub const ALL: [Self; 2] = [Self::WorkFolder, Self::Off];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::WorkFolder => LEVEL_WORDS[0].0,
            Self::Off => LEVEL_WORDS[1].0,
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        LEVEL_WORDS
            .iter()
            .find(|(name, _)| *name == word)
            .map(|(_, level)| *level)
    }

    #[must_use]
    pub const fn hint(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::WorkFolder => Some(WORK_FOLDER_HINT),
        }
    }

    #[must_use]
    pub const fn short_hint(self) -> Option<&'static str> {
        match self.hint_forms() {
            Some([short, _]) => Some(short),
            None => None,
        }
    }

    #[must_use]
    pub const fn hint_forms(self) -> Option<[&'static str; 2]> {
        match self {
            Self::Off => None,
            Self::WorkFolder => Some([WORK_FOLDER_HINT_SHORT, WORK_FOLDER_HINT_SHORTER]),
        }
    }

    #[must_use]
    pub(crate) fn may_be_denial(output: &str) -> bool {
        output.lines().any(line_may_be_denial)
    }

    #[must_use]
    pub(crate) fn may_be_shared_temp_denial(output: &str) -> bool {
        output
            .lines()
            .any(|line| line_may_be_denial(line) && names_shared_temp(line))
    }

    #[must_use]
    pub(crate) fn is_remote_command(command: &str) -> bool {
        let segments = scan_shell_segments(command);
        let mut saw_remote = false;
        for segment in &segments {
            if segment.has_local_write_redirect {
                return false;
            }
            let Some(cmd) = segment_command(&segment.words) else {
                continue;
            };
            if REMOTE_COMMANDS.contains(&cmd) {
                saw_remote = true;
            } else if !BENIGN_COMPANIONS.contains(&cmd) {
                return false;
            }
        }
        saw_remote
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxChoice {
    Default,
    Named(Sandbox),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Config(PathBuf),
    State(PathBuf),
}

impl Kept {
    #[must_use]
    pub fn of(protected: &Protected) -> Vec<Self> {
        protected
            .config()
            .map(|place| Self::Config(place.as_path().to_path_buf()))
            .into_iter()
            .chain(
                protected
                    .state()
                    .map(|place| Self::State(place.as_path().to_path_buf())),
            )
            .collect()
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Config(path) | Self::State(path) => path,
        }
    }

    #[must_use]
    pub const fn what(&self) -> &'static str {
        match self {
            Self::Config(_) => "tongs config file",
            Self::State(_) => "tongs state directory",
        }
    }

    #[must_use]
    pub const fn next_step(&self) -> &'static str {
        match self {
            Self::Config(_) => {
                "move the config file out of the work folder (--config FILE), or set the sandbox to off"
            }
            Self::State(_) => {
                "move the state directory out of the work folder (--state-dir DIR), or set the sandbox to off"
            }
        }
    }
}

const KEEPS_A_KEPT_PLACE: bool = cfg!(target_os = "macos");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxState {
    Off,
    Enforced {
        engine: Engine,
        temp: Option<PathBuf>,
        kept: Vec<Kept>,
        frozen: FrozenRules,
        devices: Vec<PathBuf>,
    },
    NoSandbox(Unavailable),
    Refused(Unavailable),
}

impl Default for SandboxState {
    fn default() -> Self {
        Self::resolve(SandboxChoice::Default, &Probe::detect(), None, &[])
    }
}

impl SandboxState {
    #[must_use]
    pub fn resolve(
        choice: SandboxChoice,
        probe: &Probe,
        temp: Option<PathBuf>,
        kept: &[Kept],
    ) -> Self {
        Self::settle(choice, answer_for(probe, kept), temp, kept, probe.devices())
    }

    fn settle(
        choice: SandboxChoice,
        answer: Result<Engine, Unavailable>,
        temp: Option<PathBuf>,
        kept: &[Kept],
        devices: &[PathBuf],
    ) -> Self {
        match (choice, answer) {
            (SandboxChoice::Named(Sandbox::Off), Ok(_) | Err(_)) => Self::Off,
            (SandboxChoice::Default | SandboxChoice::Named(Sandbox::WorkFolder), Ok(engine)) => {
                Self::Enforced {
                    engine,
                    temp,
                    kept: kept.to_vec(),
                    frozen: FrozenRules::default(),
                    devices: devices.to_vec(),
                }
            }
            (SandboxChoice::Default, Err(why)) => Self::NoSandbox(why),
            (SandboxChoice::Named(Sandbox::WorkFolder), Err(why)) => Self::Refused(why),
        }
    }

    #[must_use]
    pub fn with_frozen(self, frozen: FrozenRules) -> Self {
        match self {
            Self::Enforced {
                engine,
                temp,
                kept,
                devices,
                ..
            } => Self::Enforced {
                engine,
                temp,
                kept,
                frozen,
                devices,
            },
            other @ (Self::Off | Self::NoSandbox(_) | Self::Refused(_)) => other,
        }
    }
    pub fn confine(&self, roots: &[String]) -> Result<Confine, SandboxError> {
        match self {
            Self::Off | Self::NoSandbox(_) => Ok(Confine::Unconfined),
            Self::Enforced {
                engine,
                temp,
                kept,
                frozen,
                devices,
            } => Ok(Confine::Work(Arc::new(WorkConfinement {
                engine: engine.clone(),
                roots: roots.iter().map(PathBuf::from).collect(),
                temp: temp.clone(),
                kept: kept.clone(),
                frozen: frozen.clone(),
                devices: devices.clone(),
            }))),
            Self::Refused(why) => Err(SandboxError::Refused(why.clone())),
        }
    }

    #[must_use]
    pub fn devices(&self) -> &[PathBuf] {
        match self {
            Self::Enforced { devices, .. } => devices,
            Self::Off | Self::NoSandbox(_) | Self::Refused(_) => &[],
        }
    }

    #[must_use]
    pub fn temp(&self) -> Option<&Path> {
        match self {
            Self::Enforced { temp, .. } => temp.as_deref(),
            Self::Off | Self::NoSandbox(_) | Self::Refused(_) => None,
        }
    }

    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Off => "off".to_owned(),
            Self::Enforced { engine, kept, .. } => match kept_words(kept) {
                Some(kept) => format!("work-folder, enforced by {} ({kept})", engine.words()),
                None => format!("work-folder, enforced by {}", engine.words()),
            },
            Self::NoSandbox(why) => format!("no sandbox ({})", why.name()),
            Self::Refused(why) => format!("refused ({})", why.name()),
        }
    }

    #[must_use]
    pub fn start_row(&self) -> Option<String> {
        match self {
            Self::Off | Self::Enforced { .. } => None,
            Self::NoSandbox(why) => Some(format!(
                "no sandbox: {}: {} — commands run unconfined; {}",
                why.name(),
                why.what(),
                why.next_step()
            )),
            Self::Refused(why) => Some(format!(
                "{}: {} — no shell command runs in this chat, because the sandbox was asked for by name; {}",
                why.name(),
                why.what(),
                why.next_step()
            )),
        }
    }

    #[must_use]
    pub const fn unavailable(&self) -> Option<&Unavailable> {
        match self {
            Self::NoSandbox(why) | Self::Refused(why) => Some(why),
            Self::Off | Self::Enforced { .. } => None,
        }
    }
}

fn answer_for(probe: &Probe, kept: &[Kept]) -> Result<Engine, Unavailable> {
    if let (Ok(_), Some(place)) = (probe.answer(), kept.first())
        && !KEEPS_A_KEPT_PLACE
    {
        return Err(Unavailable::ProtectedInsideWriteRoot {
            place: place.clone(),
        });
    }
    probe.answer().clone()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confine {
    Unconfined,
    Work(Arc<WorkConfinement>),
}

fn kept_words(kept: &[Kept]) -> Option<String> {
    let (config, state) = (
        kept.iter().any(|place| matches!(place, Kept::Config(_))),
        kept.iter().any(|place| matches!(place, Kept::State(_))),
    );
    match (config, state) {
        (false, false) => None,
        (true, false) => Some("the tongs config file in the work folder is read-only to commands".to_owned()),
        (false, true) => {
            Some("the tongs state directory in the work folder is read-only to commands".to_owned())
        }
        (true, true) => Some(
            "the tongs config file and the state directory in the work folder are read-only to commands".to_owned(),
        ),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkConfinement {
    engine: Engine,
    roots: Vec<PathBuf>,
    temp: Option<PathBuf>,
    kept: Vec<Kept>,
    frozen: FrozenRules,
    devices: Vec<PathBuf>,
}

impl WorkConfinement {
    #[must_use]
    pub const fn engine(&self) -> &Engine {
        &self.engine
    }

    #[must_use]
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    #[must_use]
    pub fn temp(&self) -> Option<&Path> {
        self.temp.as_deref()
    }

    #[must_use]
    pub fn kept(&self) -> &[Kept] {
        &self.kept
    }

    #[must_use]
    pub fn frozen(&self) -> &FrozenRules {
        &self.frozen
    }
    #[must_use]
    pub fn devices(&self) -> &[PathBuf] {
        &self.devices
    }

    #[must_use]
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn write_rules(&self) -> Vec<(PathBuf, WritePlace)> {
        self.roots
            .iter()
            .cloned()
            .chain(self.temp.clone())
            .map(|folder| (folder, WritePlace::Folder))
            .chain([(PathBuf::from("/dev/null"), WritePlace::Node)])
            .chain(
                self.devices
                    .iter()
                    .map(|node| (node.clone(), WritePlace::Node)),
            )
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(target_os = "linux", test))]
pub(crate) enum WritePlace {
    Folder,
    Node,
}

impl Confine {
    #[must_use]
    pub const fn level(&self) -> Sandbox {
        match self {
            Self::Unconfined => Sandbox::Off,
            Self::Work(_) => Sandbox::WorkFolder,
        }
    }

    pub(crate) fn temp(&self) -> Option<&Path> {
        match self {
            Self::Unconfined => None,
            Self::Work(work) => work.temp(),
        }
    }

    #[cfg(any(unix, test))]
    pub(crate) fn command_line<'a>(
        &self,
        argv: &'a [String],
    ) -> Result<Cow<'a, [String]>, SandboxError> {
        match self {
            Self::Unconfined => Ok(Cow::Borrowed(argv)),
            Self::Work(work) => work_command_line(work, argv),
        }
    }
}

#[cfg(target_os = "macos")]
fn work_command_line<'a>(
    work: &WorkConfinement,
    argv: &'a [String],
) -> Result<Cow<'a, [String]>, SandboxError> {
    macos::wrap(work, argv).map(Cow::Owned)
}

#[cfg(all(any(unix, test), not(target_os = "macos")))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the macOS build wraps the line and can fail; one signature for both"
)]
fn work_command_line<'a>(
    _work: &WorkConfinement,
    argv: &'a [String],
) -> Result<Cow<'a, [String]>, SandboxError> {
    Ok(Cow::Borrowed(argv))
}

#[cfg(target_os = "linux")]
pub(crate) fn restrict_this_thread(work: &WorkConfinement) -> Result<(), SandboxError> {
    match &work.engine {
        Engine::Landlock { .. } => linux::restrict_this_thread(work),
        Engine::Seatbelt => Err(SandboxError::WrongEngine {
            engine: work.engine.words(),
        }),
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux::{landlock_this_thread, seccomp_this_thread};

#[cfg(test)]
mod tests;
