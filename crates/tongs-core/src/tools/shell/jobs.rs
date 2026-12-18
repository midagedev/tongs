use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::capture::{Capture, Captured};
use super::executor::{LeftBehind, RunningCommand};
use super::log::Spool;
use super::{Done, Ended, drive};
use crate::BoxFuture;
use crate::entry::NOTE_LEAD;
use crate::ids::SessionId;
use crate::tools::support::push_fmt;

// PIN(2026-12-18): design value. The end of a job's output its note carries: enough for the last error or the line
// a server printed when it stopped, and small beside the 30 KB a result may hold.
const TAIL_BYTES: usize = 1200;
const TAIL_LINES: usize = 5;

// PIN(2026-12-18): design value. A task asks for one or two servers and a watcher at most; eight is room for that
// several times over and keeps a model that starts a job every call from filling the machine.
pub(crate) const MOST_JOBS: usize = 8;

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

#[derive(Debug, Default)]
pub(crate) struct Jobs {
    table: Mutex<Table>,
}

#[derive(Debug, Default)]
struct Table {
    next: u64,
    jobs: Vec<Job>,
}

#[derive(Debug)]
struct Job {
    id: u64,
    session: SessionId,
    name: String,
    pgid: u32,
    shown: String,
    kept: bool,
    stop: CancellationToken,
    state: State,
}

#[derive(Debug)]
enum State {
    Running(JoinHandle<()>),
    Stopping,
    Ended(End),
}

#[derive(Clone, Debug)]
enum End {
    Done {
        done: Done,
        after: Duration,
        tail: String,
    },
    Failed(String),
}

impl Drop for Job {
    fn drop(&mut self) {
        if let State::Running(task) = &self.state {
            task.abort();
        }
    }
}

pub(crate) struct Watched {
    pub(crate) session: SessionId,
    pub(crate) name: String,
    pub(crate) pgid: u32,
    pub(crate) shown: String,
    pub(crate) kept: bool,
    pub(crate) running: Box<dyn RunningCommand>,
    pub(crate) spool: Spool,
}

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn has_room(&self) -> bool {
        let table = self.lock();
        let running = table.jobs.iter().filter(|job| job.is_running()).count();
        running < MOST_JOBS
    }

    pub(crate) fn adopt(self: &Arc<Self>, job: Watched) {
        let stop = CancellationToken::new();
        let mut table = self.lock();
        let id = table.next;
        table.next = id.saturating_add(1);
        let work: BoxFuture<'static, ()> = Box::pin(watch(
            Arc::downgrade(self),
            id,
            job.running,
            job.spool,
            stop.clone(),
        ));
        let task = tokio::spawn(work);
        table.jobs.push(Job {
            id,
            session: job.session,
            name: job.name,
            pgid: job.pgid,
            shown: job.shown,
            kept: job.kept,
            stop,
            state: State::Running(task),
        });
    }

    fn ended(&self, id: u64, end: End) {
        if let Some(job) = self.lock().jobs.iter_mut().find(|job| job.id == id) {
            job.state = State::Ended(end);
        }
    }

    pub(crate) fn note(&self, session: SessionId) -> Option<String> {
        let mut text = NOTE_LEAD.to_owned();
        let mut told = false;
        self.lock().jobs.retain(|job| {
            let State::Ended(end) = &job.state else {
                return true;
            };
            if job.session != session {
                return true;
            }
            if told {
                text.push('\n');
            }
            told = true;
            said_end(&mut text, &job.name, end);
            let shown = &job.shown;
            match end {
                End::Done { tail, .. } if !tail.is_empty() => push_fmt(
                    &mut text,
                    format_args!(" The end of its output, in {shown}:\n{tail}"),
                ),
                End::Done { .. } | End::Failed(_) => {
                    push_fmt(&mut text, format_args!(" Its log is {shown}."));
                }
            }
            false
        });
        told.then_some(text)
    }

    pub(crate) fn end(&self, session: SessionId) -> BoxFuture<'_, JobsLeft> {
        Box::pin(self.stop(session))
    }

    async fn stop(&self, session: SessionId) -> JobsLeft {
        let mut left = JobsLeft::default();
        let mut tasks = Vec::new();
        self.lock().jobs.retain_mut(|job| {
            if job.session != session {
                return true;
            }
            if let State::Running(task) = std::mem::replace(&mut job.state, State::Stopping) {
                if job.kept {
                    task.abort();
                    left.kept.push(KeptJob {
                        name: job.name.clone(),
                        pgid: job.pgid,
                        log: job.shown.clone(),
                    });
                } else {
                    job.stop.cancel();
                    left.stopped.push(job.name.clone());
                    tasks.push(task);
                }
            }
            false
        });
        for task in tasks {
            // WHY: a task that panicked recorded no end and has nothing more to give; the job is stopped either way.
            task.await.ok();
        }
        left
    }
}

impl Job {
    const fn is_running(&self) -> bool {
        match self.state {
            State::Running(_) | State::Stopping => true,
            State::Ended(_) => false,
        }
    }
}

async fn watch(
    jobs: Weak<Jobs>,
    id: u64,
    mut running: Box<dyn RunningCommand>,
    mut spool: Spool,
    stop: CancellationToken,
) {
    let started = Instant::now();
    let never = tokio::time::sleep(Duration::MAX);
    let mut capture = Capture::new(TAIL_BYTES);
    let done = drive(&mut *running, &mut capture, &mut spool, &stop, never).await;
    let end = match done {
        Ok(done) => End::Done {
            done,
            after: started.elapsed(),
            tail: last_lines(capture.finish()),
        },
        Err(error) => End::Failed(error.for_model()),
    };
    if let Some(jobs) = jobs.upgrade() {
        jobs.ended(id, end);
    }
}

fn last_lines(seen: Captured) -> String {
    let text = if seen.tail.is_empty() {
        seen.head
    } else {
        seen.tail
    };
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let from = lines.len().saturating_sub(TAIL_LINES);
    lines.get(from..).unwrap_or_default().join("\n")
}

fn said_end(text: &mut String, name: &str, end: &End) {
    let (done, after) = match end {
        End::Done { done, after, .. } => (done, after),
        End::Failed(error) => {
            push_fmt(text, format_args!("{name} ended: {error}"));
            return;
        }
    };
    match done.ended {
        Ended::Exited { code } => push_fmt(text, format_args!("{name} ended: exit {code}")),
        Ended::Signaled { signal } => {
            push_fmt(
                text,
                format_args!("{name} ended: killed by signal {signal}"),
            );
        }
        Ended::TimedOut | Ended::Cancelled => push_fmt(text, format_args!("{name} was stopped")),
    }
    let tenths = after.as_millis() / 100;
    if tenths < 100 {
        push_fmt(
            text,
            format_args!(" after {}.{} s.", tenths / 10, tenths % 10),
        );
    } else {
        push_fmt(text, format_args!(" after {} s.", tenths / 10));
    }
    if done.left == LeftBehind::Running {
        text.push_str(" Processes it left running were stopped with it.");
    }
}
