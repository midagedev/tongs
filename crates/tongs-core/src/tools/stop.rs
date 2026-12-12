//! The stop checks a person configures (the config key `stop_checks`): the rows the stop check runs before it accepts
//! the end of a turn (design §7.10, `run::check`). This is the seat, as [`super::PageSeat`] is: what a row is, the rule
//! a row must keep, and what a session remembers of the rows it could not pay. Which rows are due, how one runs and what
//! a stop says are `run::check`'s.
//!
//! A row is a command the person named, run as a `shell` call of the model's is. Nothing is guessed from the folder and
//! nothing is installed.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use ignore::Match;
use ignore::overrides::{Override, OverrideBuilder};
use thiserror::Error;

use super::cx::ShellConfig;
use crate::units::Millis;

/// The most characters a check's name has.
// PIN(2026-12-13): design value: a line and a note name a check by it, and 32 holds `typecheck` four times over.
pub const NAME_MAX: usize = 32;

/// The folder a glob of a row is read against: each path is joined to it, so the glob is relative to the folder that
/// holds the file.
const ROOT: &str = "/";

/// The stop checks a person configured, in the order written. The default is none: a session made without one checks
/// pages as it always did and nothing else.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopChecks {
    rows: Vec<Arc<StopCheckSpec>>,
}

impl StopChecks {
    /// No stop check.
    #[must_use]
    pub const fn none() -> Self {
        Self { rows: Vec::new() }
    }

    /// This table with a row after its last: `command` runs through `sh -c` when a file `when` names changed, for at most
    /// `timeout`, under the name `name`.
    ///
    /// # Errors
    ///
    /// [`StopCheckError::Name`] for a name that is empty, over [`NAME_MAX`] or holds another character than a letter, a
    /// digit, `_` or `-`; [`StopCheckError::Twice`] for a name the table has; [`StopCheckError::Command`] for a command
    /// that is blank; [`StopCheckError::When`] for a glob that is blank or not a glob, and [`StopCheckError::Exclude`]
    /// for one that starts with `!`; [`StopCheckError::Timeout`] for a time that is not whole seconds from 1 s to
    /// [`ShellConfig::MAX_TIMEOUT`].
    pub fn with(
        mut self,
        name: &str,
        command: &str,
        when: &str,
        timeout: Millis,
    ) -> Result<Self, StopCheckError> {
        if !kept_name(name) {
            return Err(StopCheckError::Name {
                name: name.to_owned(),
            });
        }
        if command.trim().is_empty() {
            return Err(StopCheckError::Command {
                name: name.to_owned(),
            });
        }
        let when = When::new(when)?;
        kept_time(timeout)?;
        if self.rows.iter().any(|row| row.name == name) {
            return Err(StopCheckError::Twice {
                name: name.to_owned(),
            });
        }
        self.rows.push(Arc::new(StopCheckSpec {
            name: name.to_owned(),
            command: command.to_owned(),
            when,
            timeout,
        }));
        Ok(self)
    }

    /// The rows, in the order written.
    pub fn rows(&self) -> impl Iterator<Item = &Arc<StopCheckSpec>> {
        self.rows.iter()
    }

    /// Whether no row is configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// Whether `timeout` is a time a stop check's command may take: whole seconds from 1 to the ceiling a `shell` call has,
/// so a stop check never runs longer than a `shell` call may.
fn kept_time(timeout: Millis) -> Result<(), StopCheckError> {
    let millis = timeout.get();
    if millis == 0 || !millis.is_multiple_of(1000) || millis > ShellConfig::MAX_TIMEOUT.get() {
        return Err(StopCheckError::Timeout {
            given: timeout,
            ceiling: ShellConfig::MAX_TIMEOUT,
        });
    }
    Ok(())
}

/// Whether `name` is a name a check keeps: 1 to [`NAME_MAX`] of ASCII letters, digits, `_` and `-`.
fn kept_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// One configured stop check of the command kind: what it runs, for which files, and how long it may take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopCheckSpec {
    name: String,
    command: String,
    when: When,
    timeout: Millis,
}

impl StopCheckSpec {
    /// The name a line and a note give this check.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The command, as the person wrote it: `sh -c` runs it.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    /// The glob of the files whose change makes this check due, as it was written.
    #[must_use]
    pub fn glob(&self) -> &str {
        self.when.source()
    }

    /// Whether a change of the file at `path` (relative to the folder that holds it) makes this check due.
    #[must_use]
    pub fn names(&self, path: &str) -> bool {
        self.when.names(path)
    }

    /// How long the command may run before it is ended: what a `shell` call gets for `timeout_s`.
    #[must_use]
    pub const fn timeout(&self) -> Millis {
        self.timeout
    }
}

/// The files whose change makes a stop check due: one glob, relative to the folder that holds them, in the syntax
/// `grep` takes its `glob` (a line of `.gitignore`: `*` stops at `/`, `**` crosses it, a line with no `/` matches at
/// any depth, and `src/` matches a folder only, so a folder's files are written `src/**`).
#[derive(Clone, Debug)]
struct When {
    source: String,
    glob: Override,
}

impl When {
    /// The glob `text` names.
    ///
    /// # Errors
    ///
    /// [`StopCheckError::When`] for a glob that is blank or does not parse; [`StopCheckError::Exclude`] for one that
    /// starts with `!`.
    fn new(text: &str) -> Result<Self, StopCheckError> {
        if text.trim().is_empty() {
            return Err(StopCheckError::When {
                when: text.to_owned(),
            });
        }
        if text.starts_with('!') {
            return Err(StopCheckError::Exclude {
                when: text.to_owned(),
            });
        }
        let mut builder = OverrideBuilder::new(ROOT);
        let refused = || StopCheckError::When {
            when: text.to_owned(),
        };
        builder.add(text).map_err(|_| refused())?;
        let glob = builder.build().map_err(|_| refused())?;
        Ok(Self {
            source: text.to_owned(),
            glob,
        })
    }

    /// Whether the file at `path` is one the glob names.
    fn names(&self, path: &str) -> bool {
        matches!(
            self.glob.matched(Path::new(ROOT).join(path), false),
            Match::Whitelist(_)
        )
    }

    /// The glob as it was written.
    fn source(&self) -> &str {
        &self.source
    }
}

impl PartialEq for When {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl Eq for When {}

/// Why a row of stop checks was refused.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum StopCheckError {
    /// The name is empty, too long or holds another character than a letter, a digit, `_` or `-`.
    #[error(
        "stop_check_name: `{name}` is not a name for a stop check — write 1 to {} of letters, digits, `_` or `-`",
        NAME_MAX
    )]
    Name {
        /// What was given.
        name: String,
    },
    /// Two rows have the name.
    #[error(
        "stop_check_name_twice: `{name}` is named twice — give each stop check a name of its own"
    )]
    Twice {
        /// The name.
        name: String,
    },
    /// The command is blank.
    #[error(
        "stop_check_command: the command of the stop check `{name}` is blank — write the command tongs runs with sh -c"
    )]
    Command {
        /// The row's name.
        name: String,
    },
    /// The glob is blank or is not one.
    #[error(
        "stop_check_when: `{when}` is not a glob of files — write it as grep takes its glob, for example src/** or *.rs"
    )]
    When {
        /// What was given.
        when: String,
    },
    /// The glob starts with `!`, which leaves files out.
    #[error(
        "stop_check_when: `{when}` starts with `!`, which leaves files out — write the files the stop check is due for"
    )]
    Exclude {
        /// What was given.
        when: String,
    },
    /// The time is not whole seconds from 1 s to the ceiling of a `shell` call.
    #[error(
        "stop_check_timeout: {given} is not a time a stop check may take — write whole seconds from 1 s to {ceiling}"
    )]
    Timeout {
        /// What was given.
        given: Millis,
        /// The most, the ceiling of a `shell` call.
        ceiling: Millis,
    },
}

impl StopCheckError {
    /// The stable name, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Name { .. } => "stop_check_name",
            Self::Twice { .. } => "stop_check_name_twice",
            Self::Command { .. } => "stop_check_command",
            Self::When { .. } | Self::Exclude { .. } => "stop_check_when",
            Self::Timeout { .. } => "stop_check_timeout",
        }
    }
}

/// What a session remembers of the stop checks it could not pay, so that each is said once and none is paid for at every
/// turn: a check the gate held is said once for a reason, and a check that could not be started is not tried again. A
/// handle shared by every clone of the context, as the checks of written files are.
#[derive(Debug, Default)]
pub(crate) struct Unpaid {
    said: Mutex<BTreeMap<String, Owed>>,
}

/// What was said of a check.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Owed {
    /// The gate held it for this reason, and the line was given.
    Held(String),
    /// It could not be started, and the line was given.
    NotStarted,
}

impl Unpaid {
    /// Whether a check the gate holds for `reason` was said in this session: `false` when it was, for this same reason.
    /// Remembers it otherwise.
    pub(crate) fn held(&self, name: &str, reason: &str) -> bool {
        let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(said.get(name), Some(Owed::Held(said)) if said == reason) {
            return false;
        }
        said.insert(name.to_owned(), Owed::Held(reason.to_owned()));
        true
    }

    /// Remembers that the check `name` could not be started: it is not tried again in this session.
    pub(crate) fn not_started(&self, name: &str) {
        self.said
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_owned(), Owed::NotStarted);
    }

    /// Whether the check `name` could not be started in this session.
    pub(crate) fn is_unstarted(&self, name: &str) -> bool {
        matches!(
            self.said
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(name),
            Some(Owed::NotStarted)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{NAME_MAX, StopCheckError, StopChecks, When};
    use crate::units::Millis;

    fn checks(when: &str) -> Result<StopChecks, StopCheckError> {
        StopChecks::none().with("build", "cargo check", when, Millis::new(120_000))
    }

    #[test]
    fn a_glob_names_files_the_way_grep_s_glob_does_relative_to_their_folder() {
        for (when, yes, no) in [
            (
                "src/**",
                vec!["src/lib.rs", "src/a/b.rs"],
                vec!["lib.rs", "other/src/lib.rs"],
            ),
            (
                "**/*.rs",
                vec!["lib.rs", "a/b/c.rs"],
                vec!["lib.md", "lib.rs.txt"],
            ),
            ("*.rs", vec!["lib.rs", "deep/lib.rs"], vec!["lib.md"]),
            (
                "src/*.rs",
                vec!["src/lib.rs"],
                vec!["lib.rs", "src/a/lib.rs"],
            ),
            ("/Cargo.toml", vec!["Cargo.toml"], vec!["a/Cargo.toml"]),
        ] {
            let row = checks(when).expect("a glob").rows().next().cloned();
            let row = row.expect("the row");
            for path in yes {
                assert!(row.names(path), "{when} names {path}");
            }
            for path in no {
                assert!(!row.names(path), "{when} does not name {path}");
            }
        }
    }

    #[test]
    fn every_refusal_is_named_and_nothing_is_kept_of_a_refused_row() {
        let said = |error: StopCheckError| (error.name().to_owned(), error.to_string());
        let (name, _) = said(
            checks("src/**")
                .and_then(|all| all.with("build", "x", "*", Millis::new(1000)))
                .expect_err("twice"),
        );
        assert_eq!(name, "stop_check_name_twice");
        assert_eq!(
            checks("!*.rs").expect_err("an exclusion").name(),
            "stop_check_when"
        );
        assert_eq!(
            checks("[").expect_err("not a glob").name(),
            "stop_check_when"
        );
        assert_eq!(checks("").expect_err("blank").name(), "stop_check_when");
        for name in ["", "my build", "a/b", "n".repeat(NAME_MAX + 1).as_str()] {
            let error = StopChecks::none()
                .with(name, "true", "*", Millis::new(1000))
                .expect_err("a bad name");
            assert_eq!(error.name(), "stop_check_name");
            assert!(error.to_string().contains("letters"), "{error}");
        }
        assert_eq!(NAME_MAX, 32);
        let blank = StopChecks::none()
            .with("a", "  ", "*", Millis::new(1000))
            .expect_err("a blank command");
        assert_eq!(blank.name(), "stop_check_command");
        for millis in [0, 1, 1_500, 600_001] {
            let error = StopChecks::none()
                .with("a", "true", "*", Millis::new(millis))
                .expect_err("a bad time");
            assert_eq!(error.name(), "stop_check_timeout");
            assert!(error.to_string().contains("600000"), "{error}");
        }
        for millis in [1_000, 120_000, 600_000] {
            assert!(
                StopChecks::none()
                    .with("a", "true", "*", Millis::new(millis))
                    .is_ok(),
                "{millis} ms"
            );
        }
        let kept = StopChecks::none()
            .with(
                "Type-check_1",
                "cargo check",
                "**/*.rs",
                Millis::new(120_000),
            )
            .expect("a row");
        let row = kept.rows().next().expect("the row");
        assert_eq!(
            (
                row.name(),
                row.command(),
                row.timeout().get(),
                row.names("a.rs")
            ),
            ("Type-check_1", "cargo check", 120_000, true)
        );
    }

    #[test]
    fn two_globs_with_one_text_are_one_and_the_text_is_kept() {
        let first = When::new("src/**").expect("a glob");
        let second = When::new("src/**").expect("a glob");
        let other = When::new("**/*.rs").expect("a glob");
        assert_eq!(
            first, second,
            "the text decides: two rows with one glob are alike"
        );
        assert_ne!(first, other);
        assert_eq!(first.source(), "src/**");
    }

    #[test]
    fn a_check_held_for_a_reason_is_said_once_and_one_that_could_not_start_is_not_tried_again() {
        let unpaid = super::Unpaid::default();
        assert!(
            unpaid.held("build", "asks in ask"),
            "the first time it is said"
        );
        assert!(
            !unpaid.held("build", "asks in ask"),
            "the same reason is not said twice"
        );
        assert!(
            unpaid.held("build", "asks in edits"),
            "another reason is said"
        );
        assert!(!unpaid.is_unstarted("build"), "held is not unstarted");
        unpaid.not_started("test");
        assert!(unpaid.is_unstarted("test"));
        assert!(!unpaid.is_unstarted("build"));
    }
}
