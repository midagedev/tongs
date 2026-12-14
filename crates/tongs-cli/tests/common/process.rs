use std::path::Path;
use std::time::{Duration, Instant};

use rustix::process::{Pid, test_kill_process};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[path = "../../../../tests/mcp/numbers.rs"]
pub(crate) mod numbers;

// PIN(2026-12-11): the bound the chat's own tests give a step (`STEP` in chat_pty.rs, 20 s); the wait for a process to
// be gone in chat_pty.rs was bounded by that step, so the two waits read the same 20 s before they were folded here.
pub(crate) const GONE: Duration = Duration::from_secs(20);

pub(crate) fn pid_in(file: &Path) -> Res<Pid> {
    let number = numbers::number_in(file, || std::thread::sleep(Duration::from_millis(5)))?;
    Pid::from_raw(number).ok_or_else(|| format!("{} holds no pid", file.display()).into())
}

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
