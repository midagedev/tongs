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

pub(crate) struct Wrote {
    pub(crate) path: WorkPath,
    pub(crate) text: String,
    pub(crate) scanned: Option<Scanned>,
}

pub(crate) fn scan_file(shown: &str, text: &str) -> Option<Scanned> {
    let lang = extension_of(shown).and_then(Lang::of_extension)?;
    Some(scan::scan(lang, text))
}

struct Trial {
    by: By,
    verdict: Verdict,
    skipped: Option<Skipped>,
}

enum Spoke {
    Verdict(Vec<Problem>),
    Skipped(SkipWhy),
    NotApplicable,
}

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

async fn put(cancel: &CancellationToken, file: &Path, body: String) -> bool {
    let file = file.to_path_buf();
    super::support::blocking(cancel, move |_| Ok(fs::write(&file, body).is_ok()))
        .await
        .unwrap_or(false)
}

async fn take_away(cancel: &CancellationToken, file: &Path) {
    let file = file.to_path_buf();
    super::support::blocking(cancel, move |_| Ok(fs::remove_file(&file).is_ok()))
        .await
        .ok();
}
