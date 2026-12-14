use std::collections::BTreeMap;

use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialect {
    Node,
    Python,
    Shell,
    Generic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    File,
    Scripts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Checker {
    argv: Vec<String>,
    label: String,
    dialect: Dialect,
    target: Target,
}

impl Checker {
    fn new(argv: &[&str], label: &str, dialect: Dialect, target: Target) -> Self {
        Self {
            argv: argv.iter().map(|word| (*word).to_owned()).collect(),
            label: label.to_owned(),
            dialect,
            target,
        }
    }

    pub(crate) fn program(&self) -> &str {
        self.argv.first().map_or("", String::as_str)
    }

    pub(crate) fn command(&self, file: &str) -> Vec<String> {
        let mut argv = self.argv.clone();
        argv.push(file.to_owned());
        argv
    }

    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    pub(crate) const fn dialect(&self) -> Dialect {
        self.dialect
    }

    pub(crate) const fn target(&self) -> Target {
        self.target
    }
}

// PIN(2026-12-12): the one-liner is the whole of the Python row; `rb` hands the compiler bytes so that an encoding
// declaration in the file is honoured as the interpreter would.
const PYTHON_COMPILE: &str =
    "import sys; compile(open(sys.argv[1], 'rb').read(), sys.argv[1], 'exec')";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckTable {
    rows: BTreeMap<String, Option<Checker>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TableError {
    #[error(
        "bad_check_extension: `{extension}` is not an extension; write it without the dot, letters and digits only"
    )]
    Extension { extension: String },
    #[error(
        "bad_check_command: the command for `{extension}` starts with an empty word; name the program first"
    )]
    Program { extension: String },
}

impl CheckTable {
    #[must_use]
    pub fn builtin() -> Self {
        let node = Checker::new(
            &["node", "--check"],
            "node --check",
            Dialect::Node,
            Target::File,
        );
        let scripts = Checker::new(
            &["node", "--check"],
            "node --check",
            Dialect::Node,
            Target::Scripts,
        );
        let python = Checker::new(
            &["python3", "-c", PYTHON_COMPILE],
            "python3 compile",
            Dialect::Python,
            Target::File,
        );
        let sh = Checker::new(&["sh", "-n"], "sh -n", Dialect::Shell, Target::File);
        let bash = Checker::new(&["bash", "-n"], "bash -n", Dialect::Shell, Target::File);
        let rows = [
            ("js", node.clone()),
            ("mjs", node.clone()),
            ("cjs", node),
            ("html", scripts.clone()),
            ("htm", scripts),
            ("py", python),
            ("sh", sh),
            ("bash", bash),
        ];
        Self {
            rows: crate::sort::sorted_map(
                rows.into_iter()
                    .map(|(extension, row)| (extension.to_owned(), Some(row))),
            ),
        }
    }

    pub fn with(mut self, extension: &str, command: &[String]) -> Result<Self, TableError> {
        if extension.is_empty() || !extension.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(TableError::Extension {
                extension: extension.to_owned(),
            });
        }
        let key = extension.to_ascii_lowercase();
        let Some(program) = command.first() else {
            self.rows.insert(key, None);
            return Ok(self);
        };
        if program.trim().is_empty() {
            return Err(TableError::Program {
                extension: extension.to_owned(),
            });
        }
        let row = Checker {
            argv: command.to_vec(),
            label: program.clone(),
            dialect: Dialect::Generic,
            target: Target::File,
        };
        self.rows.insert(key, Some(row));
        Ok(self)
    }

    #[must_use]
    pub fn overridden_by(mut self, other: &Self) -> Self {
        self.rows.extend(other.rows.clone());
        self
    }

    pub fn rows(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.rows
            .iter()
            .map(|(extension, row)| (extension.as_str(), row.as_ref().map(Checker::program)))
    }

    pub(crate) fn get(&self, extension: &str) -> Option<&Checker> {
        self.rows
            .get(&extension.to_ascii_lowercase())
            .and_then(Option::as_ref)
    }
}
