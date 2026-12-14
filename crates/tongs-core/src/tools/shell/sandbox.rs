//! The sandbox of the `shell` tool: what a command the model runs may write.
//!
//! The level ([`Sandbox`]) is what a person asks for; how it was asked ([`SandboxChoice`]) and what the machine can do
//! ([`Probe`]) together settle what the session's commands run under ([`SandboxState`]), once, as a pure function of
//! those three values. Each state is its own variant, so a command that runs unconfined because the person said `off`,
//! one that runs unconfined because the machine cannot enforce what the default asked, and a session in which no command
//! runs because the person asked by name for what the machine cannot do, are three different values and never a flag:
//!
//! | asked | the machine | the state | a `shell` call |
//! |---|---|---|---|
//! | `off` | any | [`SandboxState::Off`] | runs, unconfined |
//! | nothing, or `work-folder` | enforces | [`SandboxState::Enforced`] | runs confined |
//! | nothing | cannot | [`SandboxState::NoSandbox`] | runs, unconfined, and the host says so by name |
//! | `work-folder` | cannot | [`SandboxState::Refused`] | does not run; the named error comes back |
//!
//! Confined (`work-folder`), a command writes only in the work folder and in a temp folder the host made for the session
//! (exported to it as `TMPDIR`), and reads what it could read before. The network, the MCP servers' processes and the
//! user's own `!cmd` lines are not confined. On Linux the restriction is Landlock (ABI 3 or later, so that truncate is
//! confined) plus a seccomp filter that refuses the terminal ioctls `TIOCSTI` and `TIOCLINUX`; on macOS it is
//! `/usr/bin/sandbox-exec` with a deny-default profile. Neither needs `unsafe` here (R1): the restriction is applied to a
//! thread of its own and the command is started from that thread ([`linux`]).
//!
//! A place of tongs's own that lies in the work folder ([`Kept`]: its config file, its state directory) is kept from a
//! confined command where the system can carve a place out of an allowance (the macOS profile), and where it cannot the
//! sandbox is unavailable by name ([`Unavailable::ProtectedInsideWriteRoot`]) and follows the rules of a machine that
//! cannot enforce.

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

use crate::tools::Protected;

pub use error::{SandboxError, Unavailable};
pub use probe::{Engine, Probe};

/// The level of the sandbox: what a command the model runs may write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sandbox {
    /// Nothing is confined: a command writes wherever the person who started it can.
    Off,
    /// A command writes only inside the work folder and the session's temp folder.
    WorkFolder,
}

/// The words of the levels, in the order `--help` and a refusal list them.
const LEVEL_WORDS: [(&str, Sandbox); 2] =
    [("work-folder", Sandbox::WorkFolder), ("off", Sandbox::Off)];

/// The phrases of a failed command's output that may mean the sandbox refused it (what Linux and macOS say for a write
/// they refuse).
const DENIAL_PHRASES: [&str; 3] = [
    "Operation not permitted",
    "Permission denied",
    "Read-only file system",
];

/// OpenSSH authentication refusals: these contain `"Permission denied"` but come from a remote SSH server rejecting
/// credentials, never from the local filesystem sandbox.
const SSH_AUTH_PHRASES: [&str; 2] = ["Permission denied (", "Permission denied, please try again"];

/// Remote-execution binaries whose non-zero exit with `"Permission denied"` / `"Operation not permitted"` /
/// `"Read-only file system"` reflects what happened on the remote host rather than the local sandbox.
const REMOTE_COMMANDS: [&str; 3] = ["ssh", "sftp", "mosh"];

/// Non-writing shell builtins and stdin-only filters that can accompany a remote command in a pipeline or `&&` chain
/// without introducing a local filesystem write.
const BENIGN_COMPANIONS: [&str; 14] = [
    "cd", "set", "export", "unset", "true", ":", "cat", "head", "tail", "grep", "rg", "wc", "tr",
    "cut",
];

/// Transparent command-prefix wrappers skipped when identifying the executable of a shell segment.
const WRAPPER_COMMANDS: [&str; 7] = ["env", "command", "exec", "nohup", "nice", "time", "timeout"];

/// Quoting state of the minimal shell command scanner used by [`Sandbox::is_remote_command`] (R40).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanQuote {
    Plain,
    Single,
    Double,
}

/// Redirection-scanning phase within one shell segment (R40).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RedirectState {
    /// No local file-writing redirection has been seen in this segment.
    None,
    /// A `>`, `>>`, or `>|` operator was scanned and the next word is its target path.
    AwaitingTarget,
    /// At least one write redirection to a non-`/dev/null` target was seen in this segment.
    Confirmed,
}

/// One scanned shell command segment (between unquoted `&&`, `||`, `&`, `;`, `|`, or `\n`).
struct ScannedSegment {
    words: Vec<String>,
    has_local_write_redirect: bool,
}

/// Incremental state for scanning unquoted shell segments (R40).
struct SegmentScanner {
    segments: Vec<ScannedSegment>,
    words: Vec<String>,
    /// `Some` while inside a word (including an empty quoted word like `""`), `None` between words.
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
        // Drop a leading fd prefix like `2` in `2>&1` or `2>/dev/null` from the words list.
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
                // `>&1`, `>&2`, `>&-` are fd duplications/closes, not file writes; skip `>&` and the fd word.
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

/// Scans `command` into unquoted simple-command segments, recording whether any segment carries a local file-writing
/// redirection (`>` or `>>` to anything other than an fd like `>&1` or `/dev/null`).
fn scan_shell_segments(command: &str) -> Vec<ScannedSegment> {
    let mut scanner = SegmentScanner::new();
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        scanner.feed(ch, &mut chars);
    }
    scanner.finish()
}

/// Whether `word` is a shell `NAME=VALUE` environment assignment prefix.
fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    name.as_bytes()
        .first()
        .is_some_and(|first| !first.is_ascii_digit())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The command basename of a scanned segment after skipping leading `KEY=VAL` assignments and transparent wrappers
/// (`env`, `timeout`, `nice`, etc.).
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
            // Skip wrapper flags (`-u`, `-k 5`, `--signal=TERM`, etc.) and `timeout`'s duration operand.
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

/// What the model reads after a confined command's failed output when a [`DENIAL_PHRASES`] phrase is in it: one fixed
/// text for the level, with no path, no time and no count in it, so one policy gives the same bytes.
///
/// The tool's own description and schema do not change with the sandbox (the prefix pin is the golden requests under
/// `tests/golden/`, which `cargo test -p tongs-cli --test prefix` compares byte for byte).
const WORK_FOLDER_HINT: &str = "[sandbox: a command here can write only in the work folder and in the session's temp folder, $TMPDIR; every other place, the shared system temp folder and toolchain caches among them, is read-only to it. An \"Operation not permitted\", \"Permission denied\" or \"Read-only file system\" above may come from that. Do not run the command again unchanged: write inside the work folder or $TMPDIR, or tell the user what has to run outside the sandbox and why.]";

/// What a person reads beside a failed command's row when its output may be the sandbox's doing: the hint's own facts
/// (the sandbox, the work folder, `$TMPDIR`) in one line a terminal row holds. It is for the person only; the model reads
/// [`WORK_FOLDER_HINT`], and a test holds the two to the same facts.
// PIN(2026-12-13): design value, under 64 cells so that an 80-column row (two of them the indent) shows it whole.
const WORK_FOLDER_HINT_SHORT: &str =
    "sandbox: commands can write only in the work folder and $TMPDIR";

/// The short form for a screen too narrow for it: the same sentence to the work folder, so it leaves out the temp
/// folder and nothing else.
// PIN(2026-12-13): design value, the short form without ` and $TMPDIR`: under 53 cells, so that a row of 64 columns
// (two of them the indent) shows it whole where the short form is cut.
const WORK_FOLDER_HINT_SHORTER: &str = "sandbox: commands can write only in the work folder";

impl Sandbox {
    /// The levels, in the order `--help` lists them.
    pub const ALL: [Self; 2] = [Self::WorkFolder, Self::Off];

    /// The word of the level, as the config key and the flag write it.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::WorkFolder => LEVEL_WORDS[0].0,
            Self::Off => LEVEL_WORDS[1].0,
        }
    }

    /// The level `word` names, when it names one: lower case, exactly as [`Sandbox::word`] writes it.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        LEVEL_WORDS
            .iter()
            .find(|(name, _)| *name == word)
            .map(|(_, level)| *level)
    }

    /// The line a failed command's result ends with when its output may be the sandbox's doing; `None` for a level that
    /// confines nothing.
    #[must_use]
    pub const fn hint(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::WorkFolder => Some(WORK_FOLDER_HINT),
        }
    }

    /// The hint's short form, for a person's screen: one line with the same facts as [`Sandbox::hint`] and nothing the
    /// model is told to do; `None` for a level that confines nothing.
    #[must_use]
    pub const fn short_hint(self) -> Option<&'static str> {
        match self.hint_forms() {
            Some([short, _]) => Some(short),
            None => None,
        }
    }

    /// The forms of the hint a person's screen has, the longer first: [`Sandbox::short_hint`], then the same sentence
    /// shorter for a screen too narrow for it. A screen draws the first form that fits its width and cuts the last;
    /// `None` for a level that confines nothing.
    #[must_use]
    pub const fn hint_forms(self) -> Option<[&'static str; 2]> {
        match self {
            Self::Off => None,
            Self::WorkFolder => Some([WORK_FOLDER_HINT_SHORT, WORK_FOLDER_HINT_SHORTER]),
        }
    }

    /// Whether `output` holds a line with a phrase that may mean the local sandbox refused something, excluding remote
    /// OpenSSH authentication refusals (`Permission denied (publickey).`, `Permission denied, please try again`).
    #[must_use]
    pub(crate) fn may_be_denial(output: &str) -> bool {
        output.lines().any(|line| {
            DENIAL_PHRASES.iter().any(|phrase| line.contains(phrase))
                && !SSH_AUTH_PHRASES.iter().any(|ssh| line.contains(ssh))
        })
    }

    /// Whether `command` only runs a remote-execution tool (`ssh`, `sftp`, `mosh`) — optionally preceded or followed by
    /// non-writing shell builtins/filters — with no unquoted local file-writing redirection. A permission failure from
    /// such a command happened on the remote host, never in the local filesystem sandbox.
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

/// How the level was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxChoice {
    /// Nothing was said: the sandbox is on where the machine can enforce it, and a machine that cannot runs commands
    /// unconfined, saying so.
    Default,
    /// The person named the level (the config key or the flag): a machine that cannot enforce `work-folder` runs no
    /// command at all.
    Named(Sandbox),
}

/// A place of tongs's own that lies inside the work folder, where a confined command could otherwise write it: the config
/// file in force (it holds the allow rules) or the state directory (its journals hold the "always" grants and the modes).
/// [`Protected`] places them once, when the chat starts, and [`Kept::of`] takes them from there.
///
/// A state that confines keeps them from the command where the system can make a place read-only inside a folder it
/// granted a write on (the macOS profile puts its denials after its allows). Linux cannot: Landlock only grants, and a
/// rule for the work folder covers everything below it, so there the sandbox is unavailable by this place's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// The config file in force, where it leads (links followed).
    Config(PathBuf),
    /// The state directory, where it leads.
    State(PathBuf),
}

impl Kept {
    /// The places `protected` names of tongs's own, the config file before the state directory; none when both lie
    /// outside the work folder.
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

    /// Where it is.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Config(path) | Self::State(path) => path,
        }
    }

    /// What it is, for a sentence that goes on to say where it is.
    #[must_use]
    pub const fn what(&self) -> &'static str {
        match self {
            Self::Config(_) => "tongs config file",
            Self::State(_) => "tongs state directory",
        }
    }

    /// What a person can do about its lying in the work folder.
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

/// Whether this system can keep a place of tongs's own read-only inside a folder a command may write. The macOS profile
/// can: a denial after an allowance wins. Landlock cannot: it grants and never denies, and a rule for a folder covers
/// everything below it.
const KEEPS_A_KEPT_PLACE: bool = cfg!(target_os = "macos");

/// What the session's `shell` commands run under: [`SandboxChoice`], [`Probe`], the session's temp folder and the
/// places of tongs's own in the work folder settled into one of four states (see the module's table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxState {
    /// The person asked for no sandbox.
    Off,
    /// Commands run confined by `engine`.
    Enforced {
        /// What enforces it.
        engine: Engine,
        /// The temp folder made for the session, exported to each command as `TMPDIR` and written in beside the work
        /// folder; `None` for a host that made none (a command's `TMPDIR` is then whatever the host's variables say,
        /// and no folder but the work folder is writable).
        temp: Option<PathBuf>,
        /// The places of tongs's own in the work folder, kept from the command. Empty on Linux, where such a place
        /// makes the sandbox unavailable instead.
        kept: Vec<Kept>,
    },
    /// Nothing was asked, the default cannot be enforced on this machine or for this work folder (a place of tongs's
    /// own lies in it, on Linux), and commands run unconfined for the named reason.
    NoSandbox(Unavailable),
    /// `work-folder` was asked for by name, it cannot be enforced here, and no command runs.
    Refused(Unavailable),
}

impl Default for SandboxState {
    /// The default of a session: asks the machine ([`Probe::detect`]) and has no temp folder and no place of tongs's
    /// own in the work folder. A host that made a temp folder, or wants another answer, builds the state with
    /// [`SandboxState::resolve`].
    fn default() -> Self {
        Self::resolve(SandboxChoice::Default, &Probe::detect(), None, &[])
    }
}

impl SandboxState {
    /// The state `choice`, what the machine can do, the session's temp folder and the places of tongs's own in the work
    /// folder (`kept`, from [`Kept::of`]) leave. `temp` and `kept` are kept only by a state that confines.
    ///
    /// A kept place is settled like the machine's answer: where the system cannot carve it out of the allowance
    /// (Linux), the first one is the named reason the sandbox is unavailable, and the two choices part as they do for a
    /// machine that cannot enforce.
    #[must_use]
    pub fn resolve(
        choice: SandboxChoice,
        probe: &Probe,
        temp: Option<PathBuf>,
        kept: &[Kept],
    ) -> Self {
        Self::settle(choice, answer_for(probe, kept), temp, kept)
    }

    /// [`Self::resolve`] on an `answer` already settled for the session's work folder.
    fn settle(
        choice: SandboxChoice,
        answer: Result<Engine, Unavailable>,
        temp: Option<PathBuf>,
        kept: &[Kept],
    ) -> Self {
        match (choice, answer) {
            (SandboxChoice::Named(Sandbox::Off), Ok(_) | Err(_)) => Self::Off,
            (SandboxChoice::Default | SandboxChoice::Named(Sandbox::WorkFolder), Ok(engine)) => {
                Self::Enforced {
                    engine,
                    temp,
                    kept: kept.to_vec(),
                }
            }
            (SandboxChoice::Default, Err(why)) => Self::NoSandbox(why),
            (SandboxChoice::Named(Sandbox::WorkFolder), Err(why)) => Self::Refused(why),
        }
    }

    /// How a command of the model's is confined, with `roots` (the work folder's) as the places it may write.
    ///
    /// # Errors
    ///
    /// [`SandboxError::Refused`] in the [`SandboxState::Refused`] state: no command runs.
    pub fn confine(&self, roots: &[String]) -> Result<Confine, SandboxError> {
        match self {
            Self::Off | Self::NoSandbox(_) => Ok(Confine::Unconfined),
            Self::Enforced { engine, temp, kept } => Ok(Confine::Work(Arc::new(WorkConfinement {
                engine: engine.clone(),
                roots: roots.iter().map(PathBuf::from).collect(),
                temp: temp.clone(),
                kept: kept.clone(),
                devices: Vec::new(),
            }))),
            Self::Refused(why) => Err(SandboxError::Refused(why.clone())),
        }
    }

    /// The session's temp folder exported to confined commands as `$TMPDIR`, when this state confines commands and has
    /// one.
    #[must_use]
    pub fn temp(&self) -> Option<&Path> {
        match self {
            Self::Enforced { temp, .. } => temp.as_deref(),
            Self::Off | Self::NoSandbox(_) | Self::Refused(_) => None,
        }
    }

    /// The state in words, short: what `tongs config` prints for it.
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

    /// The row the chat says before its first prompt for a state that is not the plain working one: loud, by name, with
    /// the reason. `None` for [`SandboxState::Enforced`] and for [`SandboxState::Off`], which the person asked for. A
    /// sandbox that works keeps its places silently: [`SandboxState::words`] says them for `tongs config`.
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

    /// Why commands cannot be confined, for the states that name a reason.
    #[must_use]
    pub const fn unavailable(&self) -> Option<&Unavailable> {
        match self {
            Self::NoSandbox(why) | Self::Refused(why) => Some(why),
            Self::Off | Self::Enforced { .. } => None,
        }
    }
}

/// The machine's answer for a session whose work folder keeps `kept` places of tongs's own: the probe's, unless the
/// system cannot carve the first of them out of the allowance ([`KEEPS_A_KEPT_PLACE`]), when that place is the named
/// reason the sandbox is unavailable.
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

/// How one command is confined: not at all, or to the places a [`SandboxState::Enforced`] session allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confine {
    /// Started as a plain child of the host.
    Unconfined,
    /// Started confined to the work folder and the session's temp folder.
    Work(Arc<WorkConfinement>),
}

/// What the kept places are in the words of a state: `None` when there are none.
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

/// The places a confined command may write, the places of tongs's own among them that it may not, and the engine that
/// holds it to both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkConfinement {
    engine: Engine,
    roots: Vec<PathBuf>,
    temp: Option<PathBuf>,
    kept: Vec<Kept>,
    devices: Vec<PathBuf>,
}

impl WorkConfinement {
    /// What enforces it.
    #[must_use]
    pub const fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The work folder's roots: writable, with everything below them.
    #[must_use]
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// The session's temp folder, writable, when the host made one.
    #[must_use]
    pub fn temp(&self) -> Option<&Path> {
        self.temp.as_deref()
    }

    /// The places of tongs's own inside a writable folder, read-only to the command.
    #[must_use]
    pub fn kept(&self) -> &[Kept] {
        &self.kept
    }

    /// The device nodes a confined program may open for writing besides the places above: none, except for a browser
    /// asked to draw on the graphics card (`WorkConfinement::with_devices`).
    #[must_use]
    pub fn devices(&self) -> &[PathBuf] {
        &self.devices
    }

    /// Every place the engine is told a program may write, in order, each with what it may do there: the work folders
    /// and the temp folder with everything below them, then `/dev/null`, then the device nodes this confinement names, each
    /// as one file. The one list the engine builds its rules from, so what is listed is what is open.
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

    /// The same engine holding a program to `folder` as the one place it may write: not the work folder, not the rest
    /// of the session's temp folder. For a program that has no business writing the work (the `page` tool's browser,
    /// which writes only its profile).
    #[must_use]
    pub(crate) fn only(&self, folder: PathBuf) -> Self {
        Self {
            engine: self.engine.clone(),
            roots: Vec::new(),
            temp: Some(folder),
            kept: Vec::new(),
            devices: Vec::new(),
        }
    }

    /// This confinement with `devices` (files, or folders of device nodes) opened for writing besides its places: the
    /// opening of a node is all it grants, so no file is made, removed or renamed below them. For the one program that
    /// talks to a driver by a node, the browser that is asked to draw on the graphics card.
    #[must_use]
    pub(crate) fn with_devices(&self, devices: Vec<PathBuf>) -> Self {
        Self {
            devices,
            ..self.clone()
        }
    }
}

/// What a program may do at a place of [`WorkConfinement::write_rules`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(target_os = "linux", test))]
pub(crate) enum WritePlace {
    /// Create, change, delete, rename and truncate, for everything below the folder.
    Folder,
    /// Open one device node (or file) for writing and truncate it: nothing that makes, removes or renames a file, and no
    /// folder is opened by it.
    Node,
}

impl Confine {
    /// The level a result's hint speaks of: the sandbox this command ran under.
    #[must_use]
    pub const fn level(&self) -> Sandbox {
        match self {
            Self::Unconfined => Sandbox::Off,
            Self::Work(_) => Sandbox::WorkFolder,
        }
    }

    /// The session temp folder a confined command gets as `TMPDIR`.
    pub(crate) fn temp(&self) -> Option<&Path> {
        match self {
            Self::Unconfined => None,
            Self::Work(work) => work.temp(),
        }
    }

    /// The command line to start for `argv`: `argv` itself, or on macOS the line `sandbox-exec` wraps it in.
    ///
    /// # Errors
    ///
    /// [`SandboxError::Apply`] when a folder of the confinement cannot be resolved for the profile.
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

/// Landlock restricts the thread the command is started from, so the line is the command's own.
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

/// Applies the restriction of `work` to the calling thread, for the engine this system has.
///
/// # Errors
///
/// [`SandboxError::Apply`] and [`SandboxError::NotEnforced`] from the engine; [`SandboxError::WrongEngine`] when
/// `work` names an engine this build cannot run.
#[cfg(target_os = "linux")]
pub(crate) fn restrict_this_thread(work: &WorkConfinement) -> Result<(), SandboxError> {
    match &work.engine {
        Engine::Landlock { .. } => linux::restrict_this_thread(work),
        Engine::Seatbelt => Err(SandboxError::WrongEngine {
            engine: work.engine.words(),
        }),
    }
}

/// The two halves of the restriction on their own, for the cost measurement in `local.rs`.
#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux::{landlock_this_thread, seccomp_this_thread};

#[cfg(test)]
mod tests;
