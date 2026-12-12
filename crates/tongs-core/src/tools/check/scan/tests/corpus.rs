//! The false-alarm corpus: every source file of this workspace and every fenced code block of its docs is a program
//! that works, so the scan must be silent on each one. A report on any of them is a defect of the scanner.

use std::fs;
use std::path::{Path, PathBuf};

use super::*;
use crate::tools::check::lang::extension_of;

/// Directories that are build output or version-control state, not source.
const SKIPPED_DIRS: &[&str] = &["target", ".git", "dist", "node_modules"];

/// Files that are broken on purpose: the request shapes that exercise the server's answer to a body that is not JSON.
const BROKEN_ON_PURPOSE: &[&str] = &["41-bad-json.request.json"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every file under `dir`, in a fixed order.
fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .map(|entry| {
            entry
                .unwrap_or_else(|error| panic!("entry in {}: {error}", dir.display()))
                .path()
        })
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if path.is_dir() {
            if !SKIPPED_DIRS.contains(&name) {
                walk(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

/// The language a fence's info string names.
fn fence_lang(info: &str) -> Option<Lang> {
    let word = info
        .split(|c: char| c.is_whitespace() || c == ',')
        .next()
        .unwrap_or("");
    match word {
        "rust" | "rs" => Some(Lang::Rust),
        "js" | "javascript" => Some(Lang::Js),
        "ts" | "typescript" => Some(Lang::Ts),
        "json" => Some(Lang::Json),
        "sh" | "bash" | "shell" => Some(Lang::Shell),
        "python" | "py" => Some(Lang::Python),
        "html" => Some(Lang::Html),
        "css" => Some(Lang::Css),
        "go" => Some(Lang::Go),
        "c" | "cpp" => Some(Lang::C),
        "java" => Some(Lang::Java),
        _ => None,
    }
}

/// The fenced blocks of a Markdown text that name a language the scan reads: the language, the line of the fence, the
/// text.
fn fences(markdown: &str) -> Vec<(Lang, usize, String)> {
    let mut blocks = Vec::new();
    let mut current: Option<(Option<Lang>, usize, String)> = None;
    for (index, line) in markdown.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some(info) = trimmed.strip_prefix("```") {
            match current.take() {
                Some((Some(lang), at, text)) => blocks.push((lang, at, text)),
                Some((None, _, _)) => {}
                None => current = Some((fence_lang(info), index + 1, String::new())),
            }
        } else if let Some((_, _, text)) = current.as_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    blocks
}

#[test]
fn every_source_file_of_the_workspace_and_every_fenced_block_of_its_docs_is_silent() {
    let root = root();
    let mut files = Vec::new();
    walk(&root, &mut files);
    let (mut sources, mut blocks) = (0_usize, 0_usize);
    let mut reports: Vec<String> = Vec::new();
    let mut unsure: Vec<String> = Vec::new();
    for path in &files {
        let shown = path
            .strip_prefix(&root)
            .unwrap_or(path)
            .display()
            .to_string();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let extension = extension_of(name);
        if extension == Some("md") {
            let text =
                fs::read_to_string(path).unwrap_or_else(|error| panic!("read {shown}: {error}"));
            for (lang, at, block) in fences(&text) {
                blocks += 1;
                match scan(lang, &block) {
                    Scanned::Found(problems) => {
                        reports.push(format!("{shown}:{at} ({lang:?} block): {problems:?}"));
                    }
                    Scanned::Unsure => unsure.push(format!("{shown}:{at}")),
                    Scanned::Clean => {}
                }
            }
            continue;
        }
        let Some(lang) = extension.and_then(Lang::of_extension) else {
            continue;
        };
        if BROKEN_ON_PURPOSE.contains(&name) {
            continue;
        }
        let text = fs::read_to_string(path).unwrap_or_else(|error| panic!("read {shown}: {error}"));
        sources += 1;
        match scan(lang, &text) {
            Scanned::Found(problems) => reports.push(format!("{shown} ({lang:?}): {problems:?}")),
            Scanned::Unsure => unsure.push(shown),
            Scanned::Clean => {}
        }
    }
    assert!(
        sources > 500 && blocks >= 5,
        "the corpus is the workspace: {sources} source files and {blocks} fenced blocks were found"
    );
    // The scan may decline a file it cannot read surely (a shell script with a heredoc); it may not decline most of
    // them, or its silence on the rest would mean nothing. Measured 2026-12-12: 11 of 672 declined, all but one shell.
    assert!(
        unsure.len() * 100 <= (sources + blocks) * 3,
        "the scan declined {} of {} programs: {unsure:?}",
        unsure.len(),
        sources + blocks
    );
    assert!(
        reports.is_empty(),
        "the scan reported on programs that work:\n{}",
        reports.join("\n")
    );
}

#[test]
fn the_broken_on_purpose_files_are_what_the_exclusion_says() {
    let mut files = Vec::new();
    walk(&root().join("tests/shapes"), &mut files);
    let named: Vec<&PathBuf> = files
        .iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| BROKEN_ON_PURPOSE.contains(&name))
        })
        .collect();
    assert!(!named.is_empty(), "the exclusion names files that exist");
    for path in named {
        let text = fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        assert!(
            matches!(scan(Lang::Json, &text), Scanned::Found(_)),
            "{} is broken on purpose, and the JSON check says so",
            path.display()
        );
    }
}
