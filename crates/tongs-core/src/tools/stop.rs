use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use thiserror::Error;

use super::cx::ShellConfig;
use super::glob::{GlobOverride, Match};
use crate::units::Millis;

// PIN(2026-12-13): design value: a line and a note name a check by it, and 32 holds `typecheck` four times over.
pub const NAME_MAX: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopChecks {
    rows: Vec<Arc<StopCheckSpec>>,
}

impl StopChecks {
    #[must_use]
    pub const fn none() -> Self {
        Self { rows: Vec::new() }
    }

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

    pub fn rows(&self) -> impl Iterator<Item = &Arc<StopCheckSpec>> {
        self.rows.iter()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    #[must_use]
    pub fn joined(&self, other: &Self) -> (Self, Vec<String>) {
        let mut rows = self.rows.clone();
        let mut clashed = Vec::new();
        for row in &other.rows {
            if rows.iter().any(|kept| kept.name == row.name) {
                clashed.push(row.name.clone());
            } else {
                rows.push(Arc::clone(row));
            }
        }
        (Self { rows }, clashed)
    }
}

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

fn kept_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopCheckSpec {
    name: String,
    command: String,
    when: When,
    timeout: Millis,
}

impl StopCheckSpec {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    #[must_use]
    pub fn glob(&self) -> &str {
        self.when.source()
    }

    #[must_use]
    pub fn names(&self, path: &str) -> bool {
        self.when.names(path)
    }

    #[must_use]
    pub const fn timeout(&self) -> Millis {
        self.timeout
    }
}

#[derive(Clone, Debug)]
struct When {
    source: String,
    glob: GlobOverride,
}

impl When {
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
        let glob = GlobOverride::parse(text).map_err(|_| StopCheckError::When {
            when: text.to_owned(),
        })?;
        Ok(Self {
            source: text.to_owned(),
            glob,
        })
    }

    fn names(&self, path: &str) -> bool {
        self.glob.matched_rel(path, false) == Match::Whitelist
    }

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

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum StopCheckError {
    #[error(
        "stop_check_name: `{name}` is not a name for a stop check — write 1 to {} of letters, digits, `_` or `-`",
        NAME_MAX
    )]
    Name { name: String },
    #[error(
        "stop_check_name_twice: `{name}` is named twice — give each stop check a name of its own"
    )]
    Twice { name: String },
    #[error(
        "stop_check_command: the command of the stop check `{name}` is blank — write the command tongs runs with sh -c"
    )]
    Command { name: String },
    #[error(
        "stop_check_when: `{when}` is not a glob of files — write it as grep takes its glob, for example src/** or *.rs"
    )]
    When { when: String },
    #[error(
        "stop_check_when: `{when}` starts with `!`, which leaves files out — write the files the stop check is due for"
    )]
    Exclude { when: String },
    #[error(
        "stop_check_timeout: {given} is not a time a stop check may take — write whole seconds from 1 s to {ceiling}"
    )]
    Timeout { given: Millis, ceiling: Millis },
}

impl StopCheckError {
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

#[derive(Debug, Default)]
pub(crate) struct Unpaid {
    said: Mutex<BTreeMap<String, Owed>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Owed {
    Held(String),
    NotStarted,
}

impl Unpaid {
    pub(crate) fn held(&self, name: &str, reason: &str) -> bool {
        let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(said.get(name), Some(Owed::Held(said)) if said == reason) {
            return false;
        }
        said.insert(name.to_owned(), Owed::Held(reason.to_owned()));
        true
    }

    pub(crate) fn not_started(&self, name: &str) {
        self.said
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_owned(), Owed::NotStarted);
    }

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

    #[test]
    fn joined_checks_keep_the_first_one_s_row_of_a_name_and_name_the_ones_left_out() {
        let first = StopChecks::none()
            .with("build", "cargo check", "**/*.rs", Millis::new(120_000))
            .expect("first");
        let second = StopChecks::none()
            .with("build", "make", "**", Millis::new(60_000))
            .and_then(|checks| checks.with("lint", "cargo clippy", "**/*.rs", Millis::new(60_000)))
            .expect("second");
        let (joined, clashed) = first.joined(&second);
        let rows: Vec<(&str, &str)> = joined
            .rows()
            .map(|row| (row.name.as_str(), row.command.as_str()))
            .collect();
        assert_eq!(rows, [("build", "cargo check"), ("lint", "cargo clippy")]);
        assert_eq!(clashed, ["build"]);
    }
}
