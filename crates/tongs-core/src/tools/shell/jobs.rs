use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::capture::Capture;
use super::executor::{LeftBehind, RunningCommand};
use super::log::{Spool, tail};
use super::{Done, Ended, drive};
use crate::entry::NOTE_LEAD;
use crate::ids::SessionId;
use crate::tools::support::{blocking, push_fmt};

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
    log: PathBuf,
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
    Done { done: Done, after: Duration },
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
    pub(crate) log: PathBuf,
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
        let task = tokio::spawn(watch(
            Arc::downgrade(self),
            id,
            job.running,
            job.spool,
            stop.clone(),
        ));
        table.jobs.push(Job {
            id,
            session: job.session,
            name: job.name,
            pgid: job.pgid,
            log: job.log,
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

    pub(crate) async fn note(
        &self,
        session: SessionId,
        cancel: &CancellationToken,
    ) -> Option<(String, Vec<u64>)> {
        let ended: Vec<(u64, String, PathBuf, String, End)> = self
            .lock()
            .jobs
            .iter()
            .filter(|job| job.session == session)
            .filter_map(|job| match &job.state {
                State::Ended(end) => Some((
                    job.id,
                    job.name.clone(),
                    job.log.clone(),
                    job.shown.clone(),
                    end.clone(),
                )),
                State::Running(_) | State::Stopping => None,
            })
            .collect();
        if ended.is_empty() {
            return None;
        }
        let paths: Vec<PathBuf> = ended
            .iter()
            .map(|(_, _, path, _, _)| path.clone())
            .collect();
        // WHY: a log that cannot be read leaves the note without its last lines; the end itself is still told.
        let tails = blocking(cancel, move |_| {
            Ok(paths
                .iter()
                .map(|path| tail(path).unwrap_or_default())
                .collect::<Vec<_>>())
        })
        .await
        .unwrap_or_default();
        let mut text = NOTE_LEAD.to_owned();
        let mut ids = Vec::with_capacity(ended.len());
        for (at, (id, name, _, shown, end)) in ended.iter().enumerate() {
            if at > 0 {
                text.push('\n');
            }
            said_end(&mut text, name, end);
            match tails.get(at).filter(|tail| !tail.is_empty()) {
                Some(tail) => push_fmt(
                    &mut text,
                    format_args!(" The end of its log, {shown}:\n{tail}"),
                ),
                None => push_fmt(&mut text, format_args!(" Its log, {shown}, is empty.")),
            }
            ids.push(*id);
        }
        Some((text, ids))
    }

    pub(crate) fn told(&self, ids: &[u64]) {
        self.lock().jobs.retain(|job| !ids.contains(&job.id));
    }

    pub(crate) async fn end(&self, session: SessionId) -> JobsLeft {
        let mut left = JobsLeft::default();
        let tasks: Vec<JoinHandle<()>> = {
            let mut table = self.lock();
            let mut tasks = Vec::new();
            table.jobs.retain_mut(|job| {
                if job.session != session {
                    return true;
                }
                if job.kept {
                    if job.is_running() {
                        left.kept.push(KeptJob {
                            name: job.name.clone(),
                            pgid: job.pgid,
                            log: job.shown.clone(),
                        });
                    }
                    return false;
                }
                match std::mem::replace(&mut job.state, State::Stopping) {
                    State::Running(task) => {
                        job.stop.cancel();
                        tasks.push(task);
                    }
                    State::Stopping => {}
                    State::Ended(end) => job.state = State::Ended(end),
                }
                true
            });
            tasks
        };
        for task in tasks {
            // WHY: a task that panicked or was aborted recorded no end; its job is dropped below with the rest.
            task.await.ok();
        }
        self.lock().jobs.retain(|job| {
            if job.session != session {
                return true;
            }
            if let State::Ended(End::Done { done, .. }) = &job.state
                && done.ended == Ended::Cancelled
            {
                left.stopped.push(job.name.clone());
            }
            false
        });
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
    let done = drive(
        &mut *running,
        &mut Capture::new(0),
        &mut spool,
        &stop,
        never,
    )
    .await;
    let end = match done {
        Ok(done) => End::Done {
            done,
            after: started.elapsed(),
        },
        Err(error) => End::Failed(error.for_model()),
    };
    if let Some(jobs) = jobs.upgrade() {
        jobs.ended(id, end);
    }
}

fn said_end(text: &mut String, name: &str, end: &End) {
    let (done, after) = match end {
        End::Done { done, after } => (done, after),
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
