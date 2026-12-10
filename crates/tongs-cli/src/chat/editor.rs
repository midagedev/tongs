//! The person's editor: which one, how it is run on the composer's text, and what a run of it comes back with.
//!
//! - **Which editor** is a process input, read once at the top of the chat (`VISUAL`, then `EDITOR`: the first of the two
//!   that holds more than white space decides, even when its value cannot be used, so a typo is named and not skipped)
//!   and handed down as an [`Editor`]. There is no default: unset, the key answers by name how to set one.
//! - **The value is a command line**, split into words by one rule ([`CommandLine::split`]) and never run through a
//!   shell: the editor is the first word, and the file is added as the last argument.
//! - **The file** is private (mode 0600, in a directory the chat makes under its state directory, mode 0700), named
//!   `*.md` so an editor picks a prose mode, and removed on every way out ([`Scratch`]: its drop removes it, so a
//!   panic, a dropped task and an editor that failed all leave nothing). It holds the composer's text and one newline.
//! - **What comes back** is an [`Outcome`], one variant for every way it can end. The composer's text is replaced
//!   only by [`Outcome::Replaced`]; every other outcome leaves it as it was, and each is named to the person.
//! - **Running it** is one seam ([`Run`]): the real one spawns the process with the terminal's three descriptors; a test's
//!   writes the file and answers with an exit.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use tongs_tui::Edited;

/// The most bytes of text the editor may bring back. Over it the composer keeps its old text.
// PIN(2026-12-11): design value; 1 MiB is far past any prompt a person writes, and a composer that held more would be
// slow to lay out on every key.
pub(crate) const MAX_BYTES: u64 = 1 << 20;

/// How many names are tried for the file when the one chosen exists already (a file a crashed chat left).
const NAME_TRIES: u32 = 16;

/// What the chat needs to run the person's editor: which one, and where its file goes.
#[derive(Clone, Debug)]
pub(crate) struct Editing {
    /// The person's editor, from their environment.
    pub(crate) editor: Editor,
    /// The folder the editor's file is made in: the chat's own, under its state directory.
    pub(crate) dir: PathBuf,
    /// This process's id, which names the file so that two chats never share one.
    pub(crate) pid: u32,
}

/// The words of an editor's command line: the program and its arguments, at least the program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommandLine {
    program: String,
    arguments: Vec<String>,
}

/// Why a value cannot be read as a command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unclosed {
    /// A quote that was opened and not closed.
    Quote(char),
    /// A backslash with nothing after it.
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
    /// Splits `value` into words, the rule being this and nothing more: words are separated by unquoted white space; a
    /// single quote keeps every character up to the next single quote; a double quote keeps every character up to the
    /// next double quote, except that a backslash before `"` or `\` stands for that character; outside quotes a
    /// backslash stands for the character after it; quotes joined to text make one word, and `""` is an empty word.
    /// Nothing is expanded: `$HOME`, `~`, `*`, `;`, `|` and `&` are characters of a word. `Ok(None)` when `value` holds
    /// no word.
    ///
    /// # Errors
    ///
    /// [`Unclosed`] when a quote or a trailing backslash is left open.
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

    /// The program, as the person wrote it.
    pub(crate) fn program(&self) -> &str {
        &self.program
    }

    /// The program's own arguments, before the file.
    pub(crate) fn arguments(&self) -> &[String] {
        &self.arguments
    }
}

/// The variable a value was read from, for the words that name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Variable {
    /// `VISUAL`.
    Visual,
    /// `EDITOR`.
    Editor,
}

impl Variable {
    /// Its name.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Variable::Visual => "VISUAL",
            Variable::Editor => "EDITOR",
        }
    }
}

/// Why a variable that is set cannot name an editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unusable {
    /// Its value is not text.
    NotText,
    /// Its value has a quote or a backslash left open.
    Unclosed(Unclosed),
}

/// The editor the person has, as the process's variables name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Editor {
    /// Neither `VISUAL` nor `EDITOR` holds a value: the key says how to set one, and nothing is guessed.
    Unset,
    /// This command line, read from this variable.
    Set(Variable, CommandLine),
    /// This variable is set and cannot be read as a command line.
    Unusable(Variable, Unusable),
}

impl Editor {
    /// The editor `visual` and `editor` (the values of `VISUAL` and `EDITOR`, as the process has them) name: the first
    /// of them that holds more than white space decides.
    pub(crate) fn of(visual: Option<OsString>, editor: Option<OsString>) -> Editor {
        [(Variable::Visual, visual), (Variable::Editor, editor)]
            .into_iter()
            .find_map(|(variable, value)| Self::read(variable, value?))
            .unwrap_or(Editor::Unset)
    }

    /// `value` of `variable` as an editor; `None` when it holds no word, so the next variable is looked at.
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

impl Editor {
    /// The command line to run, or the refusal that says by name why there is none and how to set one.
    ///
    /// # Errors
    ///
    /// [`Edited::Kept`] with the words: no editor is set, or the variable that is cannot be read as a command line.
    pub(crate) fn line(&self) -> Result<&CommandLine, Edited> {
        match self {
            Editor::Set(_, line) => Ok(line),
            Editor::Unset => Err(kept(
                "no_editor: neither VISUAL nor EDITOR is set",
                "set one to your editor's command (EDITOR=nano, or VISUAL='code --wait') and start tongs again",
            )),
            Editor::Unusable(variable, why) => {
                let what = match why {
                    Unusable::NotText => "its value is not text".to_owned(),
                    Unusable::Unclosed(unclosed) => unclosed.to_string(),
                };
                Err(kept(
                    &format!(
                        "editor_unusable: {} cannot be read as a command: {what}",
                        variable.name()
                    ),
                    &format!(
                        "fix {} (words are split like a shell's, but no shell runs them) and start tongs again",
                        variable.name()
                    ),
                ))
            }
        }
    }
}

/// The words of a refusal that leaves the composer as it was.
fn kept(reason: &str, next_step: &str) -> Edited {
    Edited::Kept {
        reason: reason.to_owned(),
        next_step: next_step.to_owned(),
    }
}

/// How the editor's process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// It exited with this status.
    Exited(i32),
    /// A signal ended it (Unix: its number).
    Signaled(i32),
    /// It ended and the system says neither how nor by which signal.
    Unknown,
}

/// The editor's process could not be started.
#[derive(Debug)]
pub(crate) struct NotStarted {
    /// The program that was tried.
    pub(crate) program: String,
    /// The system's reason.
    pub(crate) error: io::Error,
}

/// Runs the editor on a file, with the terminal. The one place a process is spawned: the real seam is [`Spawn`], a
/// test's writes the file and says how it ended.
pub(crate) trait Run: Send + Sync {
    /// Starts `line` with `file` as its last argument and waits for it to end. The process is killed if the future is
    /// dropped.
    fn run(
        &self,
        line: &CommandLine,
        file: &Path,
    ) -> impl Future<Output = Result<Ended, NotStarted>> + Send;
}

/// The real editor: a process with the chat's standard input, output and error, which are the terminal.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Spawn;

impl Run for Spawn {
    async fn run(&self, line: &CommandLine, file: &Path) -> Result<Ended, NotStarted> {
        let not_started = |error| NotStarted {
            program: line.program().to_owned(),
            error,
        };
        let mut child = tokio::process::Command::new(line.program())
            .args(line.arguments())
            .arg(file)
            .kill_on_drop(true)
            .spawn()
            .map_err(not_started)?;
        let status = child.wait().await.map_err(not_started)?;
        Ok(ended(status))
    }
}

/// How `status` ended the process.
#[cfg(unix)]
fn ended(status: std::process::ExitStatus) -> Ended {
    use std::os::unix::process::ExitStatusExt as _;
    match (status.code(), status.signal()) {
        (Some(code), _) => Ended::Exited(code),
        (None, Some(signal)) => Ended::Signaled(signal),
        (None, None) => Ended::Unknown,
    }
}

/// How `status` ended the process.
#[cfg(not(unix))]
fn ended(status: std::process::ExitStatus) -> Ended {
    status.code().map_or(Ended::Unknown, Ended::Exited)
}

/// What an editor session came back with. The composer's text is replaced only by [`Outcome::Replaced`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The editor ended well and the file holds other text than it was given: this is the text, one trailing newline
    /// removed.
    Replaced(String),
    /// The editor ended well and the file holds what it was given.
    Unchanged,
    /// The editor ended well and the file is empty or a newline: the composer keeps its text (to clear it is Ctrl-C).
    Empty,
    /// The file is larger than [`MAX_BYTES`] (this many bytes at least).
    TooLarge {
        /// The size the file was found to have, or the cap plus one when the read stopped at the cap.
        bytes: u64,
    },
    /// The file is not valid UTF-8.
    NotText,
    /// The editor ended with a status other than 0 (an editor that quits without saving says so this way).
    Failed {
        /// The program.
        program: String,
        /// The status.
        status: i32,
    },
    /// A signal ended the editor, or the system says only that it ended badly.
    Killed {
        /// The program.
        program: String,
        /// The signal, when the system says which.
        signal: Option<i32>,
    },
    /// The editor could not be started: it is not found, or not allowed to run.
    NotStarted {
        /// The program.
        program: String,
        /// What the system said.
        reason: String,
        /// Whether the program was not found (the person's setting names none that is installed).
        missing: bool,
    },
    /// The file could not be made or read.
    File {
        /// What was being done.
        what: &'static str,
        /// What the system said.
        reason: String,
    },
}

impl Outcome {
    /// What the UI is told: the text the composer holds from now, or that it keeps its own and why, in the refusal grammar
    /// (`<name>: <what> — <next step>`), which names the program and the status where there are any.
    pub(crate) fn edited(self) -> Edited {
        match self {
            Outcome::Replaced(text) => Edited::Text { text },
            Outcome::Unchanged => Edited::Unchanged,
            Outcome::Empty => kept(
                "edit_empty: the file the editor saved is empty",
                "the composer keeps its text; Ctrl-C clears it",
            ),
            Outcome::TooLarge { .. } => kept(
                &format!("edit_too_large: the file the editor saved is over {MAX_BYTES} bytes"),
                "the composer keeps its text; save a shorter one",
            ),
            Outcome::NotText => kept(
                "edit_not_text: the file the editor saved is not UTF-8 text",
                "the composer keeps its text; save the file as UTF-8",
            ),
            Outcome::Failed { program, status } => kept(
                &format!("editor_failed: {program} ended with status {status}"),
                "the composer keeps its text; an editor that quits without saving ends this way",
            ),
            Outcome::Killed { program, signal } => kept(
                &match signal {
                    Some(signal) => {
                        format!("editor_killed: {program} was ended by signal {signal}")
                    }
                    None => {
                        format!("editor_killed: {program} ended and the system did not say how")
                    }
                },
                "the composer keeps its text",
            ),
            Outcome::NotStarted {
                program,
                reason,
                missing,
            } => kept(
                &format!("editor_not_started: {program} could not be started: {reason}"),
                if missing {
                    "the composer keeps its text; set VISUAL or EDITOR to an editor that is installed"
                } else {
                    "the composer keeps its text; check that VISUAL or EDITOR names a program you may run"
                },
            ),
            Outcome::File { what, reason } => kept(
                &format!("edit_file: {what} failed: {reason}"),
                "the composer keeps its text",
            ),
        }
    }
}

/// The file the editor works on. Its drop removes it, whatever ends the session: a normal end, an editor that failed, a
/// dropped task, an unwinding panic.
#[derive(Debug)]
pub(crate) struct Scratch {
    path: PathBuf,
}

impl Scratch {
    /// Makes the file `<dir>/<stem>-<n>.md` (the first `n` from 0 that is free) with mode 0600, holding `text` and one
    /// newline. `dir` is made (mode 0700) when it is not there.
    ///
    /// # Errors
    ///
    /// The system's error when the directory or the file cannot be made or written, or when [`NAME_TRIES`] names are
    /// taken.
    pub(crate) fn create(dir: &Path, stem: &str, text: &str) -> io::Result<Scratch> {
        make_dir(dir)?;
        for n in 0..NAME_TRIES {
            let path = dir.join(format!("{stem}-{n}.md"));
            match open_new(&path) {
                Ok(mut file) => {
                    // From here the guard owns the path: a failed write removes the file it made.
                    let scratch = Scratch { path };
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

    /// The file's path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// What the file holds now, at most [`MAX_BYTES`] and one byte more to tell that it was over.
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
        // R4 reason: a drop has no one to report to; a file that is gone already is what this wants, and one that cannot
        // be removed is in a directory the chat owns and holds the person's own text.
        fs::remove_file(&self.path).ok();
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

/// The text of `bytes` with one trailing newline (`\n`, or `\r\n`) removed.
fn without_newline(text: &str) -> &str {
    text.strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text)
}

/// What the file `scratch` holds, read after the editor ended well, as an outcome.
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

/// One editor session: the file made with `given`, `line` run on it through `run`, and what came back. The file is made
/// and read on the blocking pool (the loop's thread does not wait on the disk) and is removed on every way out.
///
/// # Cancel safety
///
/// Dropping the future kills the editor (the real seam's process is killed on drop) and removes the file.
pub(crate) async fn session<R: Run>(
    run: &R,
    line: &CommandLine,
    dir: PathBuf,
    stem: String,
    given: String,
) -> Outcome {
    let text = given.clone();
    let made = tokio::task::spawn_blocking(move || Scratch::create(&dir, &stem, &text)).await;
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
    let ended = match run.run(line, scratch.path()).await {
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
