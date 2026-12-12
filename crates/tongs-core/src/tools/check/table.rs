//! The table that says which command parses which kind of file: extension to command, in one place, as data. The
//! built-in rows ([`CheckTable::builtin`]) parse and nothing else; a host or a person adds rows or empties one
//! ([`CheckTable::with`]) and the table never installs anything: a row whose program is not on the machine is skipped.

use std::collections::BTreeMap;

use thiserror::Error;

/// How a checker's output is read into a line and a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// `node --check`: a `path:LINE` line, then a `SyntaxError: message` line.
    Node,
    /// A Python `compile`: a traceback that ends in `SyntaxError: message`, with a `line N` frame before it.
    Python,
    /// `sh -n` and `bash -n`: `path: line N: message` or `path: N: message`.
    Shell,
    /// Any other command: the first `path:LINE:` or `path:LINE:COL:` line, or else its first line.
    Generic,
}

/// What of a file the command is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// The file itself, by its path as the last argument.
    File,
    /// The scripts inside an HTML page, each written to a file of its own in the session's temp folder.
    Scripts,
}

/// One row: the command that parses files of an extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Checker {
    /// The program, then its arguments; the path goes after the last.
    argv: Vec<String>,
    /// What the note calls this parser.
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

    /// The program to start.
    pub(crate) fn program(&self) -> &str {
        self.argv.first().map_or("", String::as_str)
    }

    /// The command line for `file`: the row's words, then the path.
    pub(crate) fn command(&self, file: &str) -> Vec<String> {
        let mut argv = self.argv.clone();
        argv.push(file.to_owned());
        argv
    }

    /// What a note calls this parser.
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

/// The Python program that compiles a file and writes nothing: `compile` makes the code object and drops it, where
/// `py_compile` would leave a `.pyc` in the work folder.
// PIN(2026-12-12): the one-liner is the whole of the Python row; `rb` hands the compiler bytes so that an encoding
// declaration in the file is honoured as the interpreter would.
const PYTHON_COMPILE: &str =
    "import sys; compile(open(sys.argv[1], 'rb').read(), sys.argv[1], 'exec')";

/// Which command checks which extension.
///
/// The default table is empty: no command is started and the built-in scan alone speaks. A host that lets a check start
/// commands passes [`CheckTable::builtin`], the rows that only parse, and the person's own rows on top of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckTable {
    rows: BTreeMap<String, Option<Checker>>,
}

/// Why a row was refused.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TableError {
    /// The extension is empty, or holds something other than letters and digits.
    #[error(
        "bad_check_extension: `{extension}` is not an extension; write it without the dot, letters and digits only"
    )]
    Extension {
        /// What was given.
        extension: String,
    },
    /// The command's first word is empty.
    #[error(
        "bad_check_command: the command for `{extension}` starts with an empty word; name the program first"
    )]
    Program {
        /// The extension the row was for.
        extension: String,
    },
}

impl CheckTable {
    /// The rows that only parse: `node --check` for JavaScript and for the scripts of an HTML page, a Python `compile`,
    /// and `sh -n` and `bash -n`. JSON is parsed by tongs itself and needs no row. Rust has none.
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
            rows: rows
                .into_iter()
                .map(|(extension, row)| (extension.to_owned(), Some(row)))
                .collect(),
        }
    }

    /// This table with `command` as the parser of files named `*.extension`, replacing the row there was. The path of
    /// the file is added after the command's last word, and its output is read for a `path:LINE: message` line. An empty
    /// `command` takes the row away, so that file kind is checked by the built-in scan alone.
    ///
    /// # Errors
    ///
    /// [`TableError::Extension`] for an extension that is empty or not letters and digits; [`TableError::Program`] for a
    /// command whose first word is empty.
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

    /// This table with every row of `other` in place of the row it has for that extension: the person's rows over the
    /// built-in ones.
    #[must_use]
    pub fn overridden_by(mut self, other: &Self) -> Self {
        self.rows.extend(other.rows.clone());
        self
    }

    /// The rows, by extension: the program of the row, or `None` for an extension whose row was taken away.
    pub fn rows(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.rows
            .iter()
            .map(|(extension, row)| (extension.as_str(), row.as_ref().map(Checker::program)))
    }

    /// The parser for files with this extension (any case); `None` when there is none, or the row was taken away.
    pub(crate) fn get(&self, extension: &str) -> Option<&Checker> {
        self.rows
            .get(&extension.to_ascii_lowercase())
            .and_then(Option::as_ref)
    }
}
