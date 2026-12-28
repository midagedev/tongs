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
    changed: Arc<Notify>,
    moving: Mutex<Moving>,
    moved: Notify,
    woken: Mutex<Vec<SessionId>>,
}

#[derive(Debug, Default)]
struct Moving {
    next: u64,
    calls: Vec<Movable>,
}

#[derive(Debug)]
struct Movable {
    id: u64,
    session: SessionId,
    moved: bool,
}

#[derive(Debug)]
pub(crate) struct MoveTicket {
    jobs: Arc<Jobs>,
    id: u64,
}

impl MoveTicket {
    pub(crate) fn moved(&self) -> BoxFuture<'static, ()> {
        let (jobs, id) = (Arc::clone(&self.jobs), self.id);
        Box::pin(async move {
            loop {
                let pressed = jobs.moved.notified();
                if jobs
                    .moving()
                    .calls
                    .iter()
                    .any(|call| call.id == id && call.moved)
                {
                    return;
                }
                pressed.await;
            }
        })
    }
}

impl Drop for MoveTicket {
    fn drop(&mut self) {
        self.jobs.moving().calls.retain(|call| call.id != self.id);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveRefused {
    NoCall,
    Full { most: usize },
}

impl MoveRefused {
    #[must_use]
    pub fn said(self) -> String {
        match self {
            Self::NoCall => String::from(
                "no call to move: a job needs this session's logs folder for its log (no_job_log)",
            ),
            Self::Full { most } => {
                format!("no room for another job: at most {most} run at once (too_many_jobs)")
            }
        }
    }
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
    pub(crate) ticket: Option<MoveTicket>,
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

    fn moving(&self) -> MutexGuard<'_, Moving> {
        self.moving.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn movable(self: &Arc<Self>, session: SessionId) -> MoveTicket {
        let mut moving = self.moving();
        moving.next = moving.next.wrapping_add(1);
        let id = moving.next;
        moving.calls.push(Movable {
            id,
            session,
            moved: false,
        });
        MoveTicket {
            jobs: Arc::clone(self),
            id,
        }
    }

    pub fn move_running(&self, session: SessionId) -> Result<usize, MoveRefused> {
        // WHY: the table's lock is held from the count to the mark, so two moves cannot both take the last slot.
        let table = self.lock();
        let mut moving = self.moving();
        let running = table.iter().filter(|job| job.view.end.is_none()).count();
        let held = moving.calls.iter().filter(|call| call.moved).count();
        let wanted = moving
            .calls
            .iter()
            .filter(|call| call.session == session && !call.moved)
            .count();
        if wanted == 0 {
            return Err(MoveRefused::NoCall);
        }
        if running + held + wanted > MOST_JOBS {
            return Err(MoveRefused::Full { most: MOST_JOBS });
        }
        for call in &mut moving.calls {
            call.moved |= call.session == session;
        }
        drop(moving);
        drop(table);
        self.moved.notify_waiters();
        Ok(wanted)
    }

    // WHY: a host that starts a turn when a model's job ends (the chat) says so per session, so the job's start can tell
    // the model it need not wait; an unattended run never does, and its results stay as they were.
    pub fn wakes(&self, session: SessionId) {
        let mut woken = self.woken.lock().unwrap_or_else(PoisonError::into_inner);
        if !woken.contains(&session) {
            woken.push(session);
        }
    }

    pub(crate) fn woken(&self, session: SessionId) -> bool {
        self.woken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&session)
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
        job.spool
            .watched(Arc::clone(&seen), Arc::clone(&self.changed));
        let number = job.number;
        let ticket = job.ticket.take();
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
        // WHY: the moved call's slot passes from its mark to its row under the one lock, so no count sees it twice or not at all.
        drop(ticket);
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
        text.push_str(" still running: wait for it, stop it with stop, or start it again with run_in_background and keep to leave it running on purpose; what still runs when the run ends is stopped.");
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

#[cfg(test)]
mod tests {
    use super::*;

    fn session(n: u8) -> SessionId {
        SessionId::from_bytes([n; 16])
    }

    #[test]
    fn a_move_takes_its_slots_under_the_tables_lock_so_two_cannot_pass_the_most() {
        let jobs = Arc::new(Jobs::default());
        let (one, two) = (session(1), session(2));
        let first: Vec<MoveTicket> = (0..MOST_JOBS - 1).map(|_| jobs.movable(one)).collect();
        let second = [jobs.movable(two), jobs.movable(two)];
        assert_eq!(jobs.move_running(one), Ok(MOST_JOBS - 1));
        assert_eq!(
            jobs.move_running(two),
            Err(MoveRefused::Full { most: MOST_JOBS }),
            "the first move holds its slots, so the two calls of the second find one left"
        );
        drop(second);
        let last = jobs.movable(two);
        assert_eq!(jobs.move_running(two), Ok(1), "one call fits the last slot");
        assert_eq!(
            jobs.move_running(two),
            Err(MoveRefused::NoCall),
            "a call already moved is not moved twice"
        );
        drop(first);
        drop(last);
        assert!(
            jobs.moving().calls.is_empty(),
            "a ticket dropped gives its slot back"
        );
    }

    #[test]
    fn the_refusals_say_why_and_the_most_is_the_tables_own() {
        assert_eq!(
            MoveRefused::Full { most: MOST_JOBS }.said(),
            format!("no room for another job: at most {MOST_JOBS} run at once (too_many_jobs)")
        );
        assert!(MoveRefused::NoCall.said().ends_with("(no_job_log)"));
        let jobs = Arc::new(Jobs::default());
        assert_eq!(
            jobs.move_running(session(1)),
            Err(MoveRefused::NoCall),
            "with no call to move it says so"
        );
    }
}
