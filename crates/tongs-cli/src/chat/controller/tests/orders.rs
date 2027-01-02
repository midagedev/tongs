use std::fmt::Write as _;

use crate::chat::engines::Connected;
use tongs_core::entry::{CommandEnd, CommandEntry};
use tongs_core::journal::Lost;
use tongs_core::run::{CommandOutcome, RunEnd};
use tongs_core::tools::JobEnd;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Say,
    Bang,
    Draft,
    Enter,
    Compact,
    Esc,
    CtrlC,
    CtrlD,
    Up,
    New,
    Model,
    Go,
    Retry,
    Edit,
    Visit,
    Allow,
    Term,
    Starts,
    Heard,
    Asks,
    Ends,
    EndsByItself,
    Fails,
    Done,
    Dropped,
    Letter,
    JobStarts,
    JobEnds,
}

const ACTS: [Act; 28] = [
    Act::Say,
    Act::Bang,
    Act::Draft,
    Act::Enter,
    Act::Compact,
    Act::Esc,
    Act::CtrlC,
    Act::CtrlD,
    Act::Up,
    Act::New,
    Act::Model,
    Act::Go,
    Act::Retry,
    Act::Edit,
    Act::Visit,
    Act::Allow,
    Act::Term,
    Act::Starts,
    Act::Heard,
    Act::Asks,
    Act::Ends,
    Act::EndsByItself,
    Act::Fails,
    Act::Done,
    Act::Dropped,
    Act::Letter,
    Act::JobStarts,
    Act::JobEnds,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Asked,
    Started,
    Heard,
    Ended,
}

#[derive(Debug)]
enum Work {
    Turn(String),
    Compaction,
    Shell(String),
    Opening,
    Switch,
    Resume,
    Move,
    Visit,
}

impl Work {
    const fn runs(&self) -> bool {
        matches!(self, Self::Turn(_) | Self::Compaction | Self::Resume)
    }

    const fn is_a_passage(&self) -> bool {
        matches!(self, Self::Opening | Self::Move | Self::Visit)
    }
}

#[derive(Debug)]
struct Out {
    work: Work,
    cancel: CancellationToken,
    stage: Stage,
    was_heard: bool,
    has_failed: bool,
    stop: Stop,
}

#[derive(Debug, Default)]
struct Job {
    runs: Option<bool>,
    news: u64,
    woken_for: u64,
    was_started: bool,
    is_named: bool,
    is_after_a_quit: bool,
}

struct World {
    rig: Rig,
    out: Option<Out>,
    typed: Vec<String>,
    heard: Vec<String>,
    cleared: Vec<String>,
    cleared_once_through: Vec<String>,
    is_a_retry: bool,
    typed_before_opening: usize,
    acted: Option<Act>,
    unheard: Vec<String>,
    has_recalled: bool,
    question: Option<oneshot::Receiver<Decision>>,
    answer: Option<Result<Decision, oneshot::error::TryRecvError>>,
    faults: Vec<String>,
    screen: String,
    letters: Vec<String>,
    letters_read: Vec<String>,
    job: Job,
    was_refused: bool,
}

impl World {
    fn new() -> Self {
        let mut rig = Rig::with_tree(two_turns(&Target::Branch(entry(12))));
        rig.chat.engines(
            ["fast", "zai"].map(Engine::named).to_vec(),
            Some("fast".to_owned()),
        );
        let mut world = Self {
            rig,
            out: None,
            typed: Vec::new(),
            heard: Vec::new(),
            cleared: Vec::new(),
            cleared_once_through: Vec::new(),
            is_a_retry: false,
            typed_before_opening: 0,
            acted: None,
            unheard: Vec::new(),
            has_recalled: false,
            question: None,
            answer: None,
            faults: Vec::new(),
            screen: String::new(),
            letters: Vec::new(),
            letters_read: Vec::new(),
            job: Job::default(),
            was_refused: false,
        };
        world.take();
        world
    }

    fn allows(&self, act: Act) -> bool {
        if self.rig.chat.ending().is_some() {
            return false;
        }
        let out = self.out.as_ref();
        let in_run = out.is_some_and(|out| out.work.runs());
        let stage = out.map(|out| out.stage);
        let stopped = out.is_some_and(|out| out.cancel.is_cancelled());
        match act {
            Act::Say
            | Act::Bang
            | Act::Draft
            | Act::Enter
            | Act::Compact
            | Act::Esc
            | Act::CtrlC
            | Act::CtrlD
            | Act::Up
            | Act::New
            | Act::Model
            | Act::Term => true,
            Act::Go | Act::Retry | Act::Edit | Act::Visit => {
                !self.rig.chat.ui.state().holds_keys()
                    && !out.is_some_and(|out| out.work.is_a_passage())
            }
            Act::Allow => self.is_asked(),
            Act::Asks => {
                in_run && !stopped && stage == Some(Stage::Heard) && self.question.is_none()
            }
            Act::Starts => in_run && stage == Some(Stage::Asked),
            Act::Heard => in_run && stage == Some(Stage::Started),
            Act::Ends => {
                in_run
                    && (stage == Some(Stage::Heard) || (stopped && stage == Some(Stage::Started)))
            }
            Act::EndsByItself => in_run && stopped && stage == Some(Stage::Heard),
            Act::Fails => {
                out.is_some_and(|out| out.work.is_a_passage() || matches!(out.work, Work::Switch))
                    || (in_run && stage != Some(Stage::Ended))
            }
            Act::Done => out.is_some() && (!in_run || stage == Some(Stage::Ended)),
            Act::Dropped => stopped,
            Act::Letter => self.letters.is_empty(),
            Act::JobStarts => in_run && stage == Some(Stage::Heard) && !self.job.was_started,
            Act::JobEnds => self.job.runs == Some(true),
        }
    }

    fn act(&mut self, act: Act) {
        self.see_the_job_s_name();
        self.acted = Some(act);
        match act {
            Act::Say => self.write("say", true),
            Act::Bang => self.write("!echo bang", true),
            Act::Draft => self.write("draft", false),
            Act::Enter => self.rig.key(Key::plain(KeyCode::Enter)),
            Act::Compact => {
                self.rig.typed("/compact");
                self.rig.key(Key::plain(KeyCode::Enter));
            }
            Act::Esc => {
                let before = self.composer();
                let is_an_edit = self.rig.draw().contains(EDITS);
                self.rig.key(Key::plain(KeyCode::Esc));
                if is_an_edit {
                    self.excuse_what_left(&before);
                }
            }
            Act::CtrlC => {
                let is_opening = self.out.as_ref().is_some_and(|out| out.work.is_a_passage());
                let before = self.composer();
                self.rig.key(Key::ctrl('c'));
                self.excuse_what_left(&before);
                // WHY: a Ctrl-C that is held is played once the passage has gone well, and clears what stands there then.
                if is_opening && self.typed_before_opening < usize::MAX {
                    let stood = self
                        .typed
                        .iter()
                        .enumerate()
                        .filter(|(at, text)| {
                            *at >= self.typed_before_opening || before.contains(text.as_str())
                        })
                        .map(|(_, text)| text.clone());
                    self.cleared_once_through.extend(stood);
                }
            }
            Act::CtrlD => {
                // WHY: a job that a turn starts while the quit already stops it cannot be named before that quit.
                let was_stopped = self.is_being_stopped();
                self.rig.key(Key::ctrl('d'));
                self.job.is_after_a_quit |=
                    !self.job.was_started && !was_stopped && self.is_being_stopped();
            }
            Act::Up => {
                self.has_recalled = true;
                self.rig.key(Key::plain(KeyCode::Up));
            }
            Act::New => {
                self.rig.typed("/new");
                self.rig.key(Key::plain(KeyCode::Enter));
            }
            Act::Model => {
                self.rig.typed("/model zai");
                self.rig.key(Key::plain(KeyCode::Enter));
            }
            Act::Go => self.in_the_tree(Key::plain(KeyCode::Enter)),
            Act::Retry => self.in_the_tree(Key::char('r')),
            Act::Edit => self.in_the_tree(Key::char('e')),
            Act::Visit => {
                self.rig.key(Key::ctrl('o'));
                self.take();
                if self.rig.chat.ui.state().holds_keys() {
                    self.rig.key(Key::plain(KeyCode::Enter));
                }
                self.close_a_view();
            }
            Act::Allow => self.rig.key(Key::char('y')),
            Act::Asks => {
                self.question = Some(ask(&mut self.rig));
                self.rig.tick(ARMING_MS);
            }
            Act::Term => self.rig.signal(Exit::Terminated),
            Act::Fails => self.fail(),
            Act::Starts | Act::Heard | Act::Ends => self.step(),
            Act::EndsByItself => {
                if let Some(out) = &mut self.out {
                    out.stage = Stage::Ended;
                    out.stop = match out.work {
                        Work::Compaction => Stop::Compacted,
                        Work::Turn(_)
                        | Work::Shell(_)
                        | Work::Opening
                        | Work::Switch
                        | Work::Resume
                        | Work::Move
                        | Work::Visit => Stop::EndTurn,
                    };
                    let stop = out.stop;
                    self.rig.core(&Event::RunEnded { stop, turns: 1 });
                }
            }
            Act::Done => self.done(),
            Act::Dropped => self.dropped(),
            Act::Letter => {
                let text = format!("letter{}.", self.letters.len() + 1);
                self.letters.push(text.clone());
                self.rig.chat.post.arrived(text);
            }
            Act::JobStarts => {
                self.job.runs = Some(true);
                self.job.was_started = true;
                self.job.is_after_a_quit &= self.is_being_stopped();
            }
            Act::JobEnds => {
                self.job.runs = Some(false);
                self.job.news = 1;
            }
        }
        self.take();
        self.hear_the_answer();
        if act == Act::Allow && !matches!(self.answer, Some(Ok(Decision::AllowOnce))) {
            self.faults.push(format!("y gave {:?}", self.answer));
        }
        self.check();
    }

    fn excuse_what_left(&mut self, before: &str) {
        let after = self.composer();
        let cleared = self
            .typed
            .iter()
            .filter(|text| before.contains(*text) && !after.contains(*text));
        self.cleared.extend(cleared.cloned());
    }

    fn composer(&mut self) -> String {
        let screen = self.rig.draw();
        let (_, composer) = parts(&screen);
        composer
            .lines()
            .filter(|row| !row.contains("· queued"))
            .collect()
    }

    fn is_being_stopped(&self) -> bool {
        self.out
            .as_ref()
            .is_some_and(|out| out.cancel.is_cancelled())
    }

    fn is_asked(&self) -> bool {
        self.out
            .as_ref()
            .is_some_and(|out| out.stage != Stage::Ended && !out.cancel.is_cancelled())
            && self.answer.is_none()
            && self.question.is_some()
    }

    fn hear_the_answer(&mut self) {
        let Some(question) = &mut self.question else {
            return;
        };
        match question.try_recv() {
            Ok(decision) => self.answer = Some(Ok(decision)),
            Err(closed @ oneshot::error::TryRecvError::Closed) if self.answer.is_none() => {
                self.answer = Some(Err(closed));
            }
            Err(_) => {}
        }
    }

    fn write(&mut self, what: &str, sends: bool) {
        let text = format!("{what}{}.", self.typed.len() + 1);
        let is_refused = self.rig.chat.ui.state().holds_keys();
        self.rig.typed(&text);
        if is_refused {
            return;
        }
        self.typed.push(text.trim_start_matches('!').to_owned());
        if sends {
            self.rig.key(Key::plain(KeyCode::Enter));
        }
    }

    fn step(&mut self) {
        let Some(out) = &mut self.out else { return };
        let (event, next) = match out.stage {
            Stage::Asked => (
                Event::RunStarted {
                    how: match out.work {
                        Work::Turn(_)
                        | Work::Shell(_)
                        | Work::Opening
                        | Work::Switch
                        | Work::Resume
                        | Work::Move
                        | Work::Visit => RunStart::Prompt,
                        Work::Compaction => RunStart::Compaction,
                    },
                    engine: engine(),
                },
                Stage::Started,
            ),
            Stage::Started if !out.cancel.is_cancelled() => {
                out.was_heard = true;
                self.was_refused = false;
                // WHY: a job's end is told where a request of a turn opens, not where the turn ends, and never to a summary.
                if !matches!(out.work, Work::Compaction) {
                    self.job.news = 0;
                    self.job.woken_for = 0;
                }
                if let Work::Turn(text) = &out.work {
                    self.heard.push(text.clone());
                    self.letters_read.push(text.clone());
                }
                (Event::TurnStarted { turn: 1 }, Stage::Heard)
            }
            Stage::Started | Stage::Heard | Stage::Ended => {
                out.stop = match (&out.work, out.cancel.is_cancelled()) {
                    (_, true) => Stop::Cancelled,
                    (Work::Compaction, false) => Stop::Compacted,
                    (
                        Work::Turn(_)
                        | Work::Shell(_)
                        | Work::Opening
                        | Work::Switch
                        | Work::Resume
                        | Work::Move
                        | Work::Visit,
                        false,
                    ) => Stop::EndTurn,
                };
                (
                    Event::RunEnded {
                        stop: out.stop,
                        turns: 1,
                    },
                    Stage::Ended,
                )
            }
        };
        out.stage = next;
        self.rig.core(&event);
    }

    fn done(&mut self) {
        let Some(out) = self.out.take() else { return };
        let cleared = std::mem::take(&mut self.cleared_once_through);
        let goes_on = self.rig.chat.ending().is_none() && !out.cancel.is_cancelled();
        if out.work.is_a_passage() && goes_on && !self.is_a_retry {
            self.cleared.extend(cleared);
        }
        if out.has_failed {
            self.rig
                .chat
                .run_done(Finish::Returned(Err(RunError::ApprovalTransport {
                    detail: "gone".into(),
                })));
            return;
        }
        // WHY: a letter that was not heard comes again, so no row says that it was not sent.
        if let Work::Turn(text) = &out.work
            && !out.was_heard
            && !self.letters.contains(text)
        {
            self.unheard.push(text.clone());
        }
        self.was_refused |= out.work.runs() && !out.was_heard;
        match out.work {
            Work::Turn(_) | Work::Compaction | Work::Resume => {
                let typed = matches!(out.work, Work::Turn(_));
                self.rig.chat.run_done(Finish::Returned(Ok(RunEnd {
                    lost: (typed && !out.was_heard).then_some(Lost::Message),
                    ..run_end(out.stop)
                })));
            }
            Work::Switch => {
                let end = if out.cancel.is_cancelled() {
                    Connected::Stopped
                } else {
                    super::model_switch::moved()
                };
                self.rig.chat.connected(Finish::Returned(end));
            }
            // WHY: a job belongs to the session that started it.
            Work::Opening => {
                self.job.runs = None;
                self.job.news = 0;
                self.rig.chat.made(Ok((session(2), Replay::default())));
            }
            Work::Visit => {
                self.job.runs = None;
                self.job.news = 0;
                self.rig
                    .chat
                    .opened(Ok((session(3), Replay::default(), Held::Empty)));
            }
            Work::Move => {
                self.rig.core(&Event::Branched {
                    head: head("b1"),
                    at: entry(9),
                    entry: entry(15),
                    price: no_floor(),
                });
                self.rig.chat.move_done(Ok(()));
            }
            Work::Shell(command) => {
                let ended = if out.cancel.is_cancelled() {
                    CommandEnd::Cancelled
                } else {
                    CommandEnd::Exited { code: 0 }
                };
                self.rig
                    .chat
                    .shell_done(Finish::Returned(Ok(CommandOutcome {
                        entry: CommandEntry {
                            command,
                            ended,
                            output: String::new(),
                        },
                        stopped_background: false,
                    })));
            }
        }
    }

    fn fail(&mut self) {
        self.cleared_once_through.clear();
        self.was_refused = true;
        let Some(out) = &mut self.out else { return };
        let refusal = tongs_core::events::Refusal::of(&"connect: the engine went away");
        if matches!(out.work, Work::Opening) {
            self.out = None;
            self.rig.chat.made(Err(refusal));
            return;
        }
        if matches!(out.work, Work::Visit) {
            self.out = None;
            self.rig.chat.opened(Err(SessionError::Locked {
                session: session(3),
                holder: None,
            }));
            return;
        }
        if matches!(out.work, Work::Move) {
            self.out = None;
            self.rig.chat.move_done(Err(SessionError::HeadExists {
                head: head("b1"),
                at: entry(12),
            }));
            return;
        }
        if matches!(out.work, Work::Switch) {
            self.out = None;
            self.rig
                .chat
                .connected(Finish::Returned(Connected::Failed(refusal)));
            return;
        }
        if let Work::Turn(text) = &out.work
            && !out.was_heard
        {
            self.heard.push(text.clone());
        }
        out.has_failed = true;
        if out.stage == Stage::Asked {
            self.done();
        } else {
            out.stage = Stage::Ended;
            self.rig.core(&Event::RunFailed { refusal });
        }
    }

    fn dropped(&mut self) {
        self.was_refused = true;
        let Some(out) = self.out.take() else { return };
        // WHY: a dropped run says so itself, and its message may or may not be in the session.
        if let Work::Turn(text) = &out.work
            && !out.was_heard
            && !out.has_failed
        {
            self.heard.push(text.clone());
        }
        match out.work {
            Work::Turn(_) | Work::Compaction | Work::Resume => {
                self.rig.chat.run_done(Finish::Dropped);
            }
            Work::Shell(_) => self.rig.chat.shell_done(Finish::Dropped),
            Work::Switch => self.rig.chat.connected(Finish::Dropped),
            Work::Move => self.rig.chat.move_dropped(),
            Work::Opening | Work::Visit => {}
        }
    }

    fn in_the_tree(&mut self, key: Key) {
        self.rig.key(Key::ctrl('t'));
        if self.rig.chat.ui.state().tree_open() {
            self.rig.key(Key::plain(KeyCode::Up));
            self.rig.key(key);
        }
        self.close_a_view();
    }

    fn close_a_view(&mut self) {
        for _ in 0..3 {
            if self.rig.chat.ui.state().holds_keys() {
                self.rig.key(Key::plain(KeyCode::Esc));
            }
        }
    }

    fn asked(&mut self) -> Vec<Action> {
        let mut asked = Vec::new();
        loop {
            let (answered, rest): (Vec<_>, Vec<_>) =
                self.rig.chat.actions().into_iter().partition(|action| {
                    matches!(action, Action::Refresh { .. } | Action::List { .. })
                });
            asked.extend(rest);
            if answered.is_empty() {
                return asked;
            }
            for action in answered {
                if matches!(action, Action::List { .. }) {
                    self.rig.chat.listed(Ok(listing_of(&[3])));
                } else {
                    self.rig.chat.refreshed(Ok(Refreshed {
                        shown: two_turns(&Target::Branch(entry(12))),
                        tip: Some(entry(20)),
                        ..Refreshed::default()
                    }));
                }
            }
        }
    }

    fn take(&mut self) {
        self.take_what_is_asked();
        // WHY: the runtime asks these after each thing that it told the chat.
        if self.rig.chat.ending().is_none() {
            self.rig.chat.letter_due();
            self.take_what_is_asked();
            let jobs = self
                .job
                .runs
                .map(|runs| super::jobs::view(3, "serve", (!runs).then_some(JobEnd::Stopped), 7));
            self.rig.chat.jobs_now(jobs.into_iter().collect());
            self.rig.chat.job_ended(self.job.news);
            self.take_what_is_asked();
        }
    }

    fn take_what_is_asked(&mut self) {
        for action in self.asked() {
            self.is_a_retry = self.acted == Some(Act::Retry);
            let (work, cancel) = if let Action::Prompt { text, cancel } = action {
                (Work::Turn(text), cancel)
            } else if let Action::Compact { cancel, .. } = action {
                (Work::Compaction, cancel)
            } else if let Action::Shell { command, cancel } = action {
                self.heard.push(command.clone());
                (Work::Shell(command), cancel)
            } else if let Action::Connect { cancel, .. } = action {
                (Work::Switch, cancel)
            } else if let Action::Resume { cancel, woken } = action {
                if woken {
                    self.job.woken_for = self.job.news;
                }
                (Work::Resume, cancel)
            } else if let Action::Branch { leave, .. } | Action::Switch { leave, .. } = action {
                // WHY: an edit that waits for its branch holds no keys: what is typed then is the running screen's.
                self.typed_before_opening = if matches!(self.acted, Some(Act::Go | Act::Retry)) {
                    self.typed.len()
                } else {
                    usize::MAX
                };
                (Work::Move, leave)
            } else if matches!(action, Action::New | Action::Open { .. }) {
                self.typed_before_opening = self.typed.len();
                self.names_the_job("a move to another session");
                let work = if matches!(action, Action::New) {
                    Work::Opening
                } else {
                    Work::Visit
                };
                (work, CancellationToken::new())
            } else {
                continue;
            };
            if let Some(out) = &self.out {
                self.faults
                    .push(format!("two at once: {work:?} beside {:?}", out.work));
            }
            self.out = Some(Out {
                work,
                cancel,
                stage: Stage::Asked,
                was_heard: false,
                has_failed: false,
                stop: Stop::EndTurn,
            });
        }
    }

    fn see_the_job_s_name(&mut self) {
        // WHY: seen before the next act, so a move or a quit that names the job and goes at once is found.
        if self.job.runs == Some(true) && !self.job.is_named {
            self.job.is_named = self.rig.draw().contains("(jobs_running)");
        }
    }

    fn names_the_job(&mut self, what: &str) {
        if self.job.runs == Some(true) && !self.job.is_named {
            self.faults
                .push(format!("{what} says nothing of a job that runs"));
        }
    }

    fn see_that_no_change_waits_undrawn(&mut self) {
        let chat = &mut self.rig.chat;
        if chat.pacer.wait(chat.local(chat.last), None).is_none() && !chat.ui.render().is_empty() {
            self.faults
                .push("the screen changed and no frame is due".to_owned());
        }
    }

    fn check(&mut self) {
        self.see_that_no_change_waits_undrawn();
        if self.rig.chat.ending().is_some() {
            if self.rig.chat.ending() == Some(Exit::Ok) && !self.job.is_after_a_quit {
                self.names_the_job("a quit");
            }
            if let Some(out) = &self.out
                && !matches!(out.work, Work::Opening | Work::Visit)
            {
                self.faults
                    .push(format!("the chat ended with work out: {:?}", out.work));
            }
            return;
        }
        let turn = self.rig.chat.facts().turn;
        let wanted = match &self.out {
            None => Turn::Idle,
            Some(out) if out.work.is_a_passage() => Turn::Idle,
            Some(out) if out.cancel.is_cancelled() => Turn::Cancelling,
            Some(_) => Turn::Running,
        };
        if turn != wanted {
            self.faults.push(format!(
                "the chat takes itself for {turn:?}, not {wanted:?}"
            ));
        }
        let may_ask = self.question.is_some()
            && self.answer.is_none()
            && self
                .out
                .as_ref()
                .is_some_and(|out| out.stage != Stage::Ended);
        let asks = self.rig.chat.ui.state().attention() == tongs_tui::title::Attention::Asking;
        if asks && !may_ask {
            self.faults
                .push("a card stands and nothing asks".to_owned());
        }
        let runs = self.rig.chat.ui.state().is_running();
        let works = self
            .out
            .as_ref()
            .is_some_and(|out| out.stage != Stage::Ended && !out.work.is_a_passage());
        if works && !runs {
            self.faults
                .push("the screen is idle while work is out".to_owned());
        }
        if self.out.is_none() && runs {
            self.faults
                .push("the screen shows work and none is out".to_owned());
        }
    }

    fn may_be_recalled(&self, text: &str) -> bool {
        let was_sent = !text.starts_with("draft")
            || self
                .heard
                .iter()
                .chain(&self.unheard)
                .any(|sent| sent.contains(text));
        self.has_recalled && was_sent
    }

    fn finish_work(&mut self) {
        for _ in 0..40 {
            self.hear_the_answer();
            if self.is_asked()
                && self
                    .out
                    .as_ref()
                    .is_some_and(|out| !out.cancel.is_cancelled() && out.stage != Stage::Ended)
            {
                self.rig.key(Key::plain(KeyCode::Esc));
                self.hear_the_answer();
                if self.answer.is_none() {
                    self.faults
                        .push("Esc does not answer the question".to_owned());
                    return;
                }
            }
            match &self.out {
                None => return,
                Some(out) if !out.work.runs() || out.stage == Stage::Ended => {
                    self.done();
                }
                Some(_) => self.step(),
            }
            self.take();
            self.check();
        }
        self.faults.push("the work never ends".to_owned());
    }

    fn stop_by_esc(&mut self) {
        let Some(token) = self.out.as_ref().map(|out| out.cancel.clone()) else {
            return;
        };
        if self
            .out
            .as_ref()
            .is_some_and(|out| out.stage == Stage::Ended || out.work.is_a_passage())
        {
            return;
        }
        for _ in 0..4 {
            self.rig.key(Key::plain(KeyCode::Esc));
        }
        if !token.is_cancelled() {
            self.faults.push("Esc does not stop the work".to_owned());
        }
    }

    fn close(&mut self) {
        self.finish_work();
        for _ in 0..6 {
            if self.rig.chat.ending().is_some() {
                break;
            }
            self.rig.key(Key::plain(KeyCode::Enter));
            self.take();
            self.check();
            self.finish_work();
        }
        self.hear_the_answer();
        if self.question.is_some() && self.answer.is_none() {
            self.faults
                .push("a question is left without an answer".to_owned());
        }
        // WHY: both wait for the person's text, a letter for a run that gets through too, and one piece of news wakes once.
        let is_free = self.rig.chat.ending().is_none()
            && self.rig.chat.ui.state().takes_letters()
            && self.rig.chat.ui.state().untouched();
        if is_free && self.job.news > self.job.woken_for {
            self.faults
                .push("a job's end wakes nobody in a free chat".to_owned());
        }
        for text in &self.letters {
            if is_free && !self.was_refused && !self.letters_read.contains(text) {
                self.faults
                    .push(format!("{text} waits though the chat is free"));
            }
            let times = self
                .letters_read
                .iter()
                .filter(|heard| heard.contains(text.as_str()))
                .count();
            if times == 0 && !self.rig.chat.post.is_unread() {
                self.faults.push(format!("{text} is lost without a word"));
            }
            if times > 1 {
                self.faults.push(format!("{text} was sent {times} times"));
            }
        }
        let lives = self.rig.chat.ending().is_none();
        if !lives {
            let last = self.rig.chat.finish();
            self.rig.screen.feed(&last);
        }
        let screen = self.rig.draw();
        self.screen.clone_from(&screen);
        let (rows, composer) = parts(&screen);
        let mut told = rows.matches("not_sent").count() + rows.matches("(busy)").count();
        if !lives && !composer.contains("›  ") && composer.contains("› ") {
            if rows.contains("the text below was not sent") {
                told = told.saturating_sub(1);
            } else if self
                .typed
                .iter()
                .any(|text| composer.contains(text) && !self.may_be_recalled(text))
            {
                self.faults
                    .push("the chat ends and does not say that a text was not sent".to_owned());
            }
        }
        let covered: Vec<&String> = self.unheard.iter().take(told).collect();
        told -= covered.len();
        let mut excused = String::new();
        for text in &self.typed {
            let times = self
                .heard
                .iter()
                .filter(|heard| heard.contains(text.as_str()))
                .count();
            if times > 1 && !self.has_recalled {
                self.faults.push(format!("{text} was sent {times} times"));
            }
            let is_covered = covered.iter().any(|request| request.contains(text));
            if times == 0
                && !is_covered
                && !self.has_recalled
                && !self.cleared.contains(text)
                && !composer.contains(text)
            {
                let in_one_line = !excused.is_empty()
                    && rows.replace('!', "").contains(&format!("{excused}{text}"));
                if in_one_line || told > 0 {
                    told -= usize::from(!in_one_line);
                    excused.clone_from(text);
                } else {
                    self.faults.push(format!("{text} is lost without a word"));
                }
            }
        }
        if lives {
            self.see_the_job_s_name();
            self.rig.key(Key::ctrl('c'));
            self.rig.key(Key::ctrl('d'));
            self.take();
            if self.job.runs == Some(true) {
                if self.rig.chat.ending().is_some() {
                    self.names_the_job("a quit");
                }
                self.rig.key(Key::ctrl('d'));
                self.take();
            }
            if self.rig.chat.ending().is_none() {
                self.faults.push("an idle chat does not quit".to_owned());
            }
        }
    }
}

const EDITS: &str = "\nediting turn ";

fn parts(screen: &str) -> (&str, &str) {
    let Some(at) = screen.rfind("\n──").max(screen.rfind(EDITS)) else {
        return (screen, "");
    };
    let (rows, rest) = screen.split_at(at + 1);
    (
        rows,
        rest.split_once('\n').map_or("", |(_, composer)| composer),
    )
}

fn played(order: &[Act]) -> World {
    let mut world = World::new();
    for (at, act) in order.iter().enumerate() {
        if at + 1 == order.len() {
            // WHY: a frame still due would hide a change that leaves none; the acts before were the last of a shorter order.
            world.rig.draw_unread();
        }
        world.act(*act);
    }
    world
}

#[derive(Clone, Copy, Debug)]
struct Acts {
    any: usize,
    often_in_a_fault: usize,
    besides: &'static [Act],
}

type Found = BTreeMap<String, (usize, Vec<Act>)>;

impl Act {
    const fn is_a_person_s(self) -> bool {
        matches!(
            self,
            Self::Say
                | Self::Bang
                | Self::Draft
                | Self::Enter
                | Self::Compact
                | Self::Esc
                | Self::CtrlC
                | Self::CtrlD
                | Self::Up
                | Self::New
                | Self::Model
                | Self::Go
                | Self::Retry
                | Self::Edit
                | Self::Visit
                | Self::Allow
                | Self::Term
        )
    }

    const fn is_often_in_a_fault(self) -> bool {
        matches!(
            self,
            Self::Say | Self::Bang | Self::Esc | Self::CtrlC | Self::CtrlD | Self::New | Self::Term
        )
    }
}

fn longer(order: &[Act], acts: Acts, world: &World) -> Vec<Vec<Act>> {
    let typed = order.iter().filter(|act| act.is_a_person_s()).count();
    let are_often = order
        .iter()
        .all(|act| !act.is_a_person_s() || act.is_often_in_a_fault());
    let may = |act: Act| {
        if matches!(act, Act::Letter | Act::JobStarts | Act::JobEnds) {
            return acts.besides.contains(&act);
        }
        !act.is_a_person_s()
            || typed < acts.any
            || (typed < acts.often_in_a_fault && are_often && act.is_often_in_a_fault())
    };
    ACTS.into_iter()
        .filter(|act| may(*act) && world.allows(*act))
        .map(|act| order.iter().copied().chain([act]).collect())
        .collect()
}

fn judged(order: &[Act], acts: Acts, found: &mut Found) -> Vec<Vec<Act>> {
    let mut world = played(order);
    let next = longer(order, acts, &world);
    if world.out.is_some() {
        let mut stopped = played(order);
        stopped.stop_by_esc();
        world.faults.append(&mut stopped.faults);
    }
    world.close();
    let kinds: std::collections::BTreeSet<String> = world
        .faults
        .iter()
        .map(|fault| fault.chars().filter(|c| !c.is_ascii_digit()).collect())
        .collect();
    for kind in kinds {
        let entry = found.entry(kind).or_insert_with(|| (0, order.to_vec()));
        entry.0 += 1;
        if order.len() < entry.1.len() {
            entry.1 = order.to_vec();
        }
    }
    next
}

struct Judging<'a> {
    order: &'a [Act],
    out: &'a std::sync::atomic::AtomicUsize,
}

impl Drop for Judging<'_> {
    fn drop(&mut self) {
        self.out.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        if std::thread::panicking() {
            println!("the chat panics: {:?}", self.order);
        }
    }
}

fn explore(acts: Acts) -> (usize, Found) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let orders = std::sync::Mutex::new(vec![Vec::new()]);
    // WHY: counted under the lock of the orders, and taken off by a drop, so a panic ends the test and does not hang it.
    let out = AtomicUsize::new(0);
    let total = std::sync::Mutex::new((0_usize, Found::new()));
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let (mut count, mut found) = (0, Found::new());
                loop {
                    let order = {
                        let mut held = orders.lock().unwrap();
                        let order = held.pop();
                        if order.is_some() {
                            out.fetch_add(1, Ordering::SeqCst);
                        } else if out.load(Ordering::SeqCst) == 0 {
                            break;
                        }
                        order
                    };
                    let Some(order) = order else {
                        std::thread::yield_now();
                        continue;
                    };
                    let judging = Judging {
                        order: &order,
                        out: &out,
                    };
                    let next = judged(&order, acts, &mut found);
                    count += 1;
                    orders.lock().unwrap().extend(next);
                    drop(judging);
                }
                let mut all = total.lock().unwrap();
                all.0 += count;
                for (kind, (times, order)) in found {
                    let entry = all.1.entry(kind).or_insert_with(|| (0, order.clone()));
                    entry.0 += times;
                    if order.len() < entry.1.len() {
                        entry.1 = order;
                    }
                }
            });
        }
    });
    total.into_inner().unwrap()
}

fn report(acts: Acts) {
    let (count, found) = explore(acts);
    let mut text = format!(
        "{count} orders of up to {} acts of a person, {} where faults were found",
        acts.any, acts.often_in_a_fault
    );
    for (kind, (times, order)) in &found {
        let mut world = played(order);
        world.close();
        write!(
            text,
            "\n{times} x {kind}: {order:?}\n{}",
            world.screen.trim_end()
        )
        .unwrap();
    }
    assert!(found.is_empty(), "{text}");
    println!("{text}");
}

#[test]
fn every_short_order_of_acts_and_of_the_runtime_s_answers_keeps_the_promises() {
    report(Acts {
        any: 2,
        often_in_a_fault: 3,
        besides: &[],
    });
}

#[expect(
    clippy::disallowed_methods,
    reason = "R18: the one place this test reads the environment"
)]
#[test]
#[ignore = "hundreds of thousands of orders: run it on a release candidate"]
fn every_longer_order_keeps_them_too() {
    let acts = std::env::var("TONGS_ORDERS").map_or(3, |acts| acts.parse().unwrap());
    report(Acts {
        any: acts,
        often_in_a_fault: acts,
        besides: &[],
    });
}

const JOBS: &[Act] = &[Act::JobStarts, Act::JobEnds];

#[test]
fn a_letter_in_every_short_order_is_read_once_or_said_to_be_unread() {
    report(Acts {
        any: 1,
        often_in_a_fault: 1,
        besides: &[Act::Letter],
    });
}

#[test]
fn a_job_in_every_short_order_is_told_before_a_quit_ends_it() {
    report(Acts {
        any: 1,
        often_in_a_fault: 2,
        besides: JOBS,
    });
}

#[test]
#[ignore = "hundreds of thousands of orders: run it on a release candidate"]
fn a_letter_in_every_longer_order_is_read_once_too() {
    report(Acts {
        any: 2,
        often_in_a_fault: 2,
        besides: &[Act::Letter],
    });
}

#[test]
#[ignore = "hundreds of thousands of orders: run it on a release candidate"]
fn a_job_in_every_longer_order_is_told_too() {
    report(Acts {
        any: 2,
        often_in_a_fault: 2,
        besides: JOBS,
    });
}
