#![cfg(test)]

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

// PIN(2026-12-09): a hung child fails the test in a minute, not at the CI job's limit.
pub(crate) const DEADLINE: Duration = Duration::from_secs(60);

const CLEARED: [&str; 10] = [
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "HOME",
    "LOCALAPPDATA",
    "APPDATA",
    "TONGS_ENDPOINT",
    "TONGS_CONFIG",
    "TERM",
    "NO_COLOR",
    "COLORTERM",
];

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

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        // WHY: a leftover directory in the temp directory is harmless.
        fs::remove_dir_all(&self.0).ok();
    }
}

#[derive(Debug)]
pub(crate) struct Ran {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Ran {
    pub(crate) fn lines(&self) -> Vec<&str> {
        self.stdout.lines().collect()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Setup<'a> {
    pub(crate) dir: Option<&'a Path>,
    pub(crate) stdin: Option<&'a [u8]>,
}

pub(crate) async fn tongs(deadline: Duration, args: &[&OsStr], vars: &[(&str, &str)]) -> Res<Ran> {
    tongs_with(deadline, args, vars, Setup::default()).await
}

#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place the integration suite reads an explicit binary override"
)]
pub(crate) fn external_binary() -> Option<PathBuf> {
    std::env::var_os("TONGS_TEST_BIN")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn binary() -> PathBuf {
    external_binary().unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_tongs")))
}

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

pub(crate) fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("scripts")
        .join(name)
}
