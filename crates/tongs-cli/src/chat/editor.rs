use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use tokio::sync::mpsc;
use tongs_core::store::{Holder, HolderToken};
use tongs_core::tools::HeldEnv;
use tongs_tui::Edited;

use super::map::named_last;
use crate::exit::Exit;
use crate::launch::person_command;

// PIN(2026-12-11): design value; 1 MiB is far past any prompt a person writes, and a composer that held more would be
// slow to lay out on every key.
pub(crate) const MAX_BYTES: u64 = 1 << 20;

const NAME_TRIES: u32 = 16;

#[derive(Clone, Debug)]
pub(crate) struct Editing {
    pub(crate) editor: Editor,
    pub(crate) dir: PathBuf,
    pub(crate) holder: Holder,
    pub(crate) person: HeldEnv,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommandLine {
    program: String,
    arguments: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unclosed {
    Quote(char),
    Backslash,
}

impl fmt::Display for Unclosed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unclosed::Quote(quote) => write!(f, "a {quote} is opened and never closed"),
            Unclosed::Backslash => f.write_str("it ends with a backslash"),
        }
    }
}

impl CommandLine {
    pub(crate) fn split(value: &str) -> Result<Option<CommandLine>, Unclosed> {
        let mut words: Vec<String> = Vec::new();
        let mut word: Option<String> = None;
        let mut chars = value.chars();
        while let Some(c) = chars.next() {
            match c {
                '\'' => {
                    let text = word.get_or_insert_with(String::new);
                    loop {
                        match chars.next() {
                            Some('\'') => break,
                            Some(inside) => text.push(inside),
                            None => return Err(Unclosed::Quote('\'')),
                        }
                    }
                }
                '"' => {
                    let text = word.get_or_insert_with(String::new);
                    loop {
                        match chars.next() {
                            Some('"') => break,
                            Some('\\') => match chars.next() {
                                Some(escaped @ ('"' | '\\')) => text.push(escaped),
                                Some(other) => {
                                    text.push('\\');
                                    text.push(other);
                                }
                                None => return Err(Unclosed::Quote('"')),
                            },
                            Some(inside) => text.push(inside),
                            None => return Err(Unclosed::Quote('"')),
                        }
                    }
                }
                '\\' => match chars.next() {
                    Some(escaped) => word.get_or_insert_with(String::new).push(escaped),
                    None => return Err(Unclosed::Backslash),
                },
                c if c.is_ascii_whitespace() => words.extend(word.take()),
                c => word.get_or_insert_with(String::new).push(c),
            }
        }
        words.extend(word.take());
        let mut words = words.into_iter();
        Ok(words.next().map(|program| CommandLine {
            program,
            arguments: words.collect(),
        }))
    }

    pub(crate) fn program(&self) -> &str {
        &self.program
    }

    pub(crate) fn arguments(&self) -> &[String] {
        &self.arguments
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Variable {
    Visual,
    Editor,
}

impl Variable {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Variable::Visual => "VISUAL",
            Variable::Editor => "EDITOR",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unusable {
    NotText,
    Unclosed(Unclosed),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Editor {
    Unset,
    Set(Variable, CommandLine),
    Unusable(Variable, Unusable),
}

impl Editor {
    pub(crate) fn of(visual: Option<OsString>, editor: Option<OsString>) -> Editor {
        [(Variable::Visual, visual), (Variable::Editor, editor)]
            .into_iter()
            .find_map(|(variable, value)| Self::read(variable, value?))
            .unwrap_or(Editor::Unset)
    }

    fn read(variable: Variable, value: OsString) -> Option<Editor> {
        let Ok(text) = value.into_string() else {
            return Some(Editor::Unusable(variable, Unusable::NotText));
        };
        match CommandLine::split(&text) {
            Ok(Some(line)) => Some(Editor::Set(variable, line)),
            Ok(None) => None,
            Err(unclosed) => Some(Editor::Unusable(variable, Unusable::Unclosed(unclosed))),
        }
    }
}

const NONE_SET: &str = "neither VISUAL nor EDITOR is set";

const SET_ONE: &str =
    "set one to your editor's command (EDITOR=nano, or VISUAL='code --wait') and start tongs again";

impl Unusable {
    fn cannot_be_read(self, variable: Variable) -> String {
        let why = match self {
            Unusable::NotText => "its value is not text".to_owned(),
            Unusable::Unclosed(unclosed) => unclosed.to_string(),
        };
        format!("{} cannot be read as a command: {why}", variable.name())
    }
}

fn fix_it(variable: Variable) -> String {
    format!(
        "fix {} (words are split like a shell's, but no shell runs them) and start tongs again",
        variable.name()
    )
}

impl Editor {
    // WHY: `line` is the chat's key and says it in words with the name last; `command` is what `tongs memory` prints,
    // which leads with the name.
    pub(crate) fn line(&self) -> Result<&CommandLine, Edited> {
        match self {
            Editor::Set(_, line) => Ok(line),
            Editor::Unset => Err(kept(
                &format!("no editor to open: {NONE_SET}"),
                "no_editor",
                SET_ONE,
            )),
            Editor::Unusable(variable, why) => Err(kept(
                &why.cannot_be_read(*variable),
                "editor_unusable",
                &fix_it(*variable),
            )),
        }
    }

    pub(crate) fn command(&self) -> Result<&CommandLine, Refusal> {
        match self {
            Editor::Set(_, line) => Ok(line),
            Editor::Unset => Err(Refusal::of(&format!("no_editor: {NONE_SET}"), SET_ONE)),
            Editor::Unusable(variable, why) => Err(Refusal::of(
                &format!("editor_unusable: {}", why.cannot_be_read(*variable)),
                &fix_it(*variable),
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) reason: String,
    pub(crate) next_step: String,
}

impl Refusal {
    fn of(reason: &str, next_step: &str) -> Self {
        Self {
            reason: reason.to_owned(),
            next_step: next_step.to_owned(),
        }
    }
}

fn kept(words: &str, name: &str, next_step: &str) -> Edited {
    Edited::Kept {
        reason: named_last(words, name),
        next_step: next_step.to_owned(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    Exited(i32),
    Signaled(i32),
    Unknown,
}

#[derive(Debug)]
pub(crate) struct NotStarted {
    pub(crate) program: String,
    pub(crate) error: io::Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Passed {
    Terminate,
    HangUp,
    Quit,
}

impl Passed {
    pub(crate) const fn of(exit: Exit) -> Option<Passed> {
        match exit {
            Exit::Terminated => Some(Passed::Terminate),
            Exit::HungUp => Some(Passed::HangUp),
            Exit::Quit => Some(Passed::Quit),
            Exit::Ok
            | Exit::Usage
            | Exit::BadScript
            | Exit::NoScript
            | Exit::Unavailable
            | Exit::Internal
            | Exit::CantCreate
            | Exit::Output
            | Exit::TryAgain
            | Exit::Protocol
            | Exit::NoPermission
            | Exit::Config
            | Exit::Interrupted
            | Exit::Incomplete
            | Exit::Refused
            | Exit::TimedOut
            | Exit::FrozenRestore => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Word {
    Pass(Passed),
    Kill,
}

pub(crate) type Words = mpsc::UnboundedReceiver<Word>;

pub(crate) trait Run: Send + Sync {
    fn run(
        &self,
        line: &CommandLine,
        file: &Path,
        words: &mut Words,
    ) -> impl Future<Output = Result<Ended, NotStarted>> + Send;
}

#[derive(Clone, Debug)]
pub(crate) struct Spawn {
    pub(crate) person: HeldEnv,
}

impl Run for Spawn {
    async fn run(
        &self,
        line: &CommandLine,
        file: &Path,
        words: &mut Words,
    ) -> Result<Ended, NotStarted> {
        let not_started = |error| NotStarted {
            program: line.program().to_owned(),
            error,
        };
        let mut child = tokio::process::Command::from(person_command(&self.person, line.program()))
            .args(line.arguments())
            .arg(file)
            .kill_on_drop(true)
            .spawn()
            .map_err(not_started)?;
        let status = loop {
            tokio::select! {
                status = child.wait() => break status,
                word = words.recv() => match word {
                    Some(word) => tell(&mut child, word),
                    None => break child.wait().await,
                },
            }
        };
        Ok(ended(status.map_err(not_started)?))
    }
}

fn tell(child: &mut tokio::process::Child, word: Word) {
    match word {
        Word::Kill => {
            // WHY: a child that has ended already is what a kill wants.
            child.start_kill().ok();
        }
        Word::Pass(passed) => pass(child, passed),
    }
}

#[cfg(unix)]
fn pass(child: &tokio::process::Child, passed: Passed) {
    use rustix::process::{Pid, Signal, kill_process};
    let signal = match passed {
        Passed::Terminate => Signal::TERM,
        Passed::HangUp => Signal::HUP,
        Passed::Quit => Signal::QUIT,
    };
    let pid = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw);
    if let Some(pid) = pid {
        // WHY: a process that ended between the check and the signal is what the signal wanted.
        kill_process(pid, signal).ok();
    }
}

#[cfg(not(unix))]
fn pass(child: &mut tokio::process::Child, _passed: Passed) {
    // WHY: a child that has ended already is what this wants.
    child.start_kill().ok();
}

#[cfg(unix)]
fn ended(status: std::process::ExitStatus) -> Ended {
    use std::os::unix::process::ExitStatusExt as _;
    match (status.code(), status.signal()) {
        (Some(code), _) => Ended::Exited(code),
        (None, Some(signal)) => Ended::Signaled(signal),
        (None, None) => Ended::Unknown,
    }
}

#[cfg(not(unix))]
fn ended(status: std::process::ExitStatus) -> Ended {
    status.code().map_or(Ended::Unknown, Ended::Exited)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Replaced(String),
    Unchanged,
    Empty,
    TooLarge {
        bytes: u64,
    },
    NotText,
    Failed {
        program: String,
        status: i32,
    },
    Killed {
        program: String,
        signal: Option<i32>,
    },
    NotStarted {
        program: String,
        reason: String,
        missing: bool,
    },
    File {
        what: &'static str,
        reason: String,
    },
    Unavailable {
        reason: String,
    },
}

impl Outcome {
    pub(crate) fn edited(self) -> Edited {
        match self {
            Outcome::Replaced(text) => Edited::Text { text },
            Outcome::Unchanged => Edited::Unchanged,
            Outcome::Empty => kept(
                "the file the editor saved is empty",
                "edit_empty",
                "the composer keeps its text; Ctrl-C clears it",
            ),
            Outcome::TooLarge { .. } => kept(
                &format!("the file the editor saved is over {MAX_BYTES} bytes"),
                "edit_too_large",
                "the composer keeps its text; save a shorter one",
            ),
            Outcome::NotText => kept(
                "the file the editor saved is not UTF-8 text",
                "edit_not_text",
                "the composer keeps its text; save the file as UTF-8",
            ),
            Outcome::Failed { program, status } => kept(
                &format!("{program} ended with status {status}"),
                "editor_failed",
                "the composer keeps its text; an editor that quits without saving ends this way",
            ),
            Outcome::Killed { program, signal } => kept(
                &match signal {
                    Some(signal) => format!("{program} was ended by signal {signal}"),
                    None => format!("{program} ended and the system did not say how"),
                },
                "editor_killed",
                "the composer keeps its text",
            ),
            Outcome::NotStarted {
                program,
                reason,
                missing,
            } => kept(
                &format!("{program} could not be started: {reason}"),
                "editor_not_started",
                if missing {
                    "the composer keeps its text; set VISUAL or EDITOR to an editor that is installed"
                } else {
                    "the composer keeps its text; check that VISUAL or EDITOR names a program you may run"
                },
            ),
            Outcome::File { what, reason } => kept(
                &format!("{what} failed: {reason}"),
                "edit_file",
                "the composer keeps its text",
            ),
            Outcome::Unavailable { reason } => kept(
                &format!("the editor did not open: {reason}"),
                "edit_unavailable",
                "the composer keeps its text",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Stem(String);

impl Stem {
    fn new(holder: Holder, n: u32) -> Stem {
        Stem(format!("tongs-{}-{n}", holder.token()))
    }

    fn of(name: &str) -> Option<Stem> {
        let file = name
            .strip_suffix(".lock")
            .map(|stem| format!("{stem}.md"))
            .or_else(|| name.strip_suffix('~').map(str::to_owned))
            .or_else(|| {
                name.strip_prefix('.')
                    .and_then(|swap| swap.strip_suffix(".swp"))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| name.to_owned());
        let stem = file.strip_suffix(".md")?.to_owned();
        let (token, n) = stem.strip_prefix("tongs-")?.split_once('-')?;
        let ours = token.parse::<HolderToken>().is_ok()
            && !n.is_empty()
            && n.bytes().all(|digit| digit.is_ascii_digit());
        ours.then_some(Stem(stem))
    }

    fn file(&self) -> String {
        format!("{}.md", self.0)
    }

    fn lock(&self) -> String {
        format!("{}.lock", self.0)
    }

    fn names(&self) -> Vec<String> {
        let file = self.file();
        let mut names = derived(&file).to_vec();
        names.insert(0, file);
        names.push(self.lock());
        names
    }

    fn sweep(&self, dir: &Path) {
        let held = match OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(self.lock()))
        {
            Ok(file) => match file.try_lock() {
                Ok(()) => Some(file),
                Err(TryLockError::WouldBlock | TryLockError::Error(_)) => return,
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return,
        };
        for name in self.names() {
            // WHY: a name that is not there is what this wants; one that cannot be removed waits for the next start.
            fs::remove_file(dir.join(name)).ok();
        }
        if let Some(file) = held {
            // WHY: let the lock go by name, as `Lock` does.
            file.unlock().ok();
        }
    }
}

fn derived(file: &str) -> [String; 2] {
    [format!(".{file}.swp"), format!("{file}~")]
}

pub(crate) fn sweep(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let stems: BTreeSet<Stem> = tongs_core::sort::sorted_set(
        entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().and_then(Stem::of)),
    );
    for stem in stems {
        stem.sweep(dir);
    }
}

#[derive(Debug)]
struct Lock {
    path: PathBuf,
    file: File,
}

impl Lock {
    fn take(path: PathBuf) -> io::Result<Option<Lock>> {
        let file = match open_new(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
            Err(error) => return Err(error),
        };
        let lock = Lock { path, file };
        match lock.file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        Ok(names_it(&lock.file, &lock.path)?.then_some(lock))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // WHY: a drop has no one to report to; a file that is gone already is what this wants.
        fs::remove_file(&self.path).ok();
        self.file.unlock().ok();
    }
}

#[cfg(unix)]
fn names_it(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;
    let open = file.metadata()?;
    match fs::symlink_metadata(path) {
        Ok(named) => Ok((named.dev(), named.ino()) == (open.dev(), open.ino())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(not(unix))]
fn names_it(_file: &File, _path: &Path) -> io::Result<bool> {
    Ok(true)
}

#[derive(Debug)]
pub(crate) struct Scratch {
    path: PathBuf,
    _lock: Lock,
}

impl Scratch {
    pub(crate) fn create(dir: &Path, holder: Holder, text: &str) -> io::Result<Scratch> {
        make_dir(dir)?;
        for n in 0..NAME_TRIES {
            let stem = Stem::new(holder, n);
            let Some(lock) = Lock::take(dir.join(stem.lock()))? else {
                continue;
            };
            let path = dir.join(stem.file());
            match open_new(&path) {
                Ok(mut file) => {
                    let scratch = Scratch { path, _lock: lock };
                    file.write_all(text.as_bytes())?;
                    file.write_all(b"\n")?;
                    file.flush()?;
                    return Ok(scratch);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("the {NAME_TRIES} names tried for the file are taken"),
        ))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        File::open(&self.path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // WHY: a drop has no one to report to; a file that is gone already is what this wants, and one that cannot
        // be removed is in a directory the chat owns and holds the person's own text.
        fs::remove_file(&self.path).ok();
        let name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        for sibling in derived(&name) {
            fs::remove_file(self.path.with_file_name(sibling)).ok();
        }
    }
}

#[cfg(unix)]
fn make_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn make_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_new(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_new(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

fn without_newline(text: &str) -> &str {
    text.strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text)
}

fn read_back(scratch: &Scratch, given: &str) -> Outcome {
    let bytes = match scratch.read() {
        Ok(bytes) => bytes,
        Err(error) => {
            return Outcome::File {
                what: "reading the file the editor saved",
                reason: error.to_string(),
            };
        }
    };
    if u64::try_from(bytes.len()).is_ok_and(|len| len > MAX_BYTES) {
        return Outcome::TooLarge {
            bytes: MAX_BYTES + 1,
        };
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Outcome::NotText;
    };
    let text = without_newline(&text);
    if text.is_empty() {
        Outcome::Empty
    } else if text == given {
        Outcome::Unchanged
    } else {
        Outcome::Replaced(text.to_owned())
    }
}

pub(crate) async fn session<R: Run>(
    run: &R,
    line: &CommandLine,
    dir: PathBuf,
    holder: Holder,
    given: String,
    words: &mut Words,
) -> Outcome {
    let text = given.clone();
    let made = tokio::task::spawn_blocking(move || Scratch::create(&dir, holder, &text)).await;
    let scratch = match made {
        Ok(Ok(scratch)) => scratch,
        Ok(Err(error)) => {
            return Outcome::File {
                what: "making the file for the editor",
                reason: error.to_string(),
            };
        }
        Err(error) => {
            return Outcome::File {
                what: "making the file for the editor",
                reason: error.to_string(),
            };
        }
    };
    let ended = match run.run(line, scratch.path(), words).await {
        Ok(ended) => ended,
        Err(NotStarted { program, error }) => {
            return Outcome::NotStarted {
                missing: error.kind() == io::ErrorKind::NotFound,
                reason: error.to_string(),
                program,
            };
        }
    };
    let program = line.program().to_owned();
    match ended {
        Ended::Exited(0) => {}
        Ended::Exited(status) => return Outcome::Failed { program, status },
        Ended::Signaled(signal) => {
            return Outcome::Killed {
                program,
                signal: Some(signal),
            };
        }
        Ended::Unknown => {
            return Outcome::Killed {
                program,
                signal: None,
            };
        }
    }
    let read = tokio::task::spawn_blocking(move || read_back(&scratch, &given)).await;
    match read {
        Ok(outcome) => outcome,
        Err(error) => Outcome::File {
            what: "reading the file the editor saved",
            reason: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests;
