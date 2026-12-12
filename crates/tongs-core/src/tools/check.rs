//! The check that runs after a successful `write` or `edit` and puts its finding in that tool's result (design §7.1).
//!
//! Two layers answer to one owner. The built-in scan ([`scan`]) reads a file's brackets, strings and comments with the
//! rules of its language, chosen by the extension, and reports only what it is sure of: an opener never closed, a closer
//! with nothing open, a string or comment that runs to the end of the file. A file whose extension it does not know, or
//! that holds a construct it cannot read surely, is left alone. When a real parser is on the machine, one row of the
//! table ([`CheckTable`]) names the command that only parses (`node --check`, a Python `compile`, `sh -n`); it runs
//! through the launcher `shell` uses, under the same sandbox and environment, for two seconds at most, and its verdict
//! replaces the scan's. Nothing is installed, and a parser that is missing, late or unreadable is a named outcome
//! ([`SkipWhy`]) after which the scan speaks.
//!
//! The check only informs: the write has been made, and nothing here blocks or reverts it. What the model reads is a
//! block of at most five new findings after the tool's own first line ([`note`]); what the session remembers between
//! checks is [`history`]; and each check leaves a [`CheckRecord`] with the call in the journal.

mod finding;
mod history;
mod lang;
mod note;
mod parse;
mod record;
mod run;
mod scan;
mod table;

#[cfg(test)]
mod tests;

use std::fs;
use std::path::Path;

use tokio_util::sync::CancellationToken;

use self::finding::{Findings, Problem};
use self::history::{Reported, Verdict};
use self::lang::{Lang, extension_of};
use self::parse::{Parsed, is_redeclaration};
use self::run::Ran;
use self::scan::{Scanned, Script};
use self::table::{Checker, Target};
use super::cx::ToolCx;
use super::output::ToolOutput;
use crate::workfolder::WorkPath;

pub(crate) use self::history::Session;
pub use self::record::{
    By, CheckRecord, Concluded, ContentDigest, LastCheck, SkipWhy, Skipped, last_check,
};
pub use self::table::{CheckTable, TableError};

/// What a write left behind: where, what, and what the built-in scan made of it.
pub(crate) struct Wrote {
    /// The file.
    pub(crate) path: WorkPath,
    /// Its whole new content.
    pub(crate) text: String,
    /// The scan's result; `None` for a language the scan does not read.
    pub(crate) scanned: Option<Scanned>,
}

/// Reads `text` with the rules of the language of the file `shown`; `None` when the extension is not one the scan reads.
/// A pure function of its two arguments, run where the write ran, off the async runtime.
pub(crate) fn scan_file(shown: &str, text: &str) -> Option<Scanned> {
    let lang = extension_of(shown).and_then(Lang::of_extension)?;
    Some(scan::scan(lang, text))
}

/// Who judged, what they concluded, and the parser that was due and did not speak.
struct Trial {
    by: By,
    verdict: Verdict,
    skipped: Option<Skipped>,
}

/// What a parser row came to.
enum Spoke {
    /// It read the file: the defects it named, none for a pass.
    Verdict(Vec<Problem>),
    /// It was due and did not speak.
    Skipped(SkipWhy),
    /// Its row does not apply to this file (an HTML page with no script).
    NotApplicable,
}

/// The result of a write that was made, with the check of the file after it.
///
/// `first` is the tool's own first line and stays the first line of the result. The write has happened, so this never
/// fails: a check that cannot run is a skipped parser in the record and the built-in scan's word, or none.
///
/// # Cancel safety
///
/// A token that fires while a parser runs ends it (the launcher ends the process group) and the check falls back to the
/// scan; the result is still the write's, never a cancelled call. Dropped, the launcher's guard kills the process group.
pub(crate) async fn checked(
    cx: &ToolCx,
    table: &CheckTable,
    first: String,
    wrote: Wrote,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Wrote {
        path,
        text,
        scanned,
    } = wrote;
    let shown = path.shown().to_owned();
    let extension = extension_of(&shown).map(str::to_ascii_lowercase);
    let Some(trial) = judge(
        cx,
        table,
        &path,
        &text,
        extension.as_deref(),
        scanned,
        cancel,
    )
    .await
    else {
        return ToolOutput::new(first);
    };
    let Trial {
        by,
        verdict,
        skipped,
    } = trial;
    let reported = cx.checks().with(|history| history.settle(&shown, &verdict));
    let (open, new) = match &reported {
        Reported::Open { new, open, .. } => (*open, new.len()),
        Reported::Quiet | Reported::Clean { .. } => (0, 0),
    };
    let record = CheckRecord {
        path: shown.clone(),
        by: by.clone(),
        concluded: match verdict {
            Verdict::Clean => Concluded::Clean,
            Verdict::Found(_) => Concluded::Found,
            Verdict::Unsure => Concluded::Unsure,
        },
        open: u32::try_from(open).unwrap_or(u32::MAX),
        new: u32::try_from(new).unwrap_or(u32::MAX),
        skipped,
        digest: ContentDigest::of(text.as_bytes()),
    };
    let mut result = first;
    if let Some(block) = note::render(&shown, &by, &reported) {
        result.push('\n');
        result.push_str(&block);
    }
    ToolOutput::new(result).with_check(record)
}

/// Settles who judges the file and what they conclude: the row's parser when it speaks, else the built-in scan. `None`
/// when nothing reads the file at all.
async fn judge(
    cx: &ToolCx,
    table: &CheckTable,
    path: &WorkPath,
    text: &str,
    extension: Option<&str>,
    scanned: Option<Scanned>,
    cancel: &CancellationToken,
) -> Option<Trial> {
    let mut skipped = None;
    if let Some(row) = extension.and_then(|extension| table.get(extension)) {
        match speak(cx, row, path, text, cancel).await {
            Spoke::Verdict(mut problems) => {
                if row.target() == Target::Scripts
                    && let Scanned::Found(markup) = scan::markup_only(text)
                {
                    problems.extend(markup);
                }
                let verdict = Findings::of(problems, text).map_or(Verdict::Clean, Verdict::Found);
                return Some(Trial {
                    by: By::Parser(row.label().to_owned()),
                    verdict,
                    skipped: None,
                });
            }
            Spoke::Skipped(why) => {
                skipped = Some(Skipped {
                    program: row.program().to_owned(),
                    why,
                });
            }
            Spoke::NotApplicable => {}
        }
    }
    let by = if extension.and_then(Lang::of_extension) == Some(Lang::Json) {
        By::Json
    } else {
        By::Scan
    };
    match scanned {
        Some(scanned) => Some(Trial {
            by,
            verdict: Verdict::of_scan(scanned, text),
            skipped,
        }),
        None => skipped.map(|skipped| Trial {
            by,
            verdict: Verdict::Unsure,
            skipped: Some(skipped),
        }),
    }
}

/// Runs the row's parser on the file.
async fn speak(
    cx: &ToolCx,
    row: &Checker,
    path: &WorkPath,
    text: &str,
    cancel: &CancellationToken,
) -> Spoke {
    if cx.checks().with(|history| history.is_absent(row.program())) {
        return Spoke::Skipped(SkipWhy::Absent);
    }
    match row.target() {
        Target::File => match path.as_path().to_str() {
            Some(file) => match command(cx, row, file, cancel).await {
                Ok(problems) => Spoke::Verdict(problems),
                Err(why) => Spoke::Skipped(why),
            },
            None => Spoke::Skipped(SkipWhy::Failed),
        },
        Target::Scripts => scripts(cx, row, text, cancel).await,
    }
}

/// Runs the row's command on `file` and reads what it said.
async fn command(
    cx: &ToolCx,
    row: &Checker,
    file: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Problem>, SkipWhy> {
    match run::run(cx, row.command(file), cancel).await {
        Ran::Exited { code, output } => match parse::read(row.dialect(), code, &output) {
            Parsed::Passed => Ok(Vec::new()),
            Parsed::Found { line, message } => Ok(vec![Problem::Parser { line, message }]),
            Parsed::Depends => Err(SkipWhy::Context),
            Parsed::NotUnderstood => Err(SkipWhy::NotUnderstood),
        },
        Ran::Skipped(why) => {
            if why == SkipWhy::Absent {
                cx.checks()
                    .with(|history| history.mark_absent(row.program()));
            }
            Err(why)
        }
    }
}

/// Runs the row's command on the scripts of an HTML page: the classic ones as one file and the modules as another, each
/// padded with blank lines so that a line of the file is the same line of the page.
async fn scripts(cx: &ToolCx, row: &Checker, text: &str, cancel: &CancellationToken) -> Spoke {
    let all = scan::scripts(text);
    if all.is_empty() {
        return Spoke::NotApplicable;
    }
    let Some(dir) = run::temp_dir(cx) else {
        return Spoke::Skipped(SkipWhy::NoTemp);
    };
    let mut problems = Vec::new();
    for module in [false, true] {
        let mine: Vec<&Script> = all
            .iter()
            .filter(|script| script.module == module)
            .collect();
        if mine.is_empty() {
            continue;
        }
        let number = cx.checks().with(history::History::next_extract);
        let file = dir.join(format!(
            "check-{number}.{}",
            if module { "mjs" } else { "js" }
        ));
        let body = extract(&mine);
        let found = if put(cancel, &file, body).await {
            let ran = file
                .to_str()
                .map_or(Err(SkipWhy::Failed), |name| Ok(name.to_owned()));
            let result = match ran {
                Ok(name) => command(cx, row, &name, cancel).await,
                Err(why) => Err(why),
            };
            take_away(cancel, &file).await;
            result
        } else {
            Err(SkipWhy::Failed)
        };
        match found {
            Ok(mut some) => {
                let redeclared = mine.len() > 1
                    && some.iter().any(|problem| {
                        matches!(problem, Problem::Parser { message, .. } if is_redeclaration(message))
                    });
                if redeclared {
                    return Spoke::Skipped(SkipWhy::Context);
                }
                problems.append(&mut some);
            }
            Err(why) => return Spoke::Skipped(why),
        }
    }
    Spoke::Verdict(problems)
}

/// The scripts as one file: each body at the line of the page it starts on, blank lines between.
fn extract(scripts: &[&Script]) -> String {
    let mut out = String::new();
    let mut line = 1;
    for script in scripts {
        while line < script.first_line {
            out.push('\n');
            line += 1;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push(';');
        }
        out.push_str(&script.text);
        line += script.text.matches('\n').count();
    }
    out
}

/// Writes `body` to `file`; whether it was written.
async fn put(cancel: &CancellationToken, file: &Path, body: String) -> bool {
    let file = file.to_path_buf();
    super::support::blocking(cancel, move |_| Ok(fs::write(&file, body).is_ok()))
        .await
        .unwrap_or(false)
}

/// Removes a script written for a parser. A failure to remove leaves a small file in the session's temp folder, which
/// goes with the folder; the check's verdict does not depend on it.
async fn take_away(cancel: &CancellationToken, file: &Path) {
    let file = file.to_path_buf();
    super::support::blocking(cancel, move |_| Ok(fs::remove_file(&file).is_ok()))
        .await
        .ok();
}
