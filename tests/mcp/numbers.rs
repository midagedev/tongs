//! The numbers the fake MCP server writes to files (`$1.pid`, `$1.child`, `$1.term`) and the text it writes beside them (`$1.cwd`): the one place the
//! tests of both crates (each includes this file with `#[path]`) read them.
//!
//! A file that exists is not a file that is written: a writer may be between creating a file and writing it. The fake
//! writes each of these atomically (`put` in `fake-server.sh`: a temporary name in the same directory, then `mv`), and a
//! read waits for a file that parses all the same, so a test never reads the half of a write, whoever wrote it.
#![cfg(test)]

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

/// The longest a read waits for a file to hold its number: a hang's bound, never a speed.
// PIN(2026-12-11): the bound is the one chat_pty.rs gives a screen (`STEP`), so a file is waited for as long as a step.
const NUMBER_GUARD: Duration = Duration::from_secs(20);

/// The number `file` holds, when it is there and whole. A file that is there but empty is "not yet", not an error: its
/// writer may be between creating it and writing it.
pub(crate) fn try_number(file: &Path) -> Option<i32> {
    fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// Waits until `file` holds a number and returns it. `between` runs after each look that found none and is how the wait
/// passes time: a test that reads a terminal pumps it there, another sleeps a few milliseconds.
///
/// # Errors
///
/// A message naming the file and what it held at the last look, when it holds no number within the guard.
pub(crate) fn number_in(file: &Path, mut between: impl FnMut()) -> Result<i32, String> {
    let until = Instant::now() + NUMBER_GUARD;
    loop {
        if let Some(number) = try_number(file) {
            return Ok(number);
        }
        if Instant::now() >= until {
            return Err(format!(
                "{} never held a number; at the last look it held {:?}",
                file.display(),
                fs::read_to_string(file)
            ));
        }
        between();
    }
}

/// Waits until `file` holds a whole line of text and returns it without its newline; for the file the fake writes with
/// text in it (`$1.cwd`). `put` ends its text with a newline and renames it into place, so a file without one is not
/// written yet. `between` and the error are as [`number_in`]'s.
///
/// # Errors
///
/// A message naming the file and what it held at the last look, when it holds no whole line within the guard.
pub(crate) fn text_in(file: &Path, mut between: impl FnMut()) -> Result<String, String> {
    let until = Instant::now() + NUMBER_GUARD;
    loop {
        if let Some(line) = fs::read_to_string(file)
            .ok()
            .and_then(|text| text.strip_suffix('\n').map(str::to_owned))
        {
            return Ok(line);
        }
        if Instant::now() >= until {
            return Err(format!(
                "{} never held a whole line; at the last look it held {:?}",
                file.display(),
                fs::read_to_string(file)
            ));
        }
        between();
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::process::Command;

    use super::*;

    /// A child process that is ended when it goes out of scope, so a failed assertion leaves nothing blocked on a fifo.
    struct Ending(std::process::Child);

    impl Drop for Ending {
        fn drop(&mut self) {
            self.0.kill().ok();
            self.0.wait().ok();
        }
    }

    /// A file in a fresh directory of its own.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tongs-numbers-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("create the test directory");
        dir
    }

    #[test]
    fn a_file_that_exists_but_is_not_written_yet_is_waited_for_and_never_misread() {
        let dir = scratch("half");
        let file = dir.join("pid");
        let gate = dir.join("gate");
        let made = Command::new("mkfifo")
            .arg(&gate)
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo made the fifo that holds the writer");
        // The writer creates the file and stops before it writes: the file is empty until the test releases it. It is a
        // process of its own, as the fake is.
        let mut writer = Ending(
            Command::new("/bin/sh")
                .args([
                    "-c",
                    r#": > "$1"; read -r _ < "$2"; printf '%s\n' 4242 >> "$1""#,
                    "writer",
                ])
                .arg(&file)
                .arg(&gate)
                .spawn()
                .expect("start the writer"),
        );
        let mut released = false;
        let waited = number_in(&file, || {
            if released {
                return;
            }
            released = true;
            // Opening the fifo for writing returns when the writer opens it to read, which it does after creating the
            // file: here the file exists and holds nothing.
            let mut hold = OpenOptions::new()
                .write(true)
                .open(&gate)
                .expect("open the fifo the writer waits on");
            assert_eq!(
                fs::read_to_string(&file).expect("the file exists"),
                "",
                "the writer is between creating the file and writing it"
            );
            assert!(
                fs::read_to_string(&file)
                    .expect("the file exists")
                    .trim()
                    .parse::<i32>()
                    .is_err(),
                "a read taken now fails to parse: the failure a test that reads once sees"
            );
            assert_eq!(try_number(&file), None, "and the wait counts it as not yet");
            hold.write_all(b"go\n").expect("release the writer");
        });
        assert_eq!(waited, Ok(4242), "the wait gives the whole number");
        assert!(
            writer.0.wait().expect("wait for the writer").success(),
            "the writer ended after it wrote"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_file_that_never_holds_a_number_is_named_in_the_error() {
        let dir = scratch("never");
        let file = dir.join("pid");
        fs::write(&file, "not a number\n").expect("write the file");
        assert_eq!(try_number(&file), None, "text is no number");
        assert_eq!(try_number(&dir.join("missing")), None, "nor is no file");
        assert_eq!(
            {
                fs::write(&file, "7\n").expect("write the file");
                try_number(&file)
            },
            Some(7),
            "a whole number with its newline is read"
        );
        fs::remove_dir_all(&dir).ok();
    }
}
