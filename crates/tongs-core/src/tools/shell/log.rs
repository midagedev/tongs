use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::store::dir::{create_private, private_dir};
use crate::tools::seam::BoxFuture;
use crate::tools::support::blocking;
use crate::workfolder::WorkFolder;

// PIN(2026-12-18): design value. A log holds what a model may read back with `read` or `grep`; 64 MiB is two thousand
// times the 30 KB a result shows, so only a runaway command reaches it, and it bounds what one call leaves on the disk.
pub(crate) const LOG_CAP: u64 = 64 * 1024 * 1024;

// PIN(2026-12-18): design value. Each try that finds its number taken moves one up; only calls made at the same moment
// in one session race for a number, so a few tries settle it and a folder that refuses every name gives no log.
const NUMBER_TRIES: u32 = 64;

const PREFIX: &str = "shell-";
const SUFFIX: &str = ".log";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptLog {
    Whole { path: String },
    First { path: String, bytes: u64 },
}

impl KeptLog {
    #[must_use]
    pub fn path(&self) -> &str {
        match self {
            Self::Whole { path } | Self::First { path, .. } => path,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Spool {
    state: State,
    seen: Option<Watch>,
}

#[derive(Debug)]
struct Watch {
    seen: Arc<Mutex<Seen>>,
    changed: Arc<Notify>,
}

#[derive(Debug, Default)]
pub(crate) struct Seen {
    pub(crate) last: String,
    pub(crate) lines: u64,
    told: Option<Instant>,
    trailing: bool,
}

#[derive(Clone, Copy)]
enum Wake {
    Now,
    At(Instant),
    No,
}

// PIN(2026-12-18): design value. The last line a job's live row shows: wider than any terminal row it is cut to.
const LAST_MOST: usize = 240;

// PIN(2026-12-22): design value. A new last line wakes whoever watches the jobs at most four times a second: a job that
// prints once a second has each line on its row as it lands, not at the row's next second, and a chatty one wakes the
// chat no more often than a person reads a row. A line held back is told at the end of its quarter second, by one timer
// a job at most, so the last line of a burst is on the row within 250 ms and a job that prints nothing sets none.
const LAST_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug)]
enum State {
    Off,
    Waiting { dir: PathBuf, work: WorkFolder },
    Writing(Open),
    Full(Open),
}

#[derive(Debug)]
struct Open {
    file: File,
    written: u64,
    shown: String,
    named: Named,
}

#[derive(Debug)]
struct Named {
    path: PathBuf,
    keep: bool,
}

impl Drop for Named {
    fn drop(&mut self) {
        if !self.keep {
            // WHY: a log nobody is told about is removed; one already gone, or a folder that refuses, leaves nothing to do.
            fs::remove_file(&self.path).ok();
        }
    }
}

enum Job {
    Start {
        dir: PathBuf,
        work: WorkFolder,
        bytes: Vec<u8>,
    },
    Write {
        open: Open,
        bytes: Vec<u8>,
    },
}

impl Spool {
    pub(crate) const fn off() -> Self {
        Self {
            state: State::Off,
            seen: None,
        }
    }

    pub(crate) fn watched(&mut self, seen: Arc<Mutex<Seen>>, changed: Arc<Notify>) {
        self.seen = Some(Watch { seen, changed });
    }

    pub(crate) fn waiting(work: &WorkFolder) -> Self {
        match work.logs() {
            Some(dir) => Self {
                state: State::Waiting {
                    dir: dir.to_path_buf(),
                    work: work.clone(),
                },
                seen: None,
            },
            None => Self::off(),
        }
    }

    pub(crate) fn push<'a>(
        &'a mut self,
        earlier: Option<Vec<u8>>,
        bytes: Vec<u8>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(watch) = &self.seen {
                watch.wake(watch.saw(&bytes));
            }
            let job = match std::mem::replace(&mut self.state, State::Off) {
                State::Waiting { dir, work } => {
                    let Some(mut all) = earlier else {
                        self.state = State::Waiting { dir, work };
                        return;
                    };
                    all.extend_from_slice(&bytes);
                    Job::Start {
                        dir,
                        work,
                        bytes: all,
                    }
                }
                State::Writing(open) => Job::Write { open, bytes },
                other @ (State::Off | State::Full(_)) => {
                    self.state = other;
                    return;
                }
            };
            // WHY: a pool that lost the job dropped its file with it, which removes it; the call goes on without a log.
            self.state = blocking(cancel, move |_| Ok(run(job)))
                .await
                .unwrap_or(State::Off);
        })
    }

    pub(crate) fn for_job(&mut self, kept: bool) -> Option<(PathBuf, String, Option<File>)> {
        let State::Writing(open) = &mut self.state else {
            return None;
        };
        open.named.keep = true;
        let named = (open.named.path.clone(), open.shown.clone());
        if !kept {
            return Some((named.0, named.1, None));
        }
        let State::Writing(open) = std::mem::replace(&mut self.state, State::Off) else {
            return None;
        };
        Some((named.0, named.1, Some(open.file)))
    }

    pub(crate) fn finish(self) -> Option<KeptLog> {
        let (open, whole) = match self.state {
            State::Off | State::Waiting { .. } => return None,
            State::Writing(open) => (open, true),
            State::Full(open) => (open, false),
        };
        let Open {
            file,
            written,
            shown: path,
            mut named,
        } = open;
        drop(file);
        named.keep = true;
        Some(if whole {
            KeptLog::Whole { path }
        } else {
            KeptLog::First {
                path,
                bytes: written,
            }
        })
    }
}

impl Watch {
    fn wake(&self, wake: Wake) {
        match wake {
            Wake::Now => self.changed.notify_one(),
            Wake::At(at) => {
                let seen = Arc::clone(&self.seen);
                let changed = Arc::clone(&self.changed);
                drop(tokio::spawn(async move {
                    tokio::time::sleep_until(at).await;
                    {
                        let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
                        seen.trailing = false;
                        seen.told = Some(seen.told.map_or(at, |told| told.max(at)));
                    }
                    changed.notify_one();
                }));
            }
            Wake::No => {}
        }
    }

    fn saw(&self, bytes: &[u8]) -> Wake {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let text = String::from_utf8_lossy(bytes);
        let count = u64::try_from(text.matches('\n').count()).unwrap_or(u64::MAX);
        seen.lines = seen.lines.saturating_add(count);
        let Some(line) = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
        else {
            return Wake::No;
        };
        let line = line
            .get(..line.floor_char_boundary(LAST_MOST))
            .unwrap_or_default();
        if line == seen.last {
            return Wake::No;
        }
        line.clone_into(&mut seen.last);
        let now = Instant::now();
        match seen.told {
            Some(told) if now.duration_since(told) < LAST_EVERY => {
                if seen.trailing {
                    Wake::No
                } else {
                    seen.trailing = true;
                    Wake::At(told + LAST_EVERY)
                }
            }
            Some(_) | None => {
                seen.told = Some(now);
                Wake::Now
            }
        }
    }
}

fn run(job: Job) -> State {
    let (open, bytes) = match job {
        Job::Start { dir, work, bytes } => match create(&dir, &work) {
            Ok(open) => (open, bytes),
            // WHY: a log is a copy the result may name; a folder that cannot take one leaves the call as it was.
            Err(_) => return State::Off,
        },
        Job::Write { open, bytes } => (open, bytes),
    };
    // WHY: a full disk or a failed write ends the log, and the dropped file is removed; the call goes on without it.
    write(open, bytes).unwrap_or(State::Off)
}

fn create(dir: &Path, work: &WorkFolder) -> io::Result<Open> {
    prepare(dir)?;
    create_from(dir, next_number(dir)?, work)
}

fn prepare(dir: &Path) -> io::Result<()> {
    match private_dir(dir, false) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    if fs::symlink_metadata(dir)?.is_dir() {
        Ok(())
    } else {
        Err(io::Error::from(io::ErrorKind::NotADirectory))
    }
}

fn create_from(dir: &Path, first: u64, work: &WorkFolder) -> io::Result<Open> {
    let mut number = first;
    for _ in 0..NUMBER_TRIES {
        let path = dir.join(format!("{PREFIX}{number}{SUFFIX}"));
        match create_private(&path) {
            Ok(file) => {
                return Ok(Open {
                    file,
                    written: 0,
                    shown: shown(&path, work),
                    named: Named { path, keep: false },
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                number = number.saturating_add(1);
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

fn next_number(dir: &Path) -> io::Result<u64> {
    let mut highest = 0_u64;
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let number = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX))
            .and_then(|name| name.strip_suffix(SUFFIX))
            .and_then(|digits| digits.parse::<u64>().ok());
        if let Some(number) = number {
            highest = highest.max(number);
        }
    }
    Ok(highest.saturating_add(1))
}

fn write(mut open: Open, mut bytes: Vec<u8>) -> io::Result<State> {
    let room = usize::try_from(LOG_CAP.saturating_sub(open.written)).unwrap_or(usize::MAX);
    let full = bytes.len() > room;
    bytes.truncate(room);
    open.file.write_all(&bytes)?;
    open.written = open
        .written
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    Ok(if full {
        State::Full(open)
    } else {
        State::Writing(open)
    })
}

fn shown(path: &Path, work: &WorkFolder) -> String {
    let text = path.to_string_lossy();
    // WHY: a path the work folder cannot place is still the file's; the shell reads it where the file tools cannot.
    work.resolve(&text)
        .map_or_else(|_| text.into_owned(), |place| place.shown().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tongs-log-{name}-{}", std::process::id()));
            fs::remove_dir_all(&dir).ok();
            fs::create_dir_all(&dir).expect("create the scratch folder");
            Self(fs::canonicalize(&dir).expect("resolve the scratch folder"))
        }

        fn logs(&self) -> PathBuf {
            self.0.join("logs")
        }

        fn work(&self) -> WorkFolder {
            WorkFolder::none().with_logs(self.logs())
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.logs())
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            names
        }

        fn writing(&self) -> Spool {
            Spool {
                seen: None,
                state: State::Writing(create(&self.logs(), &self.work()).expect("a log")),
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn open_of(spool: &mut Spool) -> &mut Open {
        let State::Writing(open) = &mut spool.state else {
            panic!("the log is not open");
        };
        open
    }

    #[test]
    fn the_next_number_is_one_above_the_highest_log_and_other_names_do_not_count() {
        let scratch = Scratch::new("numbers");
        fs::create_dir(scratch.logs()).expect("the folder");
        for name in [
            "shell-2.log",
            "shell-7.log",
            "shell-x.log",
            "notes",
            "shell-9.txt",
        ] {
            fs::write(scratch.logs().join(name), "").expect("a file");
        }
        assert_eq!(
            next_number(&scratch.logs()).expect("the folder reads"),
            8,
            "one above shell-7.log, the highest log"
        );
    }

    #[test]
    fn a_number_taken_between_the_count_and_the_create_is_passed_over() {
        let scratch = Scratch::new("taken");
        prepare(&scratch.logs()).expect("the folder");
        let counted = next_number(&scratch.logs()).expect("the folder reads");
        fs::write(
            scratch.logs().join(format!("shell-{counted}.log")),
            "another call's",
        )
        .expect("another call takes the number first");
        let open = create_from(&scratch.logs(), counted, &scratch.work()).expect("a log");
        assert_eq!(
            open.named.path,
            scratch.logs().join(format!("shell-{}.log", counted + 1)),
            "the taken number is passed over, and the other call's file is left alone"
        );
        assert_eq!(
            fs::read_to_string(scratch.logs().join(format!("shell-{counted}.log")))
                .expect("it stays"),
            "another call's",
            "two calls never share a file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_is_private_and_so_is_each_log() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new("modes");
        let open = create(&scratch.logs(), &scratch.work()).expect("a log");
        let mode =
            |path: &Path| fs::metadata(path).expect("it exists").permissions().mode() & 0o777;
        assert_eq!(
            mode(&scratch.logs()),
            0o700,
            "the logs folder is the owner's"
        );
        assert_eq!(mode(&open.named.path), 0o600, "a log is the owner's");
    }

    #[cfg(unix)]
    #[test]
    fn a_logs_place_that_is_a_link_gives_no_log() {
        let scratch = Scratch::new("link");
        let elsewhere = scratch.0.join("elsewhere");
        fs::create_dir(&elsewhere).expect("a folder elsewhere");
        std::os::unix::fs::symlink(&elsewhere, scratch.logs()).expect("a link in the logs place");
        assert!(
            create(&scratch.logs(), &scratch.work()).is_err(),
            "a link is not followed"
        );
        assert!(
            fs::read_dir(&elsewhere).expect("reads").next().is_none(),
            "nothing is written where the link points"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_last_line_wakes_the_jobs_watcher_four_times_a_second_and_at_a_burst_end() {
        let cancel = CancellationToken::new();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let changed = Arc::new(Notify::new());
        let mut spool = Spool::off();
        spool.watched(Arc::clone(&seen), Arc::clone(&changed));
        let woke = || async {
            tokio::time::timeout(Duration::ZERO, changed.notified())
                .await
                .is_ok()
        };
        let last = || seen.lock().expect("seen").last.clone();
        spool.push(None, b"step 1/40 ok\n".to_vec(), &cancel).await;
        assert!(woke().await, "a job's first line wakes the watcher at once");
        assert_eq!(last(), "step 1/40 ok");
        spool.push(None, b"step 2/40 ok\n".to_vec(), &cancel).await;
        spool.push(None, b"step 3/40 ok\n".to_vec(), &cancel).await;
        assert!(
            !woke().await,
            "more within a quarter second wait for the end of it"
        );
        assert_eq!(last(), "step 3/40 ok", "though the line is kept at once");
        tokio::time::advance(LAST_EVERY).await;
        tokio::task::yield_now().await;
        assert!(
            woke().await,
            "the last of the burst is told at the end of the quarter second"
        );
        assert!(!woke().await, "once, by one timer");
        spool
            .push(None, b"step 3/40 ok\n\n".to_vec(), &cancel)
            .await;
        tokio::time::advance(LAST_EVERY).await;
        tokio::task::yield_now().await;
        assert!(
            !woke().await,
            "the same last line again is no news, and sets no timer"
        );
        spool.push(None, b"step 4/40 ok\n".to_vec(), &cancel).await;
        assert!(
            woke().await,
            "a new one a quarter second on wakes it at once"
        );
        assert_eq!(
            seen.lock().expect("seen").lines,
            6,
            "and every line is counted"
        );
    }

    #[tokio::test]
    async fn nothing_is_written_until_the_output_is_cut_and_then_all_of_it() {
        let scratch = Scratch::new("waits");
        let cancel = CancellationToken::new();
        let mut spool = Spool::waiting(&scratch.work());
        spool.push(None, b"seen whole\n".to_vec(), &cancel).await;
        assert!(!scratch.logs().exists(), "output not cut touches no disk");
        spool
            .push(Some(b"seen whole\n".to_vec()), b"cut\n".to_vec(), &cancel)
            .await;
        spool.push(None, b"more\n".to_vec(), &cancel).await;
        let path = scratch.logs().join("shell-1.log");
        assert_eq!(
            spool.finish(),
            Some(KeptLog::Whole {
                path: path.to_string_lossy().into_owned()
            }),
            "a cut output's log is named"
        );
        assert_eq!(
            fs::read_to_string(&path).expect("the log"),
            "seen whole\ncut\nmore\n",
            "the log holds what came before the cut, the cut push and what followed"
        );
    }

    #[tokio::test]
    async fn a_full_log_stays_through_later_output_and_is_named_as_the_first_bytes() {
        let scratch = Scratch::new("full");
        let cancel = CancellationToken::new();
        let mut spool = scratch.writing();
        open_of(&mut spool).written = LOG_CAP - 4;
        let path = open_of(&mut spool).named.path.clone();
        spool.push(None, b"abcdefgh".to_vec(), &cancel).await;
        spool.push(None, b"later".to_vec(), &cancel).await;
        spool.push(None, b"and later".to_vec(), &cancel).await;
        assert_eq!(
            spool.finish(),
            Some(KeptLog::First {
                path: path.to_string_lossy().into_owned(),
                bytes: LOG_CAP
            }),
            "output past the cap leaves the log and its name as they were"
        );
        assert_eq!(
            fs::read(&path).expect("the log stays"),
            b"abcd",
            "nothing past the cap is written"
        );
    }

    #[tokio::test]
    async fn a_write_that_fails_ends_the_log_removes_the_file_and_names_nothing() {
        let scratch = Scratch::new("fails");
        let cancel = CancellationToken::new();
        let mut spool = scratch.writing();
        spool.push(None, b"kept\n".to_vec(), &cancel).await;
        let path = open_of(&mut spool).named.path.clone();
        assert!(path.exists(), "a working log is on disk");
        open_of(&mut spool).file = File::open(&path).expect("the same file, opened to read only");
        spool.push(None, b"lost".to_vec(), &cancel).await;
        assert!(
            matches!(spool.state, State::Off),
            "a failed write ends the log"
        );
        assert!(!path.exists(), "the file of a failed log is removed");
        assert_eq!(spool.finish(), None, "a failed log is never named");
    }

    #[tokio::test]
    async fn a_spool_dropped_before_its_end_removes_its_file() {
        let scratch = Scratch::new("drop");
        let cancel = CancellationToken::new();
        let mut spool = scratch.writing();
        spool.push(None, b"part".to_vec(), &cancel).await;
        assert_eq!(
            scratch.names(),
            ["shell-1.log"],
            "the log is written as it runs"
        );
        drop(spool);
        assert!(scratch.names().is_empty(), "a dropped call leaves no log");
    }

    #[tokio::test]
    async fn no_logs_place_gives_no_log() {
        let cancel = CancellationToken::new();
        let mut spool = Spool::waiting(&WorkFolder::none());
        spool
            .push(Some(b"a".to_vec()), b"b".to_vec(), &cancel)
            .await;
        assert_eq!(
            spool.finish(),
            None,
            "without a session folder the call is as before"
        );
        let scratch = Scratch::new("place");
        let mut spool = Spool::waiting(&scratch.work());
        spool
            .push(Some(b"a".to_vec()), b"b".to_vec(), &cancel)
            .await;
        assert!(
            spool.finish().is_some(),
            "the same pushes with a logs place are logged"
        );
    }
}
