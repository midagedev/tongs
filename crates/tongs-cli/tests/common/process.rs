//! A process a test did not start itself but reads the pid of, as the fake MCP server is to the tests of the binary and
//! as the children of a `shell` command are: the pid file it wrote, waited for until it holds a number, and the wait for
//! the process to be gone. `headless.rs` and `chat_pty.rs` include this file with `#[path]`; `mod.rs` does not declare
//! it, so a test binary that starts no such process compiles neither it nor the tests of [`numbers`].

use std::path::Path;
use std::time::{Duration, Instant};

use rustix::process::{Pid, test_kill_process};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// How the numbers the fake MCP server writes to files (`$1.pid`, `$1.child`, `$1.term`) and the text it writes beside
/// them are read: whole, or waited for.
#[path = "../../../../tests/mcp/numbers.rs"]
pub(crate) mod numbers;

/// How long a process that was asked to end may take to be gone: a hang's bound, never a speed.
// PIN(2026-12-11): the bound the chat's own tests give a step (`STEP` in chat_pty.rs, 20 s); the wait for a process to
// be gone in chat_pty.rs was bounded by that step, so the two waits read the same 20 s before they were folded here.
pub(crate) const GONE: Duration = Duration::from_secs(20);

/// The pid in `file`, waited for until it holds a number: a file that exists may not be written yet.
pub(crate) fn pid_in(file: &Path) -> Res<Pid> {
    let number = numbers::number_in(file, || std::thread::sleep(Duration::from_millis(5)))?;
    Pid::from_raw(number).ok_or_else(|| format!("{} holds no pid", file.display()).into())
}

/// Fails unless the process whose pid `file` holds has ended. A process that was waited for is gone at once; one that
/// outlived its parent is reaped by init, so the wait is for that fact, and bounded.
pub(crate) fn gone(file: &Path) -> Res<()> {
    let pid = pid_in(file)?;
    let until = Instant::now() + GONE;
    while test_kill_process(pid).is_ok() {
        if Instant::now() >= until {
            return Err(format!(
                "the process in {} ({pid:?}) is still running",
                file.display()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}
