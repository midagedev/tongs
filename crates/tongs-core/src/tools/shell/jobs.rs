use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::capture::Capture;
use super::executor::{LeftBehind, RunningCommand};
use super::log::{Seen, Spool};
use super::{Ended, drive};
use crate::BoxFuture;
use crate::entry::NOTE_LEAD;
use crate::ids::SessionId;
use crate::tools::support::push_fmt;

// PIN(2026-12-18): design value. The end of a job's output its note carries: the last 3 lines of one that exited 0,
// the last 20 of one that failed, so the error is there, within 2 KB, small beside the 30 KB a result may hold.
const TAIL_BYTES: usize = 4096;
const TAIL_LINES_OK: usize = 3;
const TAIL_LINES_FAILED: usize = 20;
const TAIL_MOST: usize = 2048;

// PIN(2026-12-18): design value. A task asks for one or two servers and a watcher at most; eight is room for that
// several times over and keeps a model that starts a job every call from filling the machine.
pub(crate) const MOST_JOBS: usize = 8;

// PIN(2026-12-18): design value. Ended jobs `/jobs` lists and reads the log of, once their end was told: as many as
// may run at once, so a chat that looks after a burst of ends still finds each, and a long session does not grow.
const MOST_ENDED: usize = 8;

fn prune(table: &mut Vec<Job>, session: SessionId) {
    let done = |job: &Job| job.session == session && job.view.end.is_some() && job.told;
    let mut over = table
        .iter()
        .filter(|job| done(job))
        .count()
        .saturating_sub(MOST_ENDED);
    table.retain(|job| {
        if over > 0 && done(job) {
            over -= 1;
            return false;
        }
        true
    });
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobsLeft {
    pub stopped: Vec<String>,
    pub kept: Vec<KeptJob>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptJob {
    pub name: String,
    pub pgid: u32,
    pub log: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobEnd {
    Exited(i32),
    Signaled(i32),
    Stopped,
    Left,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobView {
    pub number: u64,
    pub command: String,
    pub pgid: u32,
    pub log: String,
    pub kept: bool,
    pub person: bool,
    pub ran: Duration,
    pub last: String,
    pub end: Option<JobEnd>,
}

#[derive(Debug, Default)]
pub struct Jobs {
    table: Mutex<Vec<Job>>,
    changed: Notify,
    asked: Mutex<(u64, Option<SessionId>)>,
    moving: Notify,
}

#[derive(Debug)]
struct Job {
    view: JobView,
    session: SessionId,
    started: Instant,
    seen: Arc<Mutex<Seen>>,
    stop: CancellationToken,
    task: Option<JoinHandle<()>>,
    tail: String,
    told: bool,
    wakes: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

pub(crate) struct Watched {
    pub(crate) session: SessionId,
    pub(crate) number: u64,
    pub(crate) command: String,
    pub(crate) pgid: u32,
    pub(crate) shown: String,
    pub(crate) kept: bool,
    pub(crate) person: bool,
    pub(crate) leader_gone: bool,
    pub(crate) running: Box<dyn RunningCommand>,
    pub(crate) spool: Spool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    One(u64),
    All,
}

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, Vec<Job>> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn asked(&self) -> MutexGuard<'_, (u64, Option<SessionId>)> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn move_running(&self, session: SessionId) -> bool {
        let room = self.has_room();
        if room {
            let mut asked = self.asked();
            *asked = (asked.0.wrapping_add(1), Some(session));
            drop(asked);
            self.moving.notify_waiters();
        }
        room
    }

    pub(crate) async fn moves(self: Arc<Self>, session: SessionId) {
        // WHY: only a press after the call began moves it, so the count it saw at its start is the one to pass.
        let began = self.asked().0;
        loop {
            let pressed = self.moving.notified();
            let asked = *self.asked();
            if asked.0 != began && asked.1 == Some(session) {
                return;
            }
            pressed.await;
        }
    }

    pub(crate) fn has_room(&self) -> bool {
        self.lock()
            .iter()
            .filter(|job| job.view.end.is_none())
            .count()
            < MOST_JOBS
    }

    pub(crate) fn adopt(self: &Arc<Self>, mut job: Watched) {
        let stop = CancellationToken::new();
        let seen = Arc::new(Mutex::new(Seen::default()));
        job.spool.watched(Arc::clone(&seen));
        let number = job.number;
        let mut table = self.lock();
        let work: BoxFuture<'static, ()> = Box::pin(watch(
            Arc::downgrade(self),
            number,
            job.leader_gone,
            job.running,
            job.spool,
            stop.clone(),
        ));
        table.push(Job {
            view: JobView {
                number,
                command: job.command,
                pgid: job.pgid,
                log: job.shown,
                kept: job.kept,
                person: job.person,
                ran: Duration::ZERO,
                last: String::new(),
                end: None,
            },
            session: job.session,
            started: Instant::now(),
            seen,
            stop,
            task: Some(tokio::spawn(work)),
            tail: String::new(),
            told: job.person,
            wakes: !job.person,
        });
        drop(table);
        self.changed.notify_one();
    }

    fn ended(&self, number: u64, end: JobEnd, tail: String) {
        let mut table = self.lock();
        if let Some(job) = table.iter_mut().find(|job| job.view.number == number) {
            job.view.ran = job.started.elapsed();
            job.view.end = Some(end);
            job.tail = tail;
            job.task = None;
            let session = job.session;
            prune(&mut table, session);
        }
        drop(table);
        self.changed.notify_one();
    }

    pub fn changed(&self) -> &Notify {
        &self.changed
    }

    #[must_use]
    pub fn list(&self, session: SessionId) -> Vec<JobView> {
        self.lock()
            .iter()
            .filter(|job| job.session == session)
            .map(|job| {
                let mut view = job.view.clone();
                if view.end.is_none() {
                    view.ran = job.started.elapsed();
                }
                let seen = job.seen.lock().unwrap_or_else(PoisonError::into_inner);
                view.last.clone_from(&seen.last);
                view
            })
            .collect()
    }

    pub(crate) fn note(&self, session: SessionId) -> Option<String> {
        let mut text = NOTE_LEAD.to_owned();
        let mut told = false;
        let mut table = self.lock();
        for job in table.iter_mut() {
            let Some(end) = job.view.end else {
                continue;
            };
            if job.told || job.session != session {
                continue;
            }
            job.told = true;
            if told {
                text.push('\n');
            }
            told = true;
            let view = &job.view;
            push_fmt(&mut text, format_args!("[{}] ", view.number));
            said_end(&mut text, end, view.ran);
            let lines = job
                .seen
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .lines;
            let command = view.command.lines().next().unwrap_or_default();
            let command = command
                .get(..command.floor_char_boundary(80))
                .unwrap_or_default();
            push_fmt(
                &mut text,
                format_args!(": {command} (log: {}, {lines} lines)", view.log),
            );
            if !job.tail.is_empty() {
                text.push('\n');
                text.push_str(&job.tail);
            }
        }
        prune(&mut table, session);
        told.then_some(text)
    }

    // WHY: the highest untold job's number, so a waker can tell new news from news a failed turn did not tell.
    #[must_use]
    pub fn news(&self, session: SessionId) -> u64 {
        self.lock()
            .iter()
            .filter(|job| {
                job.session == session && job.view.end.is_some() && !job.told && job.wakes
            })
            .map(|job| job.view.number)
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn running(&self, session: SessionId) -> Option<String> {
        let mut text = NOTE_LEAD.to_owned();
        let mut told = false;
        for job in self.lock().iter() {
            let view = &job.view;
            if job.session != session || view.end.is_some() || view.kept || view.person {
                continue;
            }
            if told {
                text.push_str(", ");
            }
            told = true;
            push_fmt(&mut text, format_args!("[{}]", view.number));
        }
        text.push_str(" still running: wait for it, stop it with stop, or start it again with keep to leave it running on purpose; what still runs when the run ends is stopped.");
        told.then_some(text)
    }

    #[must_use]
    pub fn said_stopped(stopped: &[u64]) -> Option<String> {
        let mut text = String::from("stopped");
        for number in stopped {
            push_fmt(&mut text, format_args!(" [{number}]"));
        }
        (!stopped.is_empty()).then_some(text)
    }

    pub fn stop(&self, session: SessionId, which: Which, person: bool) -> BoxFuture<'_, Vec<u64>> {
        Box::pin(self.stopping(session, which, person))
    }

    async fn stopping(&self, session: SessionId, which: Which, person: bool) -> Vec<u64> {
        let mut stopped = Vec::new();
        let mut tasks = Vec::new();
        for job in self.lock().iter_mut() {
            let picked = match which {
                Which::One(number) => job.view.number == number,
                Which::All => true,
            } && (person || !job.view.person);
            if !picked || job.session != session || job.view.kept {
                continue;
            }
            if let Some(task) = job.task.take() {
                job.wakes = !person;
                job.stop.cancel();
                stopped.push(job.view.number);
                tasks.push(task);
            }
        }
        for task in tasks {
            // WHY: a task that panicked recorded no end and has nothing more to give; the job is stopped either way.
            task.await.ok();
        }
        stopped
    }

    pub(crate) fn end(&self, session: SessionId) -> BoxFuture<'_, JobsLeft> {
        Box::pin(async move {
            let stopped = self.stopping(session, Which::All, true).await;
            let mut left = JobsLeft::default();
            self.lock().retain(|job| {
                if job.session != session {
                    return true;
                }
                let name = format!("shell-{}", job.view.number);
                if stopped.contains(&job.view.number) {
                    left.stopped.push(name);
                } else if job.view.kept && job.task.is_some() {
                    left.kept.push(KeptJob {
                        name,
                        pgid: job.view.pgid,
                        log: job.view.log.clone(),
                    });
                }
                false
            });
            left
        })
    }
}

async fn watch(
    jobs: Weak<Jobs>,
    number: u64,
    leader_gone: bool,
    mut running: Box<dyn RunningCommand>,
    mut spool: Spool,
    stop: CancellationToken,
) {
    let mut capture = Capture::new(TAIL_BYTES);
    // WHY: a left group's leader, the shell that left it, was reaped by the call: its exit is not the job's.
    let mut left = leader_gone;
    let end = loop {
        let done = drive(
            &mut *running,
            &mut capture,
            &mut spool,
            &stop,
            tokio::time::sleep(Duration::MAX),
            super::never_moved(),
        )
        .await;
        let Ok(Some(done)) = done else {
            break JobEnd::Failed;
        };
        if done.left == LeftBehind::Running && done.ended != Ended::Cancelled {
            left = true;
            continue;
        }
        break match done.ended {
            Ended::TimedOut | Ended::Cancelled => JobEnd::Stopped,
            _ if left => JobEnd::Left,
            Ended::Exited { code } => JobEnd::Exited(code),
            Ended::Signaled { signal } => JobEnd::Signaled(signal),
        };
    };
    let seen = capture.finish();
    let text = if seen.tail.is_empty() {
        seen.head
    } else {
        seen.tail
    };
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let most = if end == JobEnd::Exited(0) {
        TAIL_LINES_OK
    } else {
        TAIL_LINES_FAILED
    };
    let tail = lines
        .get(lines.len().saturating_sub(most)..)
        .unwrap_or_default()
        .join("\n");
    let tail = tail.get(tail.ceil_char_boundary(tail.len().saturating_sub(TAIL_MOST))..);
    if let Some(jobs) = jobs.upgrade() {
        jobs.ended(number, end, tail.unwrap_or_default().to_owned());
    }
}

fn said_end(text: &mut String, end: JobEnd, ran: Duration) {
    match end {
        JobEnd::Exited(code) => push_fmt(text, format_args!("exited {code}")),
        JobEnd::Signaled(signal) => push_fmt(text, format_args!("killed by signal {signal}")),
        JobEnd::Stopped => text.push_str("was stopped"),
        JobEnd::Left => text.push_str("ended"),
        JobEnd::Failed => text.push_str("could not be read to its end"),
    }
    let seconds = ran.as_secs();
    if seconds < 60 {
        push_fmt(text, format_args!(" after {seconds}s"));
    } else {
        push_fmt(
            text,
            format_args!(" after {}m {}s", seconds / 60, seconds % 60),
        );
    }
}
