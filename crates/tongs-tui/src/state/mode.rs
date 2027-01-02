use std::mem;

use super::Reuse;
use crate::approval::{Approval, CardView, Response};
use crate::cards::MoveRead;
use crate::event::{Mono, NodeId, Price, Stop, Tokens, ToolFilter, WaitKind};
use crate::gleed::Eyes;
use crate::inspect::{InspectLog, InspectStep, InspectView};
use crate::jobs::JobsView;
use crate::meter::estimated_tokens;
use crate::msg::{Effect, Key, KeyCode};
use crate::sessions::SessionsModel;
use crate::speed::Figures;
use crate::status::{COOL_TICKS, Motion, Pulse, Said, TICK_MS};
use crate::stream::Stream;
use crate::style::Palette;
use crate::todo::{DoingMark, DoingRow, Liveness, RunTodo};
use crate::tree::TreeModel;

#[derive(Debug)]
pub(crate) enum Mode {
    Idle { compose: Compose, overlay: Overlay },
    Running(Box<Run>),
}

impl Default for Mode {
    fn default() -> Mode {
        Mode::idle(Overlay::Closed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum After {
    Nothing,
    Cooling { said: Option<Said>, since: Mono },
    Done { took: Said },
}

impl After {
    fn ended(took_ms: u64, speed: Figures, now: Mono, motion: Motion) -> After {
        let said = Said::of(took_ms, speed);
        match motion {
            Motion::Full => After::Cooling { said, since: now },
            Motion::Reduced => After::settled(said),
        }
    }

    const fn settled(said: Option<Said>) -> After {
        match said {
            Some(took) => After::Done { took },
            None => After::Nothing,
        }
    }

    fn tick(self, now: Mono) -> After {
        match self {
            After::Cooling { since, .. } if now.since(since) / TICK_MS >= COOL_TICKS => {
                self.cooled_through()
            }
            kept @ (After::Nothing | After::Cooling { .. } | After::Done { .. }) => kept,
        }
    }

    const fn cooled_through(self) -> After {
        match self {
            After::Cooling { said, .. } => After::settled(said),
            kept @ (After::Nothing | After::Done { .. }) => kept,
        }
    }

    pub(crate) const fn is_cooling(self) -> bool {
        match self {
            After::Cooling { .. } => true,
            After::Nothing | After::Done { .. } => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Compose {
    Message { after: After },
    Branch(Editing),
}

impl Compose {
    pub(crate) const fn message() -> Compose {
        Compose::Message {
            after: After::Nothing,
        }
    }

    const fn after_shell_line(self) -> Compose {
        match self {
            Compose::Message { after: _ } | Compose::Branch(_) => Compose::message(),
        }
    }

    const fn beneath(self) -> Beneath {
        match self {
            Compose::Message { after: _ } => Beneath::Message,
            Compose::Branch(editing) => Beneath::Branch(editing),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Beneath {
    Message,
    Branch(Editing),
}

impl Beneath {
    const fn compose(self) -> Compose {
        match self {
            Beneath::Message => Compose::message(),
            Beneath::Branch(editing) => Compose::Branch(editing),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum EditFate {
    Untouched,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Editing {
    pub(crate) node: NodeId,
    pub(crate) from_turn: u32,
    pub(crate) shares: Option<Tokens>,
    pub(crate) price: Price,
}

impl Editing {
    fn selected(tree: &TreeModel) -> Option<(Editing, String)> {
        let node = tree.selected_node()?;
        let prompt = node.prompt.clone()?;
        let parent = tree.parent_of(node);
        let editing = Editing {
            node: node.id,
            from_turn: parent.map_or(0, |parent| parent.turn),
            shares: parent.map_or(Some(Tokens(0)), |parent| parent.tokens),
            price: parent.map_or(
                Price {
                    reread: Some(Tokens(0)),
                    kept: None,
                    seconds: None,
                },
                |parent| parent.price,
            ),
        };
        Some((editing, prompt))
    }
}

#[derive(Debug)]
pub(crate) enum Overlay {
    Closed,
    Tree,
    Sessions(SessionsModel),
    Inspect(InspectView),
    Jobs(JobsView),
}

enum Browsed {
    Composer,
    Effects(Vec<Effect>),
    Edit,
}

impl Overlay {
    fn key(self, tree: &mut TreeModel, inspect: &InspectLog, key: Key) -> (Overlay, Browsed) {
        let plain = !key.mods.ctrl && !key.mods.alt;
        let ctrl = key.mods.ctrl && !key.mods.alt;
        match self {
            Overlay::Closed => (Overlay::Closed, Browsed::Composer),
            Overlay::Inspect(mut view) => match view.key(inspect, key) {
                InspectStep::Stay => (Overlay::Inspect(view), Browsed::Effects(Vec::new())),
                InspectStep::Close => (Overlay::Closed, Browsed::Effects(Vec::new())),
            },
            Overlay::Tree => tree_overlay_key(tree, key, plain, ctrl),
            Overlay::Sessions(list) => sessions_overlay_key(list, key, plain, ctrl),
            Overlay::Jobs(view) => (Overlay::Jobs(view), Browsed::Effects(Vec::new())),
        }
    }
}

fn tree_overlay_key(tree: &mut TreeModel, key: Key, plain: bool, ctrl: bool) -> (Overlay, Browsed) {
    if tree.is_filtering() {
        let force_close = ctrl && matches!(key.code, KeyCode::Char('c' | 't' | 'o'));
        if force_close {
            tree.clear_filter();
            return (Overlay::Closed, Browsed::Effects(Vec::new()));
        }
        match key.code {
            KeyCode::Esc => tree.clear_filter(),
            KeyCode::Up => tree.move_selection(false),
            KeyCode::Down => tree.move_selection(true),
            KeyCode::Char('p') if ctrl => tree.move_selection(false),
            KeyCode::Char('n') if ctrl => tree.move_selection(true),
            KeyCode::Backspace => tree.filter_pop(),
            KeyCode::Enter => {
                let effects = tree
                    .selected_id()
                    .map(|node| Effect::SwitchTo { node })
                    .into_iter()
                    .collect();
                tree.clear_filter();
                return (Overlay::Closed, Browsed::Effects(effects));
            }
            KeyCode::Char(c) if plain => tree.filter_push(c),
            KeyCode::Char(_)
            | KeyCode::Tab
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => {}
        }
        return (Overlay::Tree, Browsed::Effects(Vec::new()));
    }
    let close = matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
        || (ctrl && matches!(key.code, KeyCode::Char('c' | 't' | 'o')));
    if close {
        return (Overlay::Closed, Browsed::Effects(Vec::new()));
    }
    let up = matches!(key.code, KeyCode::Up | KeyCode::Char('k'));
    let down = matches!(key.code, KeyCode::Down | KeyCode::Char('j'));
    if up || down {
        tree.move_selection(down);
        return (Overlay::Tree, Browsed::Effects(Vec::new()));
    }
    if plain && key.code == KeyCode::Char('/') {
        tree.start_filter();
        return (Overlay::Tree, Browsed::Effects(Vec::new()));
    }
    if key.code == KeyCode::Enter {
        let effects = tree
            .selected_id()
            .map(|node| Effect::SwitchTo { node })
            .into_iter()
            .collect();
        return (Overlay::Closed, Browsed::Effects(effects));
    }
    if key.code == KeyCode::Char('e') {
        return (Overlay::Tree, Browsed::Edit);
    }
    (Overlay::Tree, Browsed::Effects(Vec::new()))
}

fn sessions_overlay_key(
    mut list: SessionsModel,
    key: Key,
    plain: bool,
    ctrl: bool,
) -> (Overlay, Browsed) {
    if list.is_filtering() {
        let force_close = ctrl && matches!(key.code, KeyCode::Char('c' | 't' | 'o'));
        if force_close {
            return (Overlay::Closed, Browsed::Effects(Vec::new()));
        }
        match key.code {
            KeyCode::Esc => list.clear_filter(),
            KeyCode::Up => list.move_selection(false),
            KeyCode::Down => list.move_selection(true),
            KeyCode::Char('p') if ctrl => list.move_selection(false),
            KeyCode::Char('n') if ctrl => list.move_selection(true),
            KeyCode::Backspace => list.filter_pop(),
            KeyCode::Enter => {
                let effects = list
                    .selected_id()
                    .map(|session| Effect::Resume { session })
                    .into_iter()
                    .collect();
                return (Overlay::Closed, Browsed::Effects(effects));
            }
            KeyCode::Char(c) if plain => list.filter_push(c),
            KeyCode::Char(_)
            | KeyCode::Tab
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => {}
        }
        return (Overlay::Sessions(list), Browsed::Effects(Vec::new()));
    }
    let close = matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
        || (ctrl && matches!(key.code, KeyCode::Char('c' | 't' | 'o')));
    if close {
        return (Overlay::Closed, Browsed::Effects(Vec::new()));
    }
    let up = matches!(key.code, KeyCode::Up | KeyCode::Char('k'));
    let down = matches!(key.code, KeyCode::Down | KeyCode::Char('j'));
    if up || down {
        list.move_selection(down);
        return (Overlay::Sessions(list), Browsed::Effects(Vec::new()));
    }
    if plain && key.code == KeyCode::Char('/') {
        list.start_filter();
        return (Overlay::Sessions(list), Browsed::Effects(Vec::new()));
    }
    if key.code == KeyCode::Enter {
        let effects = list
            .selected_id()
            .map(|session| Effect::Resume { session })
            .into_iter()
            .collect();
        return (Overlay::Closed, Browsed::Effects(effects));
    }
    (Overlay::Sessions(list), Browsed::Effects(Vec::new()))
}

#[derive(Debug)]
pub(crate) enum Keyed {
    Composer,
    Effects(Vec<Effect>),
    Edit { prompt: String },
}

#[derive(Debug)]
pub(crate) struct Run {
    pub(crate) since: Mono,
    pub(crate) activity: Activity,
    pub(crate) reasoning: Option<Reasoning>,
    pub(crate) tools: Vec<RunningTool>,
    pub(crate) queued: Vec<QueuedAt>,
    pub(crate) usage: Option<Reuse>,
    pub(crate) requests: u32,
    pub(crate) speed: Figures,
    pub(crate) read: Option<MoveRead>,
    pub(crate) answer: String,
    pub(crate) source: Source,
    pub(crate) work: Work,
    pub(crate) upkeep: bool,
    pub(crate) todo: RunTodo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    Model,
    Shell { command: String },
    Switch { engine: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Queued {
    Message(String),
    Skill { prompt: String, typed: String },
    Shell(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueuedAt {
    pub(crate) line: Queued,
    pub(crate) since: Mono,
}

impl Queued {
    pub(crate) fn typed(&self) -> String {
        match self {
            Queued::Message(text) => text.clone(),
            Queued::Skill { typed, .. } => typed.clone(),
            Queued::Shell(command) => format!("!{command}"),
        }
    }
}

impl Run {
    pub(crate) fn new(now: Mono, overlay: Overlay, source: Source) -> Run {
        Run {
            since: now,
            activity: Activity::Free {
                stage: Stage::Working,
                overlay,
            },
            reasoning: None,
            tools: Vec::new(),
            queued: Vec::new(),
            usage: None,
            requests: 0,
            speed: Figures::NONE,
            read: None,
            answer: String::new(),
            source,
            work: Work::Model,
            upkeep: false,
            todo: RunTodo::Entering,
        }
    }

    pub(crate) fn shell(now: Mono, overlay: Overlay, command: String) -> Run {
        Run {
            work: Work::Shell { command },
            ..Run::new(
                now,
                overlay,
                Source::Live {
                    echo: Echo::Settled,
                },
            )
        }
    }

    pub(crate) fn switching(now: Mono, overlay: Overlay, engine: String) -> Run {
        Run {
            work: Work::Switch { engine },
            ..Run::new(
                now,
                overlay,
                Source::Live {
                    echo: Echo::Settled,
                },
            )
        }
    }

    pub(crate) const fn is_live(&self) -> bool {
        matches!(self.source, Source::Live { .. })
    }

    pub(crate) fn rearm(&mut self, now: Mono) {
        match &mut self.activity {
            Activity::Deciding { card, .. } => card.rearm(now),
            Activity::Free { .. } => {}
        }
    }

    pub(crate) const fn card(&self) -> Option<(&Approval, CardView)> {
        match &self.activity {
            Activity::Deciding { card, view } => Some((card, *view)),
            Activity::Free { .. } => None,
        }
    }

    pub(crate) const fn pulse(&self) -> Pulse {
        match &self.activity {
            Activity::Deciding { .. } => Pulse::Held,
            Activity::Free { .. } => Pulse::Breathing,
        }
    }

    pub(crate) fn interrupt(&mut self) {
        self.activity = mem::take(&mut self.activity).interrupt();
    }

    pub(crate) fn ember(&self, tail: &Stream, doing: DoingRow) -> Ember {
        if !self.tools.is_empty() || matches!(self.work, Work::Shell { .. } | Work::Switch { .. }) {
            Ember::Tool
        } else if self.reasoning.is_some() {
            Ember::Thought
        } else if tail.has_shown() {
            Ember::Tail
        } else {
            match doing {
                DoingRow::Drawn => Ember::Todo,
                DoingRow::NotDrawn => Ember::Status,
            }
        }
    }

    pub(crate) fn doing_mark(&self, tail: &Stream, doing: DoingRow) -> DoingMark {
        match (&self.activity, self.ember(tail, doing)) {
            (
                Activity::Free {
                    stage: Stage::Working,
                    ..
                },
                Ember::Todo,
            ) => DoingMark::Ember,
            (
                Activity::Free {
                    stage: Stage::Working | Stage::Waiting { .. } | Stage::Stopping,
                    ..
                }
                | Activity::Deciding { .. },
                Ember::Tool | Ember::Thought | Ember::Tail | Ember::Todo | Ember::Status,
            ) => DoingMark::Still,
        }
    }

    pub(crate) const fn todo_live(&self) -> Liveness {
        match (self.todo, self.source) {
            (RunTodo::Touched { .. }, Source::Live { .. }) => Liveness::Live,
            (
                RunTodo::Entering | RunTodo::Untouched,
                Source::Live { .. } | Source::Restored { .. },
            )
            | (RunTodo::Touched { .. }, Source::Restored { .. }) => Liveness::Resting,
        }
    }

    pub(crate) fn eyes(&self, tail: &Stream, doing: DoingRow) -> Eyes {
        match &self.activity {
            Activity::Deciding { .. } => Eyes::Waiting,
            Activity::Free {
                stage: Stage::Stopping,
                ..
            } => Eyes::Failed,
            Activity::Free {
                stage: Stage::Waiting { .. },
                ..
            } => Eyes::Working,
            Activity::Free {
                stage: Stage::Working,
                ..
            } => match self.ember(tail, doing) {
                Ember::Status => Eyes::Working,
                Ember::Tool | Ember::Thought | Ember::Tail | Ember::Todo => Eyes::Idle,
            },
        }
    }

    pub(crate) fn tick(&mut self, now: Mono) {
        match &mut self.activity {
            Activity::Deciding { card, .. } => card.tick(now),
            Activity::Free { .. } => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ember {
    Tool,
    Thought,
    Tail,
    Todo,
    Status,
}

#[derive(Debug)]
pub(crate) struct Reasoning {
    pub(crate) since: Mono,
    pub(crate) current: String,
    pub(crate) done: usize,
    pub(crate) last_done: String,
    pub(crate) first_done: String,
    full: String,
    dropped: usize,
    bytes: usize,
}

const REASONING_LINE_CAP: usize = 4096;
const REASONING_FULL_CAP: usize = 16 * 1024;
const REASONING_SNAP: usize = 1024;

impl Reasoning {
    fn new(since: Mono) -> Reasoning {
        Reasoning {
            since,
            current: String::new(),
            done: 0,
            last_done: String::new(),
            first_done: String::new(),
            full: String::new(),
            dropped: 0,
            bytes: 0,
        }
    }

    fn push(&mut self, text: &str) {
        self.bytes = self.bytes.saturating_add(text.len());
        self.full.push_str(text);
        if self.full.len() > REASONING_FULL_CAP {
            let mut cut = self.full.len() - REASONING_FULL_CAP;
            while cut < self.full.len() && !self.full.is_char_boundary(cut) {
                cut += 1;
            }
            if let Some(newline) = self
                .full
                .get(cut..)
                .and_then(|rest| rest.find('\n'))
                .filter(|&at| at < REASONING_SNAP)
            {
                cut += newline + 1;
            }
            self.dropped += self
                .full
                .get(..cut)
                .map_or(0, |gone| gone.matches('\n').count());
            self.full.drain(..cut);
        }
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                if self.current.trim().is_empty() {
                    self.current.clear();
                } else {
                    self.done += 1;
                    self.last_done = mem::take(&mut self.current);
                    if self.first_done.trim().is_empty() {
                        self.first_done = self.last_done.clone();
                    }
                }
            }
            self.current.push_str(part);
        }
        if self.current.len() > REASONING_LINE_CAP {
            let mut cut = self.current.len() - REASONING_LINE_CAP;
            while !self.current.is_char_boundary(cut) {
                cut += 1;
            }
            self.current.drain(..cut);
        }
    }

    pub(crate) fn full(&self) -> &str {
        &self.full
    }

    pub(crate) const fn dropped(&self) -> usize {
        self.dropped
    }

    pub(crate) fn estimated_tokens(&self) -> Option<Tokens> {
        estimated_tokens(self.bytes)
    }

    pub(crate) fn shown(&self) -> &str {
        if self.current.trim().is_empty() {
            self.last_done.trim()
        } else {
            self.current.trim()
        }
    }

    pub(crate) fn lines(&self) -> usize {
        self.done + usize::from(!self.current.trim().is_empty())
    }

    pub(crate) fn headline(&self) -> &str {
        if self.first_done.trim().is_empty() {
            self.current.trim()
        } else {
            self.first_done.trim()
        }
    }
}

#[derive(Debug)]
pub(crate) struct RunningTool {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) command: Option<String>,
    pub(crate) since: Mono,
    pub(crate) rewritten: Option<String>,
    pub(crate) filtered: Option<ToolFilter>,
}

#[derive(Debug)]
pub(crate) enum Activity {
    Free { stage: Stage, overlay: Overlay },
    Deciding { card: Approval, view: CardView },
}

impl Default for Activity {
    fn default() -> Activity {
        Activity::Free {
            stage: Stage::Working,
            overlay: Overlay::Closed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    Shown,
    Dropped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opened {
    Open,
    Refused,
}

impl Activity {
    fn stage(self, step: impl FnOnce(Stage) -> Stage) -> Activity {
        match self {
            Activity::Free { stage, overlay } => Activity::Free {
                stage: step(stage),
                overlay,
            },
            deciding @ Activity::Deciding { .. } => deciding,
        }
    }

    fn ask(self, card: Approval) -> (Activity, Asked) {
        match self {
            Activity::Free {
                stage: Stage::Working | Stage::Waiting { .. },
                overlay:
                    Overlay::Closed
                    | Overlay::Tree
                    | Overlay::Sessions(_)
                    | Overlay::Inspect(_)
                    | Overlay::Jobs(_),
            }
            | Activity::Deciding { .. } => (
                Activity::Deciding {
                    card,
                    view: CardView::Inline,
                },
                Asked::Shown,
            ),
            stopping @ Activity::Free {
                stage: Stage::Stopping,
                ..
            } => (stopping, Asked::Dropped),
        }
    }

    fn key(
        self,
        typed: (Key, Mono),
        tree: &mut TreeModel,
        inspect: &InspectLog,
        screen: (u16, u16),
        card_rows: u16,
        palette: Palette,
    ) -> (Activity, Keyed) {
        let (key, _) = typed;
        match self {
            Activity::Free { stage, overlay } => {
                let (overlay, browsed) = overlay.key(tree, inspect, key);
                let keyed = match browsed {
                    Browsed::Composer => Keyed::Composer,
                    Browsed::Effects(effects) => Keyed::Effects(effects),
                    Browsed::Edit => Keyed::Effects(Vec::new()),
                };
                (Activity::Free { stage, overlay }, keyed)
            }
            Activity::Deciding { mut card, mut view } => {
                match card.respond(&mut view, typed, screen, card_rows, palette) {
                    Response::Kept => (
                        Activity::Deciding { card, view },
                        Keyed::Effects(Vec::new()),
                    ),
                    Response::Decided(decision) => (
                        Activity::default(),
                        Keyed::Effects(vec![Effect::Decide {
                            id: card.id,
                            decision,
                        }]),
                    ),
                    Response::Stop => (
                        Activity::Deciding { card, view }.interrupt(),
                        Keyed::Effects(vec![Effect::Interrupt]),
                    ),
                }
            }
        }
    }

    fn open(self, overlay: Overlay) -> (Activity, Opened) {
        match self {
            Activity::Free { stage, overlay: _ } => {
                (Activity::Free { stage, overlay }, Opened::Open)
            }
            deciding @ Activity::Deciding { .. } => (deciding, Opened::Refused),
        }
    }

    fn interrupt(self) -> Activity {
        match self {
            Activity::Free { overlay, .. } => Activity::Free {
                stage: Stage::Stopping,
                overlay,
            },
            Activity::Deciding { .. } => Activity::Free {
                stage: Stage::Stopping,
                overlay: Overlay::Closed,
            },
        }
    }

    fn into_overlay(self) -> Overlay {
        match self {
            Activity::Free { overlay, .. } => overlay,
            Activity::Deciding { .. } => Overlay::Closed,
        }
    }

    pub(crate) const fn stopping(&self) -> bool {
        match self {
            Activity::Free {
                stage: Stage::Stopping,
                ..
            } => true,
            Activity::Free {
                stage: Stage::Working | Stage::Waiting { .. },
                ..
            }
            | Activity::Deciding { .. } => false,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Stage {
    Working,
    Waiting { kind: WaitKind, since: Mono },
    Stopping,
}

impl Stage {
    fn wait(self, kind: WaitKind, since: Mono) -> Stage {
        match self {
            Stage::Working | Stage::Waiting { .. } => Stage::Waiting { kind, since },
            Stage::Stopping => Stage::Stopping,
        }
    }

    fn wait_ended(self) -> Stage {
        match self {
            Stage::Working | Stage::Waiting { .. } => Stage::Working,
            Stage::Stopping => Stage::Stopping,
        }
    }

    fn output(self) -> Stage {
        match self {
            Stage::Waiting {
                kind: WaitKind::FirstToken | WaitKind::Engine { .. } | WaitKind::Retry { .. },
                ..
            }
            | Stage::Working => Stage::Working,
            waiting @ Stage::Waiting {
                kind: WaitKind::Tool { .. } | WaitKind::Summary,
                ..
            } => waiting,
            Stage::Stopping => Stage::Stopping,
        }
    }

    fn tool_done(self) -> Stage {
        match self {
            Stage::Working | Stage::Waiting { .. } => Stage::Working,
            Stage::Stopping => Stage::Stopping,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Echo {
    Owed { from_turn: u32 },
    Settled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rule {
    Drawn,
    Draw,
}

impl Echo {
    fn fork(self, from_turn: u32) -> (Echo, Rule) {
        match self {
            Echo::Owed { from_turn: drawn } if drawn == from_turn => (Echo::Settled, Rule::Drawn),
            Echo::Owed { .. } | Echo::Settled => (Echo::Settled, Rule::Draw),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Live { echo: Echo },
    Restored { beneath: Beneath },
}

impl Source {
    fn fork(self, from_turn: u32) -> (Source, Rule) {
        match self {
            Source::Live { echo } => {
                let (echo, rule) = echo.fork(from_turn);
                (Source::Live { echo }, rule)
            }
            restored @ Source::Restored { .. } => (restored, Rule::Draw),
        }
    }

    const fn resumed(self) -> (Source, EditFate) {
        match self {
            Source::Live { echo: _ } => (
                Source::Live {
                    echo: Echo::Settled,
                },
                EditFate::Untouched,
            ),
            Source::Restored { beneath } => (
                Source::Restored {
                    beneath: Beneath::Message,
                },
                match beneath {
                    Beneath::Branch(_) => EditFate::Ended,
                    Beneath::Message => EditFate::Untouched,
                },
            ),
        }
    }

    const fn compose(self) -> Compose {
        match self {
            Source::Live { echo: _ } => Compose::message(),
            Source::Restored { beneath } => beneath.compose(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Ending {
    Nothing,
    Ran(Box<Finished>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wanted {
    Answer,
    Stop,
}

#[derive(Debug)]
pub(crate) struct Finished {
    pub(crate) wanted: Wanted,
    pub(crate) since: Mono,
    pub(crate) reasoning: Option<Reasoning>,
    pub(crate) tools: Vec<RunningTool>,
    pub(crate) queued: Vec<Queued>,
    pub(crate) usage: Option<Reuse>,
    pub(crate) requests: u32,
    pub(crate) speed: Figures,
    pub(crate) read: Option<MoveRead>,
    pub(crate) answer: String,
    pub(crate) source: Source,
    pub(crate) todo: RunTodo,
}

impl Finished {
    pub(crate) fn done_in(&self, stop: &Stop, now: Mono) -> Option<u64> {
        match (stop, self.source) {
            (Stop::Done, Source::Live { .. }) => Some(now.since(self.since)),
            (Stop::Done, Source::Restored { .. })
            | (Stop::Cancelled | Stop::Cut { .. }, Source::Live { .. } | Source::Restored { .. }) => {
                None
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    Queued,
    Started(Compose),
}

impl Mode {
    pub(crate) const fn idle(overlay: Overlay) -> Mode {
        Mode::Idle {
            compose: Compose::message(),
            overlay,
        }
    }

    pub(crate) const fn branch(editing: Editing) -> Mode {
        Mode::Idle {
            compose: Compose::Branch(editing),
            overlay: Overlay::Closed,
        }
    }

    fn into_run(self, now: Mono) -> (Box<Run>, EditFate) {
        match self {
            Mode::Running(run) => (run, EditFate::Untouched),
            Mode::Idle { compose, overlay } => {
                let fate = match compose {
                    Compose::Message { .. } => EditFate::Untouched,
                    Compose::Branch(_) => EditFate::Ended,
                };
                let run = Run::new(
                    now,
                    overlay,
                    Source::Live {
                        echo: Echo::Settled,
                    },
                );
                (Box::new(run), fate)
            }
        }
    }

    pub(crate) fn begin(self, now: Mono) -> (Mode, EditFate) {
        let (run, fate) = self.into_run(now);
        (Mode::Running(run), fate)
    }

    pub(crate) const fn tells_rest(&self) -> bool {
        match self {
            Mode::Running(run) => run.is_live() && !run.upkeep,
            Mode::Idle { .. } => false,
        }
    }

    pub(crate) fn restore(self, now: Mono) -> Mode {
        match self {
            Mode::Idle { compose, overlay } => Mode::Running(Box::new(Run::new(
                now,
                overlay,
                Source::Restored {
                    beneath: compose.beneath(),
                },
            ))),
            running @ Mode::Running(_) => running,
        }
    }

    pub(crate) fn submit(self, line: Queued, now: Mono) -> (Mode, Sent) {
        match (self, line) {
            (Mode::Idle { compose, overlay }, Queued::Message(_) | Queued::Skill { .. }) => {
                let echo = match compose {
                    Compose::Message { .. } => Echo::Settled,
                    Compose::Branch(editing) => Echo::Owed {
                        from_turn: editing.from_turn,
                    },
                };
                let run = Run::new(now, overlay, Source::Live { echo });
                (Mode::Running(Box::new(run)), Sent::Started(compose))
            }
            (Mode::Idle { compose, overlay }, Queued::Shell(command)) => {
                let run = Run::shell(now, overlay, command);
                (
                    Mode::Running(Box::new(run)),
                    Sent::Started(compose.after_shell_line()),
                )
            }
            (Mode::Running(mut run), line) => {
                run.queued.push(QueuedAt { line, since: now });
                (Mode::Running(run), Sent::Queued)
            }
        }
    }

    pub(crate) fn switch(self, engine: String, now: Mono) -> (Mode, bool) {
        match self {
            Mode::Idle { overlay, .. } => {
                let run = Run::switching(now, overlay, engine);
                (Mode::Running(Box::new(run)), true)
            }
            running @ Mode::Running(_) => (running, false),
        }
    }

    pub(crate) fn key(
        self,
        typed: (Key, Mono),
        tree: &mut TreeModel,
        inspect: &InspectLog,
        screen: (u16, u16),
        card_rows: u16,
        palette: Palette,
    ) -> (Mode, Keyed) {
        let (key, _) = typed;
        match self {
            Mode::Idle { compose, overlay } => match overlay.key(tree, inspect, key) {
                (overlay, Browsed::Composer) => (Mode::Idle { compose, overlay }, Keyed::Composer),
                (overlay, Browsed::Effects(effects)) => {
                    (Mode::Idle { compose, overlay }, Keyed::Effects(effects))
                }
                (overlay, Browsed::Edit) => match Editing::selected(tree) {
                    Some((editing, prompt)) => (Mode::branch(editing), Keyed::Edit { prompt }),
                    None => (
                        Mode::Idle { compose, overlay },
                        Keyed::Effects(vec![Effect::Bell]),
                    ),
                },
            },
            Mode::Running(mut run) => {
                let (activity, keyed) = mem::take(&mut run.activity)
                    .key(typed, tree, inspect, screen, card_rows, palette);
                run.activity = activity;
                (Mode::Running(run), keyed)
            }
        }
    }

    pub(crate) fn text(self, text: &str, now: Mono) -> (Mode, EditFate) {
        let (mut run, fate) = self.into_run(now);
        run.activity = mem::take(&mut run.activity).stage(Stage::output);
        run.answer.push_str(text);
        (Mode::Running(run), fate)
    }

    pub(crate) fn drop_text(&mut self, bytes: usize) {
        if let Mode::Running(run) = self {
            let kept = run.answer.len().saturating_sub(bytes);
            if run.answer.is_char_boundary(kept) {
                run.answer.truncate(kept);
            }
        }
    }

    pub(crate) fn thought(self, text: &str, now: Mono) -> (Mode, EditFate) {
        let (mut run, fate) = self.into_run(now);
        run.activity = mem::take(&mut run.activity).stage(Stage::output);
        run.reasoning
            .get_or_insert_with(|| Reasoning::new(now))
            .push(text);
        (Mode::Running(run), fate)
    }

    pub(crate) fn thought_unseen(self, now: Mono) -> (Mode, EditFate) {
        let (mut run, fate) = self.into_run(now);
        run.activity = mem::take(&mut run.activity).stage(Stage::output);
        (Mode::Running(run), fate)
    }

    pub(crate) fn tool_started(self, tool: RunningTool, now: Mono) -> (Mode, EditFate) {
        let (mut run, fate) = self.into_run(now);
        run.activity = mem::take(&mut run.activity).stage(Stage::output);
        run.tools.push(tool);
        (Mode::Running(run), fate)
    }

    pub(crate) fn tool_rewritten(&mut self, id: u64, hook: String, command: Option<String>) {
        if let Mode::Running(run) = self
            && let Some(tool) = run.tools.iter_mut().find(|tool| tool.id == id)
        {
            tool.rewritten = Some(hook);
            if let Some(cmd) = command {
                tool.command = Some(cmd);
            }
        }
    }

    pub(crate) fn tool_filtered(&mut self, id: u64, filter: ToolFilter) {
        if let Mode::Running(run) = self
            && let Some(tool) = run.tools.iter_mut().find(|tool| tool.id == id)
        {
            tool.filtered = Some(filter);
        }
    }

    pub(crate) fn tool_finished(self, id: u64) -> (Mode, Option<RunningTool>) {
        match self {
            idle @ Mode::Idle { .. } => (idle, None),
            Mode::Running(mut run) => {
                let tool = run
                    .tools
                    .iter()
                    .position(|tool| tool.id == id)
                    .map(|at| run.tools.remove(at));
                run.activity = mem::take(&mut run.activity).stage(Stage::tool_done);
                (Mode::Running(run), tool)
            }
        }
    }

    pub(crate) fn wait(self, kind: WaitKind, since: Mono, now: Mono) -> (Mode, EditFate) {
        let (mut run, fate) = self.into_run(now);
        run.activity = mem::take(&mut run.activity).stage(|stage| stage.wait(kind, since));
        (Mode::Running(run), fate)
    }

    pub(crate) fn wait_ended(self) -> Mode {
        match self {
            idle @ Mode::Idle { .. } => idle,
            Mode::Running(mut run) => {
                run.activity = mem::take(&mut run.activity).stage(Stage::wait_ended);
                Mode::Running(run)
            }
        }
    }

    pub(crate) fn rearm(&mut self, now: Mono) {
        if let Mode::Running(run) = self {
            run.rearm(now);
        }
    }

    pub(crate) fn ask(self, card: Approval, now: Mono) -> (Mode, Asked, EditFate) {
        let (mut run, fate) = self.into_run(now);
        let (activity, asked) = mem::take(&mut run.activity).ask(card);
        run.activity = activity;
        (Mode::Running(run), asked, fate)
    }

    pub(crate) fn fork(self, from_turn: u32) -> (Mode, Rule) {
        match self {
            idle @ Mode::Idle { .. } => (idle, Rule::Draw),
            Mode::Running(mut run) => {
                let (source, rule) = run.source.fork(from_turn);
                run.source = source;
                (Mode::Running(run), rule)
            }
        }
    }

    pub(crate) fn open(self, overlay: Overlay) -> (Mode, Opened) {
        match self {
            Mode::Idle {
                compose,
                overlay: _,
            } => (Mode::Idle { compose, overlay }, Opened::Open),
            Mode::Running(mut run) => {
                let (activity, opened) = mem::take(&mut run.activity).open(overlay);
                run.activity = activity;
                (Mode::Running(run), opened)
            }
        }
    }

    pub(crate) fn without_edit(self) -> Mode {
        match self {
            Mode::Idle {
                compose: Compose::Message { .. } | Compose::Branch(_),
                overlay,
            } => Mode::idle(overlay),
            running @ Mode::Running(_) => running,
        }
    }

    pub(crate) fn resumed(self) -> (Mode, EditFate) {
        match self {
            Mode::Idle {
                compose: Compose::Message { .. },
                overlay,
            } => (Mode::idle(overlay), EditFate::Untouched),
            Mode::Idle {
                compose: Compose::Branch(_),
                overlay,
            } => (Mode::idle(overlay), EditFate::Ended),
            Mode::Running(mut run) => {
                let (source, fate) = run.source.resumed();
                run.source = source;
                (Mode::Running(run), fate)
            }
        }
    }

    pub(crate) fn end(self) -> (Mode, Ending) {
        match self {
            idle @ Mode::Idle { .. } => (idle, Ending::Nothing),
            Mode::Running(run) => {
                let Run {
                    since,
                    activity,
                    reasoning,
                    tools,
                    queued,
                    usage,
                    requests,
                    speed,
                    read,
                    answer,
                    source,
                    work: _,
                    upkeep: _,
                    todo,
                } = *run;
                let wanted = match &activity {
                    Activity::Free {
                        stage: Stage::Stopping,
                        ..
                    } => Wanted::Stop,
                    Activity::Free {
                        stage: Stage::Working | Stage::Waiting { .. },
                        ..
                    }
                    | Activity::Deciding { .. } => Wanted::Answer,
                };
                let idle = Mode::Idle {
                    compose: source.compose(),
                    overlay: activity.into_overlay(),
                };
                let finished = Finished {
                    wanted,
                    since,
                    reasoning,
                    tools,
                    queued: queued.into_iter().map(|waiting| waiting.line).collect(),
                    usage,
                    requests,
                    speed,
                    read,
                    answer,
                    source,
                    todo,
                };
                (idle, Ending::Ran(Box::new(finished)))
            }
        }
    }

    pub(crate) fn done(self, took: u64, speed: Figures, now: Mono, motion: Motion) -> Mode {
        match self {
            Mode::Idle {
                compose: Compose::Message { after: _ },
                overlay,
            } => Mode::Idle {
                compose: Compose::Message {
                    after: After::ended(took, speed, now, motion),
                },
                overlay,
            },
            kept @ (Mode::Idle {
                compose: Compose::Branch(_),
                ..
            }
            | Mode::Running(_)) => kept,
        }
    }

    pub(crate) fn tick(&mut self, now: Mono) {
        match self {
            Mode::Running(run) => run.tick(now),
            Mode::Idle {
                compose: Compose::Message { after },
                ..
            } => *after = after.tick(now),
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            } => {}
        }
    }

    pub(crate) fn cooled(&mut self) {
        if let Mode::Idle {
            compose: Compose::Message { after },
            ..
        } = self
        {
            *after = after.cooled_through();
        }
    }

    pub(crate) const fn cooling(&self) -> bool {
        match self {
            Mode::Idle {
                compose: Compose::Message { after },
                ..
            } => after.is_cooling(),
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            }
            | Mode::Running(_) => false,
        }
    }

    pub(crate) fn run(&self) -> Option<&Run> {
        match self {
            Mode::Running(run) => Some(run),
            Mode::Idle { .. } => None,
        }
    }

    pub(crate) fn run_mut(&mut self) -> Option<&mut Run> {
        match self {
            Mode::Running(run) => Some(run),
            Mode::Idle { .. } => None,
        }
    }

    pub(crate) fn overlay(&self) -> Option<&Overlay> {
        match self {
            Mode::Idle { overlay, .. } => Some(overlay),
            Mode::Running(run) => match &run.activity {
                Activity::Free { overlay, .. } => Some(overlay),
                Activity::Deciding { .. } => None,
            },
        }
    }

    pub(crate) fn close_overlay(&mut self) {
        if let Some(overlay) = self.overlay_mut() {
            *overlay = Overlay::Closed;
        }
    }

    pub(crate) fn overlay_mut(&mut self) -> Option<&mut Overlay> {
        match self {
            Mode::Idle { overlay, .. } => Some(overlay),
            Mode::Running(run) => match &mut run.activity {
                Activity::Free { overlay, .. } => Some(overlay),
                Activity::Deciding { .. } => None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::ARM_MS;
    use crate::event::{Ask, RetryWhy};
    use crate::stream::Layout;
    use crate::style::{Depth, Theme};

    #[test]
    fn a_thought_over_the_cap_keeps_its_end_and_counts_the_lines_it_dropped() {
        let mut reasoning = Reasoning::new(Mono(0));
        let lines: Vec<String> = (0..2000)
            .map(|n| format!("line {n:04} of the thought"))
            .collect();
        for line in &lines {
            reasoning.push(line);
            reasoning.push("\n");
        }
        let full = reasoning.full();
        assert!(
            full.len() <= REASONING_FULL_CAP,
            "the copy stays under the cap"
        );
        assert!(
            full.ends_with("line 1999 of the thought\n"),
            "the end is kept, not the head"
        );
        assert!(
            full.starts_with("line "),
            "the first kept row is a whole line"
        );
        let kept = full.matches('\n').count();
        assert_eq!(
            kept + reasoning.dropped(),
            2000,
            "every line is kept or counted as dropped"
        );
    }
    fn card(id: u64) -> Approval {
        Approval::new(
            id,
            "shell".to_owned(),
            Ask::Other {
                summary: "x".to_owned(),
            },
            None,
            Mono(0),
        )
    }

    fn editing() -> Editing {
        Editing {
            node: NodeId(2),
            from_turn: 1,
            shares: None,
            price: Price::default(),
        }
    }

    fn activity(mode: &Mode) -> &Activity {
        match mode {
            Mode::Running(run) => &run.activity,
            Mode::Idle { .. } => panic!("a turn runs in {mode:?}"),
        }
    }

    fn running() -> Mode {
        Mode::default().begin(Mono(0)).0
    }

    fn key(mode: Mode, key: Key) -> (Mode, Keyed) {
        let palette = Palette::new(Theme::Dark, Depth::Ansi16);
        mode.key(
            (key, Mono(ARM_MS)),
            &mut TreeModel::default(),
            &InspectLog::default(),
            (80, 24),
            10,
            palette,
        )
    }

    fn compose(mode: &Mode) -> Option<Compose> {
        match mode {
            Mode::Idle { compose, .. } => Some(*compose),
            Mode::Running(_) => None,
        }
    }

    fn armed(mode: Mode) -> Mode {
        let Mode::Running(mut run) = mode else {
            panic!("a turn runs in {mode:?}");
        };
        run.tick(Mono(ARM_MS));
        Mode::Running(run)
    }

    fn owed() -> Mode {
        let source = Source::Live {
            echo: Echo::Owed { from_turn: 1 },
        };
        Mode::Running(Box::new(Run::new(Mono(0), Overlay::Closed, source)))
    }

    #[test]
    fn a_turn_that_begins_ends_an_edit_and_keeps_an_open_overlay() {
        let (mode, fate) = Mode::Idle {
            compose: Compose::Branch(editing()),
            overlay: Overlay::Tree,
        }
        .begin(Mono(5));
        assert_eq!(fate, EditFate::Ended, "the transition says the edit ended");
        assert!(
            matches!(
                activity(&mode),
                Activity::Free {
                    stage: Stage::Working,
                    overlay: Overlay::Tree
                }
            ),
            "the tree the person had open stays open: {mode:?}"
        );
        let (idle, ending) = mode.end();
        assert!(
            matches!(ending, Ending::Ran(_)),
            "the turn ended: {ending:?}"
        );
        assert_eq!(
            compose(&idle),
            Some(Compose::message()),
            "after the turn Enter sends a plain message: nothing kept the edit"
        );
        assert!(
            matches!(idle.overlay(), Some(Overlay::Tree)),
            "and the tree is still up: {idle:?}"
        );
    }

    #[test]
    fn a_restored_turn_holds_an_edit_until_it_is_drawn_and_a_turn_that_begins_over_it_ends_it() {
        let (restored, fate) = Mode::Idle {
            compose: Compose::Branch(editing()),
            overlay: Overlay::Closed,
        }
        .restore(Mono(5))
        .text("an old answer", Mono(6));
        assert_eq!(
            fate,
            EditFate::Untouched,
            "a restored turn holds the edit, which is not an end"
        );
        assert!(
            matches!(
                &restored,
                Mode::Running(run) if run.source == Source::Restored { beneath: Beneath::Branch(editing()) }
            ),
            "the past turn is drawn as a turn, holding the edit: {restored:?}"
        );
        let (idle, _) = restored.end();
        assert_eq!(
            compose(&idle),
            Some(Compose::Branch(editing())),
            "once it is drawn Enter sends the edit's branch again"
        );
        let (restored, fate) = idle.restore(Mono(7)).begin(Mono(8));
        assert_eq!(fate, EditFate::Untouched, "the edit is still held");
        let (idle, _) = restored.end();
        assert_eq!(
            compose(&idle),
            Some(Compose::Branch(editing())),
            "a turn the core starts over a restored one goes on as that one (it never runs over a person's edit)"
        );
        let (begun, fate) = idle.begin(Mono(9));
        assert_eq!(fate, EditFate::Ended, "the edit ended");
        let (idle, _) = begun.end();
        assert_eq!(
            compose(&idle),
            Some(Compose::message()),
            "a turn that really starts ends the edit"
        );
    }

    #[test]
    fn a_restored_turn_owes_no_echo_and_another_session_ends_the_edit_it_holds() {
        let restored = || Mode::branch(editing()).restore(Mono(0));
        assert_eq!(
            restored().fork(1).1,
            Rule::Draw,
            "no fork rule was drawn for a restored turn, so every fork is drawn"
        );
        let (resumed, fate) = restored().resumed();
        assert_eq!(
            fate,
            EditFate::Ended,
            "the edit a restored turn holds ends with the session it was of"
        );
        let (idle, _) = resumed.end();
        assert_eq!(
            compose(&idle),
            Some(Compose::message()),
            "the edit was the other session's turn"
        );
    }

    fn wanted(mode: Mode) -> Wanted {
        match mode.end() {
            (_, Ending::Ran(finished)) => finished.wanted,
            (mode, Ending::Nothing) => panic!("no turn ran in {mode:?}"),
        }
    }

    #[test]
    fn a_turn_ends_wanting_its_answer_unless_the_person_asked_it_to_stop() {
        assert_eq!(wanted(running()), Wanted::Answer, "they let it run");
        let mut stopped = running();
        if let Mode::Running(run) = &mut stopped {
            run.interrupt();
        }
        assert_eq!(wanted(stopped), Wanted::Stop, "they asked it to stop");
        let (deciding, _, _) = running().ask(card(1), Mono(0));
        assert_eq!(
            wanted(deciding),
            Wanted::Answer,
            "a card still waiting is no stop"
        );
        let mut stopped_on_card = running().ask(card(1), Mono(0)).0;
        if let Mode::Running(run) = &mut stopped_on_card {
            run.interrupt();
        }
        assert_eq!(
            wanted(stopped_on_card),
            Wanted::Stop,
            "a stop asked on a card is a stop"
        );
        assert!(
            matches!(Mode::default().end(), (Mode::Idle { .. }, Ending::Nothing)),
            "an idle mode ends nothing"
        );
    }

    #[test]
    fn a_send_starts_a_turn_owing_an_edit_s_echo_and_a_send_while_one_runs_is_queued() {
        let (mode, sent) =
            Mode::branch(editing()).submit(Queued::Message("again".to_owned()), Mono(3));
        assert_eq!(
            sent,
            Sent::Started(Compose::Branch(editing())),
            "an edit's text is its branch"
        );
        assert!(
            matches!(&mode, Mode::Running(run) if run.source == Source::Live { echo: Echo::Owed { from_turn: 1 } } && run.since == Mono(3)),
            "the turn owes the fork rule's echo: {mode:?}"
        );
        let (mode, sent) = mode.submit(Queued::Message("then this".to_owned()), Mono(4));
        assert_eq!(sent, Sent::Queued, "a turn runs");
        assert!(
            matches!(&mode, Mode::Running(run) if run.queued == [QueuedAt { line: Queued::Message("then this".to_owned()), since: Mono(4) }]),
            "the text waits behind it: {mode:?}"
        );
    }

    #[test]
    fn a_shell_line_sent_from_either_composer_leaves_a_new_message_with_nothing_said_of_a_turn_before()
     {
        for compose in [
            Compose::message(),
            Compose::Message {
                after: After::Done {
                    took: Said::of(1_000, Figures::NONE).expect("a second is said"),
                },
            },
            Compose::Branch(editing()),
        ] {
            let (mode, sent) = Mode::Idle {
                compose,
                overlay: Overlay::Closed,
            }
            .submit(Queued::Shell("ls".to_owned()), Mono(5));
            assert_eq!(
                sent,
                Sent::Started(Compose::message()),
                "{compose:?}: the composer after a command"
            );
            assert!(
                matches!(&mode, Mode::Running(run) if run.since == Mono(5)),
                "{compose:?}: a run whose work is the command starts: {mode:?}"
            );
        }
    }

    #[test]
    fn a_card_closes_an_open_overlay_and_a_stop_drops_a_card() {
        let (mode, asked, _) = Mode::Idle {
            compose: Compose::message(),
            overlay: Overlay::Tree,
        }
        .begin(Mono(0))
        .0
        .ask(card(1), Mono(0));
        assert_eq!(asked, Asked::Shown, "a card shows");
        assert!(
            matches!(
                activity(&mode),
                Activity::Deciding {
                    view: CardView::Inline,
                    ..
                }
            ),
            "inline, with the tree closed so the decision is in view: {mode:?}"
        );
        let Mode::Running(mut run) = mode else {
            panic!("a turn runs");
        };
        run.interrupt();
        assert!(
            matches!(
                run.activity,
                Activity::Free {
                    stage: Stage::Stopping,
                    overlay: Overlay::Closed
                }
            ),
            "ctrl+c on a card asks the stop and takes the card: {run:?}"
        );
        let (mode, asked, _) = Mode::Running(run).ask(card(2), Mono(10));
        assert_eq!(
            asked,
            Asked::Dropped,
            "a card asked for while a stop is on its way does not show"
        );
        assert!(
            matches!(
                activity(&mode),
                Activity::Free {
                    stage: Stage::Stopping,
                    ..
                }
            ),
            "and the stop stays: {mode:?}"
        );
    }

    #[test]
    fn a_card_stays_through_the_core_s_waits_and_the_model_s_output() {
        let (mode, _, _) = running().ask(card(1), Mono(0));
        let mode = mode
            .wait(WaitKind::FirstToken, Mono(1), Mono(1))
            .0
            .text("x", Mono(2))
            .0;
        let (mode, tool) = mode.wait_ended().tool_finished(4);
        assert!(tool.is_none(), "no tool 4 was running");
        assert!(
            matches!(activity(&mode), Activity::Deciding { card, .. } if card.id == 1),
            "the card is what holds the turn: {mode:?}"
        );
        let mode = armed(mode);
        let (mode, keyed) = key(mode, Key::char('y'));
        assert!(
            matches!(&keyed, Keyed::Effects(effects) if matches!(effects.as_slice(), [Effect::Decide { id: 1, .. }])),
            "y decides the armed card: {keyed:?}"
        );
        assert!(
            matches!(
                activity(&mode),
                Activity::Free {
                    stage: Stage::Working,
                    overlay: Overlay::Closed
                }
            ),
            "a decision takes the card, and the turn works on: {mode:?}"
        );
    }

    #[test]
    fn a_second_card_takes_the_first_one_s_place_shown_inline() {
        let (mode, _, _) = running().ask(card(1), Mono(0));
        let Mode::Running(mut run) = mode else {
            panic!("a turn runs");
        };
        if let Activity::Deciding { view, .. } = &mut run.activity {
            *view = CardView::Whole { top: 3 };
        }
        let (mode, asked, _) = Mode::Running(run).ask(card(2), Mono(5));
        assert_eq!(asked, Asked::Shown, "the newer card shows");
        assert!(
            matches!(
                activity(&mode),
                Activity::Deciding { card, view: CardView::Inline } if card.id == 2
            ),
            "in the first one's place, inline, not at the old card's whole view: {mode:?}"
        );
    }

    #[test]
    fn output_ends_the_waits_it_answers_and_a_finished_tool_ends_any() {
        let waiting = |kind: WaitKind| running().wait(kind, Mono(1), Mono(1)).0;
        for kind in [
            WaitKind::FirstToken,
            WaitKind::Engine { reread: Tokens(9) },
            WaitKind::Retry {
                attempt: 2,
                of: 5,
                after_ms: 2_000,
                why: RetryWhy::RateLimited,
            },
        ] {
            let mode = waiting(kind.clone()).thought("hm", Mono(2)).0;
            assert!(
                matches!(
                    activity(&mode),
                    Activity::Free {
                        stage: Stage::Working,
                        ..
                    }
                ),
                "{kind:?}: output ends it"
            );
        }
        let tool = || WaitKind::Tool {
            name: "shell".to_owned(),
        };
        let mode = waiting(tool()).text("x", Mono(2)).0;
        assert!(
            matches!(
                activity(&mode),
                Activity::Free {
                    stage: Stage::Waiting { .. },
                    ..
                }
            ),
            "the model's output does not end a running tool's wait: {mode:?}"
        );
        let (mode, _) = mode.tool_finished(1);
        assert!(
            matches!(
                activity(&mode),
                Activity::Free {
                    stage: Stage::Working,
                    ..
                }
            ),
            "the tool's end does: {mode:?}"
        );
    }

    #[test]
    fn a_wait_outside_a_turn_begins_one() {
        let (mode, fate) = Mode::default().wait(WaitKind::FirstToken, Mono(3), Mono(4));
        assert_eq!(fate, EditFate::Untouched, "no edit was in progress");
        assert!(
            matches!(
                &mode,
                Mode::Running(run) if run.since == Mono(4)
                    && matches!(run.activity, Activity::Free { stage: Stage::Waiting { since: Mono(3), .. }, .. })
            ),
            "the wait is the turn's, as any other event only a turn has: {mode:?}"
        );
        assert!(
            matches!(Mode::default().wait_ended(), Mode::Idle { .. }),
            "and a wait's end outside a turn ends nothing"
        );
    }

    #[test]
    fn a_card_s_whole_view_ends_with_the_turn_and_no_overlay_opens_over_a_card() {
        let (mode, _, _) = running().ask(card(1), Mono(0));
        let (mode, opened) = mode.open(Overlay::Tree);
        assert_eq!(opened, Opened::Refused, "no overlay opens over a card");
        let Mode::Running(mut run) = mode else {
            panic!("a turn runs");
        };
        if let Activity::Deciding { view, .. } = &mut run.activity {
            *view = CardView::Whole { top: 3 };
        }
        let (idle, _) = Mode::Running(run).end();
        assert!(
            matches!(idle.overlay(), Some(Overlay::Closed)),
            "the card's whole view goes with the card: {idle:?}"
        );
    }

    #[test]
    fn the_core_s_fork_after_an_edit_is_its_echo_once() {
        let (mode, first) = owed().fork(1);
        let (_, second) = mode.fork(1);
        assert_eq!(
            (first, second),
            (Rule::Drawn, Rule::Draw),
            "the echo draws nothing; a second fork from the same turn is new"
        );
        let (mode, other) = owed().fork(3);
        let (_, after) = mode.fork(1);
        assert_eq!(
            (other, after),
            (Rule::Draw, Rule::Draw),
            "a fork from another turn is drawn and settles the echo"
        );
        assert_eq!(
            Mode::default().fork(1).1,
            Rule::Draw,
            "outside a turn every fork is drawn"
        );
    }

    #[test]
    fn another_session_ends_an_edit_and_owes_no_echo() {
        let (mode, fate) = Mode::branch(editing()).resumed();
        assert_eq!(fate, EditFate::Ended, "the transition says the edit ended");
        assert!(
            matches!(
                mode,
                Mode::Idle {
                    compose: Compose::Message {
                        after: After::Nothing
                    },
                    overlay: Overlay::Closed,
                }
            ),
            "the edit was this session's: {mode:?}"
        );
        assert_eq!(
            owed().resumed().0.fork(1).1,
            Rule::Draw,
            "a fork in the other session is its own, drawn"
        );
    }

    fn done(took_ms: u64) -> After {
        After::Done {
            took: Said::of(took_ms, Figures::NONE).expect("a turn of a second or more is said"),
        }
    }

    fn after_of(mode: &Mode) -> Option<After> {
        match mode {
            Mode::Idle {
                compose: Compose::Message { after },
                ..
            } => Some(*after),
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            }
            | Mode::Running(_) => None,
        }
    }

    #[test]
    fn a_turn_that_ended_well_cools_for_its_ticks_and_is_then_done_for_good() {
        let ended = || Mode::default().done(14_000, Figures::NONE, Mono(14_000), Motion::Full);
        let mut mode = ended();
        let cooling = Some(After::Cooling {
            said: Said::of(14_000, Figures::NONE),
            since: Mono(14_000),
        });
        assert_eq!(
            after_of(&mode),
            cooling,
            "under full motion the cooling comes first"
        );
        assert!(mode.cooling(), "and a clock is owed while it does");
        for ms in [14_000, 14_079, 14_080, 14_319] {
            mode.tick(Mono(ms));
            assert_eq!(
                (after_of(&mode), mode.cooling()),
                (cooling, true),
                "{ms} ms: still cooling, from the instant it began"
            );
        }
        mode.tick(Mono(14_320));
        assert_eq!(
            (after_of(&mode), mode.cooling()),
            (Some(done(14_000)), false),
            "the {COOL_TICKS}th tick ends it, and the clock is no longer owed"
        );
        mode.tick(Mono(99_000));
        assert_eq!(
            after_of(&mode),
            Some(done(14_000)),
            "a later reading changes nothing"
        );
        let mut late = ended();
        late.tick(Mono(60_000));
        assert_eq!(
            after_of(&late),
            Some(done(14_000)),
            "a first reading long after the end (a closed overlay held the clock) is the settled state, not a cooling frame"
        );
    }

    #[test]
    fn a_turn_of_under_a_second_cools_as_any_turn_and_says_nothing() {
        for (took_ms, settled) in [(999, After::Nothing), (1_000, done(1_000))] {
            let mut mode =
                Mode::default().done(took_ms, Figures::NONE, Mono(took_ms), Motion::Full);
            assert!(
                mode.cooling(),
                "{took_ms} ms: the cooling runs whatever it took"
            );
            mode.tick(Mono(took_ms + COOL_TICKS * TICK_MS));
            assert_eq!(
                (after_of(&mode), mode.cooling()),
                (Some(settled), false),
                "{took_ms} ms: after the cooling"
            );
            let reduced =
                Mode::default().done(took_ms, Figures::NONE, Mono(took_ms), Motion::Reduced);
            assert_eq!(
                (after_of(&reduced), reduced.cooling()),
                (Some(settled), false),
                "{took_ms} ms with reduced motion: at once, owing no clock"
            );
        }
    }

    #[test]
    fn reduced_motion_is_done_at_once_and_owes_no_clock() {
        let mode = Mode::default().done(3_000, Figures::NONE, Mono(3_000), Motion::Reduced);
        assert_eq!(after_of(&mode), Some(done(3_000)));
        assert!(!mode.cooling(), "nothing moves");
    }

    #[test]
    fn only_an_idle_composer_that_is_not_editing_says_how_long_a_turn_took() {
        let edit = Mode::branch(editing()).done(1_000, Figures::NONE, Mono(1_000), Motion::Full);
        assert_eq!(
            (compose(&edit), after_of(&edit)),
            (Some(Compose::Branch(editing())), None),
            "an edit has the rule's words, and no turn's time beside it"
        );
        let run = running().done(1_000, Figures::NONE, Mono(1_000), Motion::Full);
        assert!(
            matches!(run, Mode::Running(_)),
            "a turn that began has them too: {run:?}"
        );
    }

    #[test]
    fn what_ends_what_the_rule_said_of_the_last_turn() {
        let said = || Mode::default().done(5_000, Figures::NONE, Mono(5_000), Motion::Reduced);
        for (what, mode) in [
            ("a new turn", said().begin(Mono(6_000)).0),
            ("an edit's end", said().without_edit()),
            ("another session", said().resumed().0),
        ] {
            assert_ne!(
                after_of(&mode),
                Some(done(5_000)),
                "{what} leaves no `done in` behind it: {mode:?}"
            );
        }
        assert_eq!(
            after_of(&key(said(), Key::char('a')).0),
            Some(done(5_000)),
            "typing is not an end: the words stay while the person writes the next message"
        );
    }

    fn finished_of(source: Source) -> Finished {
        let Mode::Running(mut run) = Mode::default().begin(Mono(1_000)).0 else {
            panic!("a turn begins running");
        };
        run.source = source;
        let (_, ending) = Mode::Running(run).end();
        match ending {
            Ending::Ran(finished) => *finished,
            Ending::Nothing => panic!("a running turn ends in a Finished"),
        }
    }

    #[test]
    fn only_a_live_turn_the_core_ended_done_has_a_time_to_say() {
        let live = Source::Live {
            echo: Echo::Settled,
        };
        let restored = Source::Restored {
            beneath: Beneath::Message,
        };
        let cut = Stop::Cut {
            why: "length".to_owned(),
        };
        assert_eq!(
            finished_of(live).done_in(&Stop::Done, Mono(15_000)),
            Some(14_000),
            "a live turn's own wall time"
        );
        for (what, stop, source) in [
            ("a stopped turn", Stop::Cancelled, live),
            ("a cut turn", cut.clone(), live),
            ("a restored turn", Stop::Done, restored),
            ("a restored cut turn", cut, restored),
        ] {
            assert_eq!(
                finished_of(source).done_in(&stop, Mono(15_000)),
                None,
                "{what} says nothing of how long it took"
            );
        }
    }
    #[test]
    fn the_run_says_whose_turn_it_is_and_the_wait_line_holds_its_eyes_still_on_the_persons() {
        // RE-PIN(2026-12-12): Replaces `status::a_wait_line_holds_the_ember_the_run_says_is_the_persons` (2026-12-10),
        // which passed the pulse in as an argument, so no change to who says it could fail it. Here the run is asked:
        // its pulse is the person's exactly while a card waits, and the line built from what its eyes say stands still
        // at every tick where the machine's move. From the held ember (`◉` at heat 5) to Gleed's eyes, narrowed to
        // slits in ash.
        use crate::status::{Awaited, Shown, wait_line};
        fn run_of(mode: &Mode) -> &Run {
            match mode {
                Mode::Running(run) => run,
                Mode::Idle { .. } => panic!("a turn runs in {mode:?}"),
            }
        }
        let palette = Palette::new(Theme::Dark, Depth::Ansi16);
        let line = |eyes: Eyes, tick: u64| {
            wait_line(
                &eyes.lead(Mono(tick * TICK_MS), Motion::Full, palette),
                Awaited::Decision(Shown::OnCard),
                0,
                Mono(tick * TICK_MS),
                Motion::Full,
                80,
                palette,
            )
        };
        let (deciding, _, _) = running().ask(card(1), Mono(0));
        assert_eq!(
            run_of(&deciding).pulse(),
            Pulse::Held,
            "a card waits for the person: it is their turn"
        );
        assert_eq!(
            run_of(&running()).pulse(),
            Pulse::Breathing,
            "a turn with no card is the machine's"
        );
        let stopped = {
            let Mode::Running(mut run) = deciding else {
                panic!("a turn runs");
            };
            run.interrupt();
            Mode::Running(run)
        };
        assert_eq!(
            run_of(&stopped).pulse(),
            Pulse::Breathing,
            "a stop drops the card, and the turn is the machine's again"
        );
        let waiting =
            run_of(&running().ask(card(1), Mono(0)).0).eyes(&Stream::default(), DoingRow::NotDrawn);
        assert_eq!(
            waiting,
            Eyes::Waiting,
            "the person's turn: the eyes are narrowed, and still"
        );
        let held: Vec<_> = (0..8).map(|tick| line(waiting, tick)).collect();
        assert!(
            held.iter().all(|line| line == &held[0]),
            "on the person's turn the line is the same at every tick: {held:?}"
        );
        assert_eq!(
            held[0].plain(),
            "▐▐ waiting for your answer 0s",
            "the eyes narrowed to slits, in ash"
        );
        let working = run_of(&running()).eyes(&Stream::default(), DoingRow::NotDrawn);
        assert_eq!(working, Eyes::Working, "the machine's turn: the eyes wink");
        let breathing: Vec<_> = (0..16).map(|tick| line(working, tick)).collect();
        assert!(
            breathing.iter().any(|line| line != &breathing[0]),
            "on the machine's they move: {breathing:?}"
        );
    }

    fn streamed() -> Stream {
        let mut tail = Stream::default();
        tail.push(
            "An answer so far",
            Layout {
                width: 80,
                rows: 24,
                budget: 5,
                palette: Palette::new(Theme::Dark, Depth::Ansi16),
            },
        );
        tail
    }

    fn running_tool(name: &str) -> Mode {
        let tool = RunningTool {
            id: 1,
            name: name.to_owned(),
            command: None,
            since: Mono(0),
            rewritten: None,
            filtered: None,
        };
        running().tool_started(tool, Mono(0)).0
    }

    fn retry_wait() -> WaitKind {
        WaitKind::Retry {
            attempt: 2,
            of: 5,
            after_ms: 2_000,
            why: RetryWhy::RateLimited,
        }
    }

    #[test]
    fn the_run_alone_says_what_its_eyes_show_in_every_state_it_can_be_in() {
        let eyes = |mode: &Mode, tail: &Stream| match mode {
            Mode::Running(run) => run.eyes(tail, DoingRow::NotDrawn),
            Mode::Idle { .. } => panic!("a turn runs in {mode:?}"),
        };
        let empty = Stream::default();
        let tail = streamed();
        assert!(
            !tail.shown().is_empty(),
            "the fixture shows a tail, so the ember is on it"
        );
        let tool = RunningTool {
            id: 1,
            name: "read".to_owned(),
            command: None,
            since: Mono(0),
            rewritten: None,
            filtered: None,
        };
        for kind in [
            WaitKind::FirstToken,
            WaitKind::Engine {
                reread: Tokens(14_000),
            },
            WaitKind::Tool {
                name: "shell".to_owned(),
            },
            retry_wait(),
            WaitKind::Summary,
        ] {
            let waiting = running().wait(kind.clone(), Mono(0), Mono(0)).0;
            for (what, tail) in [
                ("nothing else alive", &empty),
                ("the tail on screen", &tail),
            ] {
                assert_eq!(
                    eyes(&waiting, tail),
                    Eyes::Working,
                    "a free turn waiting on the core ({kind:?}) with {what}"
                );
            }
            let waiting = running_tool("shell").wait(kind, Mono(0), Mono(0)).0;
            assert_eq!(
                eyes(&waiting, &empty),
                Eyes::Working,
                "and with a tool running, as its line always carries the ember"
            );
        }
        assert_eq!(
            eyes(&running(), &empty),
            Eyes::Working,
            "nothing else alive: the rule's indicator is the one that moves"
        );
        assert_eq!(
            eyes(&running(), &tail),
            Eyes::Idle,
            "the tail carries the ember: the eyes are open and still"
        );
        assert_eq!(
            eyes(&running().thought("Look at the test.", Mono(0)).0, &empty),
            Eyes::Idle,
            "a thought carries it"
        );
        assert_eq!(
            eyes(&running().tool_started(tool, Mono(0)).0, &empty),
            Eyes::Idle,
            "a running tool carries it"
        );
        let (deciding, asked, _) = running().ask(card(1), Mono(0));
        assert_eq!(asked, Asked::Shown, "the card is up");
        for (what, tail) in [
            ("nothing else alive", &empty),
            ("the tail on screen", &tail),
        ] {
            assert_eq!(
                eyes(&deciding, tail),
                Eyes::Waiting,
                "a card waits with {what}: the eyes are narrowed to slits, still"
            );
        }
        let stopped = |mode: Mode| {
            let Mode::Running(mut run) = mode else {
                panic!("a turn runs");
            };
            run.interrupt();
            Mode::Running(run)
        };
        assert_eq!(
            eyes(&stopped(running()), &empty),
            Eyes::Failed,
            "a stop on its way: the eyes are shut, still"
        );
        assert_eq!(
            eyes(&stopped(running_tool("read")), &empty),
            Eyes::Failed,
            "with a tool still running"
        );
        assert_eq!(
            eyes(&stopped(deciding), &tail),
            Eyes::Failed,
            "and from a card: the stop drops it"
        );
    }
}
