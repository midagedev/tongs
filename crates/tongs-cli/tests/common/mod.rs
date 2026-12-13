#![cfg(test)]
//! What every integration test of the binary shares: a temporary directory, the binary run as a child under a deadline
//! with the variables it reads cleared, and the script files of the repository. Every test binary that declares this
//! module uses all of it.

use std::error::Error;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;

pub(crate) type Res<T> = Result<T, Box<dyn Error>>;

/// How long one run of the binary may take before it is killed and the test fails. A run against the fake takes
/// well under a second; this is only the bound on a hang.
// PIN(2026-12-09): a hung child fails the test in a minute, not at the CI job's limit.
pub(crate) const DEADLINE: Duration = Duration::from_secs(60);

/// The variables the binary reads: they are removed from the child's environment, so a test's result never depends on
/// the machine's.
const CLEARED: [&str; 10] = [
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "HOME",
    "LOCALAPPDATA",
    "APPDATA",
    "TONGS_ENDPOINT",
    "TONGS_CONFIG",
    // The chat reads the terminal's facts from these three; a run of any command starts without them.
    "TERM",
    "NO_COLOR",
    "COLORTERM",
];

/// A directory under the system's temporary one, removed when it goes out of scope.
pub(crate) struct Tmp(PathBuf);

impl Tmp {
    pub(crate) fn new() -> Res<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tongs-cli-it-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    /// The directory.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        // A leftover directory in the temp directory is harmless.
        fs::remove_dir_all(&self.0).ok();
    }
}

/// What a run of the binary did.
#[derive(Debug)]
pub(crate) struct Ran {
    /// The exit code; `None` when a signal ended it.
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Ran {
    /// Standard output's lines.
    pub(crate) fn lines(&self) -> Vec<&str> {
        self.stdout.lines().collect()
    }
}

/// How a run of the binary is set up beyond its arguments and variables.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Setup<'a> {
    /// The folder it runs in; `None` is a new empty folder made for this run, never the folder the test binary was
    /// started in (what a command reads from its current directory must not depend on where `cargo test` ran).
    pub(crate) dir: Option<&'a Path>,
    /// What its standard input holds, as a file read to its end; `None` is an input that is empty and closed.
    pub(crate) stdin: Option<&'a [u8]>,
}

/// Runs `tongs` with `args` and `vars` added to its environment, killing it after `deadline`.
pub(crate) async fn tongs(deadline: Duration, args: &[&OsStr], vars: &[(&str, &str)]) -> Res<Ran> {
    tongs_with(deadline, args, vars, Setup::default()).await
}

/// The `tongs` executable overridden by `TONGS_TEST_BIN`, when set and non-empty.
#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place the integration suite reads an explicit binary override"
)]
pub(crate) fn external_binary() -> Option<PathBuf> {
    std::env::var_os("TONGS_TEST_BIN")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The `tongs` executable under test: `TONGS_TEST_BIN` when set (so the full suite can exercise a standalone release
/// binary), else the binary Cargo built for this test run.
pub(crate) fn binary() -> PathBuf {
    external_binary().unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_tongs")))
}

/// [`tongs`] in the folder and with the standard input `setup` gives. The input is a regular file, so it is not a
/// terminal and it ends where the bytes do.
pub(crate) async fn tongs_with(
    deadline: Duration,
    args: &[&OsStr],
    vars: &[(&str, &str)],
    setup: Setup<'_>,
) -> Res<Ran> {
    let mut command = Command::new(binary());
    command.args(args);
    for name in CLEARED {
        command.env_remove(name);
    }
    let own = Tmp::new()?;
    command.current_dir(setup.dir.unwrap_or_else(|| own.path()));
    let input = Tmp::new()?;
    let stdin = match setup.stdin {
        Some(bytes) => {
            let path = input.path().join("stdin");
            fs::write(&path, bytes)?;
            Stdio::from(fs::File::open(&path)?)
        }
        None => Stdio::null(),
    };
    // The one request that asks a server whether it takes a thinking budget is off in every run but the one that is about it
    // (`vars` may set it): a start under test sends the requests its test scripts, and nothing before them.
    command
        .env("TONGS_ASK_BUDGET", "off")
        .envs(vars.iter().copied())
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = command.spawn()?;
    let out = timeout(deadline, child.wait_with_output())
        .await
        .map_err(|_| format!("tongs {args:?} ran past {deadline:?}: it was killed"))??;
    Ok(Ran {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// The path of a script of the repository's `tests/scripts/`.
pub(crate) fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("scripts")
        .join(name)
}
