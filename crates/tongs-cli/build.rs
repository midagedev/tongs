#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const SHA_VAR: &str = "TONGS_BUILD_SHA";
const SHOWN: usize = 9;
const FEWEST: usize = 7;
const MOST: usize = 64;

#[expect(
    clippy::disallowed_methods,
    reason = "R18: a build script's inputs are its environment; this is the one place this script reads it"
)]
fn var(name: &str) -> Option<String> {
    env::var(name).ok()
}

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
    names.extend(git(package, &["symbolic-ref", "-q", "HEAD"]).map(|head| head.trim().to_owned()));
    let watch = names
        .iter()
        .filter_map(|name| path_of(name))
        .filter(|path| Path::new(path).exists())
        .collect();
    Some((commit, watch))
}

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
