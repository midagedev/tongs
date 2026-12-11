//! Names the commit and the target a `tongs` binary was built from, for `tongs --version`.
//!
//! The commit is the one in `TONGS_BUILD_SHA` when that is set (a CI build that has no `.git`), else `HEAD` of the git
//! repository this workspace is the top of. The target is the triple cargo is building for. The two reach the binary as
//! `TONGS_BUILD_COMMIT` and `TONGS_BUILD_TARGET`, and only together: a build that cannot name its commit names no target
//! either, and `--version` prints the bare version.
//!
//! This script never fails the build over what it cannot learn. No `git` on the path, no repository, a source tarball
//! unpacked inside someone else's repository, a repository this user may not read: each leaves the build unnamed. The
//! one thing it says aloud is a `TONGS_BUILD_SHA` that is not a commit hash, as a cargo warning, since a person set
//! that on purpose.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The input a build with no `.git` names its commit with.
const SHA_VAR: &str = "TONGS_BUILD_SHA";
/// How many hex digits of the commit `--version` shows.
const SHOWN: usize = 9;
/// The fewest hex digits that name a commit: git's own shortest abbreviation.
const FEWEST: usize = 7;
/// The most hex digits a commit hash has (SHA-256 object names).
const MOST: usize = 64;

/// A variable cargo gives this script, or `None` when it is not set (or not text); the one place the script reads its
/// environment (R18).
#[expect(
    clippy::disallowed_methods,
    reason = "R18: a build script's inputs are its environment; this is the one place this script reads it"
)]
fn var(name: &str) -> Option<String> {
    env::var(name).ok()
}

/// The commit's first [`SHOWN`] digits, lowercase, when `text` is a hex commit hash.
fn shown(text: &str) -> Option<String> {
    let text = text.trim();
    let hex = (FEWEST..=MOST).contains(&text.len()) && text.chars().all(|c| c.is_ascii_hexdigit());
    hex.then(|| {
        text.chars()
            .take(SHOWN)
            .collect::<String>()
            .to_ascii_lowercase()
    })
}

/// What `git` printed for `args` run in `dir`: its standard output, when it ran and succeeded.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The commit of the repository whose top is `root`, and the files whose change moves it (`HEAD`, the branch it names,
/// the packed refs) that exist, as paths cargo can watch from the package's directory. A repository that is not
/// `root`'s own (the tree sits inside another one) is none: its commit would name somebody else's work.
fn from_git(package: &Path, root: &Path) -> Option<(String, Vec<String>)> {
    let ids = git(package, &["rev-parse", "--show-toplevel", "HEAD"])?;
    let mut lines = ids.lines();
    let top = fs::canonicalize(lines.next()?).ok()?;
    if top != fs::canonicalize(root).ok()? {
        return None;
    }
    let commit = shown(lines.next()?)?;
    let path_of = |name: &str| {
        git(package, &["rev-parse", "--git-path", name]).map(|text| text.trim().to_owned())
    };
    let mut names = vec!["HEAD".to_owned(), "packed-refs".to_owned()];
    // A commit on a branch moves the branch's file and leaves `HEAD` as it was; a detached `HEAD` has no such file.
    names.extend(git(package, &["symbolic-ref", "-q", "HEAD"]).map(|head| head.trim().to_owned()));
    // A file that is not there is left out: cargo reruns a script for every build while a watched file is missing.
    let watch = names
        .iter()
        .filter_map(|name| path_of(name))
        .filter(|path| Path::new(path).exists())
        .collect();
    Some((commit, watch))
}

/// The commit this build names and the paths to watch for a change of it: the variable's when it is set, else git's. A
/// variable that is set and is no hash names no commit, and says so as a cargo warning.
fn named(out: &mut impl Write) -> io::Result<Option<String>> {
    let given = var(SHA_VAR).filter(|text| !text.trim().is_empty());
    if let Some(text) = given {
        let commit = shown(&text);
        if commit.is_none() {
            writeln!(
                out,
                "cargo::warning={SHA_VAR} is not a commit hash (7 to 64 hex digits): the build does not name its commit"
            )?;
        }
        return Ok(commit);
    }
    let package = PathBuf::from(var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let Some((commit, watch)) = from_git(&package, &package.join("..").join("..")) else {
        return Ok(None);
    };
    for path in watch {
        writeln!(out, "cargo::rerun-if-changed={path}")?;
    }
    Ok(Some(commit))
}

fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "cargo::rerun-if-changed=build.rs")?;
    writeln!(out, "cargo::rerun-if-env-changed={SHA_VAR}")?;
    if let (Some(commit), Some(target)) = (named(&mut out)?, var("TARGET")) {
        writeln!(out, "cargo::rustc-env=TONGS_BUILD_COMMIT={commit}")?;
        writeln!(out, "cargo::rustc-env=TONGS_BUILD_TARGET={target}")?;
    }
    Ok(())
}
