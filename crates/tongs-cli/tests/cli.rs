//! The scaffold's command line, run as the real binary: `--version`, and a named refusal with exit 64 for the rest.

use std::ffi::OsStr;
use std::io;
use std::process::{Command, Output};

/// Runs `tongs` with `args` and returns what it did.
fn tongs(args: &[&OsStr]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_tongs"))
        .args(args)
        .output()
}

#[test]
fn version_prints_the_crate_version_and_exits_zero() -> io::Result<()> {
    let out = tongs(&[OsStr::new("--version")])?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "--version is the one accepted argument and must succeed"
    );
    let expected = concat!("tongs ", env!("CARGO_PKG_VERSION"), "\n");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        expected,
        "stdout carries the program name and the crate version"
    );
    assert!(
        out.stderr.is_empty(),
        "a successful --version writes nothing to standard error"
    );
    Ok(())
}

#[test]
fn an_unknown_argument_is_refused_by_name_with_exit_64() -> io::Result<()> {
    let out = tongs(&[OsStr::new("--help")])?;
    assert_eq!(
        out.status.code(),
        Some(64),
        "a command line this build does not accept is EX_USAGE"
    );
    assert!(
        out.stdout.is_empty(),
        "a refusal writes nothing to standard output"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("tongs: refused: unknown_argument: "),
        "the refusal line names the refusal so a script can match it, got {stderr:?}"
    );
    assert!(
        stderr.contains("\"--help\""),
        "the refusal quotes the argument it did not accept, got {stderr:?}"
    );
    Ok(())
}

#[test]
fn no_argument_is_refused_by_name_with_exit_64() -> io::Result<()> {
    let out = tongs(&[])?;
    assert_eq!(
        out.status.code(),
        Some(64),
        "no command is a usage error, not a success"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("tongs: refused: no_command: "),
        "the refusal is named no_command, got {stderr:?}"
    );
    Ok(())
}

#[test]
fn a_second_argument_is_refused_by_name_with_exit_64() -> io::Result<()> {
    let out = tongs(&[OsStr::new("--version"), OsStr::new("extra")])?;
    assert_eq!(
        out.status.code(),
        Some(64),
        "--version with a companion is not the accepted command line"
    );
    assert!(out.stdout.is_empty(), "a refusal prints no version line");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("tongs: refused: too_many_arguments: 2 arguments"),
        "the refusal names too_many_arguments and counts them, got {stderr:?}"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_non_utf8_argument_is_a_refusal_not_a_crash() -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let arg = OsStr::from_bytes(&[0x66, 0xff, 0x6f]);
    let out = tongs(&[arg])?;
    assert_eq!(
        out.status.code(),
        Some(64),
        "an argument that is not UTF-8 must be refused, not abort the process"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("tongs: refused: unknown_argument: "),
        "the refusal is named, got {stderr:?}"
    );
    Ok(())
}
