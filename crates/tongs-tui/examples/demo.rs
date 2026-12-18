use crossterm::event::{self, Event, KeyCode as CtKey, KeyEventKind, KeyModifiers};
use std::fmt;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tongs_tui::{
    Buffer, Config, Depth, Edited, Effect, Engine, Held, Key, KeyCode, Keys, LeftOut, LogError,
    Mods, Mono, Motion, Msg, NodeId, Pacer, Price, Script, SessionCard, SessionId, ShellEnd, Stop,
    Theme, Tokens, TreeNode, TreeSnapshot, Ui, UiEvent, UiVerdict, copy_to_clipboard, decode,
    setup, teardown, view,
};

const BUNDLED_LOG: &str = include_str!("../demo/session.jsonl");

const TODO_LOGS: [(&str, &str); 6] = [
    ("live", include_str!("../demo/todo-live.jsonl")),
    ("stopped", include_str!("../demo/todo-stopped.jsonl")),
    ("left", include_str!("../demo/todo-left.jsonl")),
    ("carried", include_str!("../demo/todo-carried.jsonl")),
    ("all-done", include_str!("../demo/todo-all-done.jsonl")),
    ("slash", include_str!("../demo/todo-slash.jsonl")),
];
const FRAME_MS: u64 = 16;

const KEYS: Keys = Keys::Legacy;

#[derive(Debug)]
enum DemoError {
    Usage(String),
    Io(io::Error),
    Log(LogError),
}

impl fmt::Display for DemoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DemoError::Usage(message) => write!(f, "usage: {message}"),
            DemoError::Io(err) => write!(f, "terminal: {err}"),
            DemoError::Log(err) => write!(f, "{err}"),
        }
    }
}

impl From<io::Error> for DemoError {
    fn from(err: io::Error) -> DemoError {
        DemoError::Io(err)
    }
}

impl From<LogError> for DemoError {
    fn from(err: LogError) -> DemoError {
        DemoError::Log(err)
    }
}

#[derive(Debug)]
struct Args {
    log: Option<String>,
    speed: u64,
    theme: Theme,
    depth: Depth,
    motion: Motion,
    todo: Option<&'static str>,
    frame_time: bool,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Args, DemoError> {
    let mut parsed = Args {
        log: None,
        speed: 100,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
        todo: None,
        frame_time: false,
    };
    let mut args = args;
    while let Some(flag) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| DemoError::Usage(format!("{name} needs a value")))
        };
        match flag.as_str() {
            "--log" => parsed.log = Some(value("--log")?),
            "--speed" => {
                parsed.speed = value("--speed")?.parse().map_err(|_| {
                    DemoError::Usage("--speed is a whole percent, such as 100 or 400".to_owned())
                })?;
            }
            "--theme" => {
                parsed.theme = match value("--theme")?.as_str() {
                    "dark" => Theme::Dark,
                    "light" => Theme::Light,
                    other => {
                        return Err(DemoError::Usage(format!(
                            "--theme is dark or light, not {other}"
                        )));
                    }
                };
            }
            "--depth" => {
                parsed.depth = match value("--depth")?.as_str() {
                    "true" => Depth::TrueColor,
                    "256" => Depth::Ansi256,
                    "16" => Depth::Ansi16,
                    other => {
                        return Err(DemoError::Usage(format!(
                            "--depth is true, 256 or 16, not {other}"
                        )));
                    }
                };
            }
            "--reduced-motion" => parsed.motion = Motion::Reduced,
            "--todo" => parsed.todo = Some(todo_log(&value("--todo")?)?),
            "--frame-time" => parsed.frame_time = true,
            other => return Err(DemoError::Usage(format!("unknown argument {other}"))),
        }
    }
    Ok(parsed)
}

fn main() -> ExitCode {
    let result = parse_args(std::env::args().skip(1)).and_then(|args| {
        if args.frame_time {
            measure(&mut io::stdout().lock())
        } else {
            play(&args)
        }
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let code = match err {
                DemoError::Usage(_) => 64,
                DemoError::Log(_) => 65,
                DemoError::Io(_) => 74,
            };
            if writeln!(io::stderr(), "demo: {err}").is_err() {
                return ExitCode::from(74);
            }
            ExitCode::from(code)
        }
    }
}

struct RawMode;

impl RawMode {
    fn enter() -> io::Result<RawMode> {
        crossterm::terminal::enable_raw_mode()?;
        Ok(RawMode)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        drop(crossterm::terminal::disable_raw_mode());
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the terminal library has a key for every function and media key; the demo uses the dozen the UI knows"
)]
fn convert_key(code: CtKey, modifiers: KeyModifiers) -> Option<Key> {
    let code = match code {
        CtKey::Char(c) => KeyCode::Char(c),
        CtKey::Enter => KeyCode::Enter,
        CtKey::Tab => KeyCode::Tab,
        CtKey::Backspace => KeyCode::Backspace,
        CtKey::Delete => KeyCode::Delete,
        CtKey::Left => KeyCode::Left,
        CtKey::Right => KeyCode::Right,
        CtKey::Up => KeyCode::Up,
        CtKey::Down => KeyCode::Down,
        CtKey::Home => KeyCode::Home,
        CtKey::End => KeyCode::End,
        CtKey::PageUp => KeyCode::PageUp,
        CtKey::PageDown => KeyCode::PageDown,
        CtKey::Esc => KeyCode::Esc,
        _ => return None,
    };
    let mods = Mods {
        shift: modifiers.contains(KeyModifiers::SHIFT),
        ctrl: modifiers.contains(KeyModifiers::CONTROL),
        alt: modifiers.contains(KeyModifiers::ALT),
    };
    Some(Key { code, mods })
}

fn read_input(tx: &mpsc::Sender<(Msg, Instant)>) {
    while let Ok(event) = event::read() {
        let msg = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                convert_key(key.code, key.modifiers).map(Msg::Key)
            }
            Event::Paste(text) => Some(Msg::Paste { text }),
            Event::Resize(cols, rows) => Some(Msg::Resize { cols, rows }),
            Event::FocusGained => Some(Msg::Focus { focused: true }),
            Event::FocusLost => Some(Msg::Focus { focused: false }),
            Event::Key(_) | Event::Mouse(_) => None,
        };
        if let Some(msg) = msg
            && tx.send((msg, Instant::now())).is_err()
        {
            return;
        }
    }
}

fn mono_at(start: Instant, speed: u64, at: Instant) -> Mono {
    Mono(
        u64::try_from(at.saturating_duration_since(start).as_millis())
            .unwrap_or(u64::MAX)
            .saturating_mul(speed)
            / 100,
    )
}

fn handle(effect: Effect, scripted: bool, ui: &mut Ui, out: &mut impl Write) -> io::Result<bool> {
    let mut pending = std::collections::VecDeque::from([(effect, scripted)]);
    while let Some((effect, scripted)) = pending.pop_front() {
        let answer = match effect {
            Effect::Quit => return Ok(true),
            Effect::Bell
            | Effect::Notice(_)
            | Effect::ListSessions
            | Effect::ListMcp
            | Effect::ListMemory
            | Effect::ListSkills
            | Effect::ListHooks
            | Effect::TrustProjectHooks { .. }
            | Effect::UntrustProjectHooks
            | Effect::ListStats
            | Effect::ListServer
            | Effect::Jobs { .. }
            | Effect::JobTail { .. }
            | Effect::Background
            | Effect::Compact
            | Effect::NewSession
            | Effect::CycleMode
            | Effect::SetMode { .. } => {
                out.write_all(b"\x07")?;
                Vec::new()
            }
            Effect::Copy { text } => {
                out.write_all(&copy_to_clipboard(&text))?;
                Vec::new()
            }
            Effect::OpenTree => ui.apply(Msg::Key(Key::ctrl('t'))),
            _ if scripted => Vec::new(),
            Effect::OpenEditor { .. } => ui.apply(Msg::Event(UiEvent::Edited {
                edited: Edited::Kept {
                    reason: "no_editor: the demo has no editor to open".to_owned(),
                    next_step: "run tongs chat, which opens $VISUAL or $EDITOR".to_owned(),
                },
            })),
            Effect::ListFiles => ui.apply(Msg::Event(UiEvent::FilesFailed {
                reason: "the demo has no work folder to list".to_owned(),
            })),
            Effect::Submit { text } | Effect::Edit { text, .. } => {
                ui.apply(Msg::Event(UiEvent::TextDelta {
                    text: format!("(demo) you sent: {text}"),
                }));
                ui.apply(Msg::Event(UiEvent::TurnEnded { stop: Stop::Done }))
            }
            Effect::Shell { command } => {
                ui.apply(Msg::Event(UiEvent::ShellRan {
                    command,
                    end: ShellEnd::Exited { code: 0 },
                    output: "(demo) this stand-in host runs no commands\n".to_owned(),
                }));
                ui.apply(Msg::Event(UiEvent::TurnEnded { stop: Stop::Done }))
            }
            Effect::SwitchEngine { name } => ui.apply(Msg::Event(UiEvent::Refusal {
                reason: format!("connect_failed: {name}: the demo has no engines to move to"),
                next_step: "the chat stays on the demo engine".to_owned(),
            })),
            Effect::Interrupt => ui.apply(Msg::Event(UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            })),
            Effect::Decide { .. }
            | Effect::EditTodo { .. }
            | Effect::ListConfig
            | Effect::Set { .. }
            | Effect::SwitchTo { .. }
            | Effect::Resume { .. }
            | Effect::Redraw => Vec::new(),
        };
        pending.extend(answer.into_iter().map(|effect| (effect, false)));
    }
    Ok(false)
}

fn todo_log(state: &str) -> Result<&'static str, DemoError> {
    TODO_LOGS
        .iter()
        .find(|(name, _)| *name == state)
        .map(|(_, log)| *log)
        .ok_or_else(|| {
            DemoError::Usage(format!(
                "--todo is one of {}, not {state}",
                TODO_LOGS
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })
}

fn play(args: &Args) -> Result<(), DemoError> {
    let from_path = match &args.log {
        Some(path) => Some(std::fs::read_to_string(path)?),
        None => None,
    };
    let log = match (&from_path, args.todo) {
        (Some(_), Some(_)) => {
            return Err(DemoError::Usage(
                "--log and --todo each say which session to play; give one".to_owned(),
            ));
        }
        (Some(text), None) => text.as_str(),
        (None, Some(log)) => log,
        (None, None) => BUNDLED_LOG,
    };
    play_log(args, log)
}

fn play_log(args: &Args, log: &str) -> Result<(), DemoError> {
    let mut script = Script::new(decode(log)?, args.speed);
    let (cols, rows) = crossterm::terminal::size()?;
    let mut ui = Ui::new(Config {
        cols,
        rows,
        theme: args.theme,
        depth: args.depth,
        motion: args.motion,
        keys: KEYS,
    });
    let mut out = io::stdout().lock();
    let _raw = RawMode::enter()?;
    out.write_all(&setup(KEYS))?;
    out.flush()?;
    let (tx, rx) = mpsc::channel::<(Msg, Instant)>();
    std::thread::spawn(move || read_input(&tx));
    let start = Instant::now();
    let mut pacer = Pacer::new(FRAME_MS);
    let mut carry: Option<(Msg, Instant)> = None;
    loop {
        let now = mono_at(start, args.speed, Instant::now());
        let read = carry
            .take()
            .into_iter()
            .chain(std::iter::from_fn(|| rx.try_recv().ok()))
            .map(|(msg, at)| (msg, mono_at(start, args.speed, at)));
        let effects = pacer.pass(&mut ui, &mut script, now, read);
        let mut quit = false;
        for (effect, scripted) in effects {
            quit |= handle(effect, scripted, &mut ui, &mut out)?;
        }
        if quit {
            break;
        }
        if let Some(bytes) = pacer.frame(&mut ui, now) {
            out.write_all(&bytes)?;
            out.flush()?;
        }
        carry = match pacer.sleep(&ui, &script, now) {
            Some(ms) => match rx.recv_timeout(Duration::from_millis(ms.max(1))) {
                Ok(read) => Some(read),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(read) => Some(read),
                Err(_) => break,
            },
        };
    }
    out.write_all(&ui.finish())?;
    out.write_all(&teardown(KEYS))?;
    out.flush()?;
    Ok(())
}

const BLOCKS: [&str; 6] = [
    "A paragraph of ordinary prose, long enough that it wraps on a terminal of any width and carries a few **strong** words, some `inline code` and a [link](https://example.com/page) so the renderer has real work.\n\n",
    "- first item of a list that has enough words in it to wrap around once\n- second item\n- third item with `code`\n\n",
    "```rust\nfn scan(src: &str) -> Result<Vec<Item>, Error> {\n    let mut items = Vec::new();\n    for line in src.lines() {\n        items.push(parse(line)?);\n    }\n    Ok(items)\n}\n```\n\n",
    "## A heading\n\n",
    "한글로 쓴 문단도 섞여 있습니다. 두 칸을 차지하는 글자가 줄바꿈 경계에서도 잘리지 않아야 하고, 한 글자씩 도착해도 같은 줄이 나와야 합니다.\n\n",
    "> A quoted remark that continues for a little while so that the gutter and the hanging indent both show up.\n\n",
];

fn deltas(tokens: usize) -> Vec<String> {
    let mut text = String::new();
    let mut i = 0usize;
    while text.len() < tokens * 4 {
        text.push_str(BLOCKS.get(i % BLOCKS.len()).copied().unwrap_or(""));
        i += 1;
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    for index in text.char_indices().map(|(index, _)| index) {
        if index - start >= 4 {
            out.push(text.get(start..index).unwrap_or("").to_owned());
            start = index;
        }
    }
    out.push(text.get(start..).unwrap_or("").to_owned());
    out
}

fn median_and_p99(samples: &mut [u128]) -> (u128, u128) {
    samples.sort_unstable();
    let at = |q: usize| {
        samples
            .get((samples.len() * q / 100).min(samples.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0)
    };
    (at(50), at(99))
}

fn measure(out: &mut impl Write) -> Result<(), DemoError> {
    const RUNS: usize = 2000;
    const TOKEN_BYTES: usize = 4;
    let config = Config {
        cols: 100,
        rows: 30,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
        keys: KEYS,
    };
    let mut ui = Ui::new(config);
    ui.apply(Msg::Event(UiEvent::TurnStarted));
    let all = deltas(100_000);
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    writeln!(
        out,
        "build: {build}; arch: {}; cores: {cores}",
        std::env::consts::ARCH
    )?;
    writeln!(
        out,
        "terminal 100x30; {} deltas of about {TOKEN_BYTES} bytes; the transcript lives in the scrollback, the state holds the open block",
        all.len()
    )?;
    writeln!(
        out,
        "{:>9} {:>10} {:>10} {:>12} {:>14} {:>20} {:>10}",
        "tokens", "view p50", "view p99", "frame p50", "apply mean", "apply+render mean", "frames"
    )?;
    let mut buf = Buffer::new(100, 30);
    let (mut applying, mut applying_and_rendering) = (0u128, 0u128);
    let (mut applied, mut frames_written, mut streamed, mut clock_ms) =
        (0u128, 0usize, 0usize, 0u64);
    let mut checkpoints = [1_000usize, 10_000, 100_000].into_iter().peekable();
    for delta in &all {
        let t = Instant::now();
        ui.apply(Msg::Event(UiEvent::TextDelta {
            text: delta.clone(),
        }));
        applying += t.elapsed().as_nanos();
        let written = ui.render();
        applying_and_rendering += t.elapsed().as_nanos();
        applied += 1;
        streamed += delta.len();
        frames_written += usize::from(!written.is_empty());
        let Some(&target) = checkpoints
            .peek()
            .filter(|target| streamed >= *target * TOKEN_BYTES)
        else {
            continue;
        };
        checkpoints.next();
        let (mut views, mut frames) = (Vec::with_capacity(RUNS), Vec::with_capacity(RUNS));
        for _ in 0..RUNS {
            let t = Instant::now();
            let frame = view(ui.state(), &mut buf);
            views.push(t.elapsed().as_nanos());
            if frame.rows == 0 {
                return Err(DemoError::Usage("the view drew no rows".to_owned()));
            }
            clock_ms += 160;
            let t = Instant::now();
            ui.apply(Msg::Tick { at: Mono(clock_ms) });
            let written = ui.render();
            frames.push(t.elapsed().as_nanos());
            if written.is_empty() {
                return Err(DemoError::Usage(
                    "a tick changed nothing on screen".to_owned(),
                ));
            }
        }
        let (v50, v99) = median_and_p99(&mut views);
        let (f50, _) = median_and_p99(&mut frames);
        writeln!(
            out,
            "{target:>9} {:>7} us {:>7} us {:>9} us {:>11} ns {:>17} ns {frames_written:>10}",
            v50 / 1000,
            v99 / 1000,
            f50 / 1000,
            applying / applied.max(1),
            applying_and_rendering / applied.max(1)
        )?;
    }
    measure_moments(config, out)
}

fn big_tree(count: u64) -> TreeSnapshot {
    let nodes = (1..=count)
        .map(|id| TreeNode {
            id: NodeId(id),
            parent: (id > 1).then(|| NodeId(if id % 7 == 0 { id / 2 } else { id - 1 })),
            label: format!("turn {id} of a long session"),
            turn: u32::try_from(id).unwrap_or(u32::MAX),
            tokens: Some(Tokens(id * 1_300)),
            price: Price {
                reread: Some(Tokens(if id % 3 == 0 { id * 400 } else { 0 })),
                kept: None,
                seconds: (id % 3 == 0).then_some(3),
            },
            prompt: Some(format!("prompt {id}")),
        })
        .collect();
    TreeSnapshot {
        nodes,
        active: NodeId(count),
    }
}

fn measure_deep(config: Config, buf: &mut Buffer, out: &mut impl Write) -> Result<(), DemoError> {
    let mut deep = Ui::new(config);
    deep.apply(Msg::Event(UiEvent::TreeChanged {
        tree: big_tree(200),
    }));
    deep.apply(Msg::Event(UiEvent::TurnStarted));
    deep.apply(Msg::Event(UiEvent::TextDelta {
        text: "Working through the parser.".to_owned(),
    }));
    deep.render();
    let (v50, v99) = time_view(&deep, buf);
    let mut clock = 0u64;
    let mut frames: Vec<u128> = (0..RUNS)
        .map(|_| {
            clock += 80;
            let t = Instant::now();
            deep.apply(Msg::Tick { at: Mono(clock) });
            deep.render();
            t.elapsed().as_nanos()
        })
        .collect();
    let (f50, _) = median_and_p99(&mut frames);
    writeln!(
        out,
        "{:>24} {:>7} us {:>7} us {:>9} us",
        "working, 200-turn tree",
        v50 / 1000,
        v99 / 1000,
        f50 / 1000
    )?;
    Ok(())
}

const RUNS: usize = 2000;

fn time_view(ui: &Ui, buf: &mut Buffer) -> (u128, u128) {
    let mut samples: Vec<u128> = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            view(ui.state(), buf);
            t.elapsed().as_nanos()
        })
        .collect();
    median_and_p99(&mut samples)
}

fn measure_menu(
    config: Config,
    buf: &mut Buffer,
    out: &mut impl Write,
    label: &str,
    line: &str,
    engines: usize,
) -> Result<(), DemoError> {
    let mut menu = Ui::new(config);
    menu.apply(Msg::Event(UiEvent::Opened {
        model: "model q4".to_owned(),
        engine: "bloomery".to_owned(),
        folder: "~/src/project".to_owned(),
        held: Held::Empty,
    }));
    if engines > 0 {
        menu.apply(Msg::Event(UiEvent::Engines {
            engines: (1..=engines)
                .map(|id| Engine {
                    name: format!("engine-{id}"),
                })
                .collect(),
            chosen: None,
        }));
    }
    for c in line.chars() {
        menu.apply(Msg::Key(Key::plain(KeyCode::Char(c))));
    }
    menu.apply(Msg::Key(Key::plain(KeyCode::Enter)));
    menu.render();
    let (v50, v99) = time_view(&menu, buf);
    let mut frames: Vec<u128> = (0..RUNS)
        .map(|i| {
            let t = Instant::now();
            menu.apply(Msg::Key(Key::plain(if i % 12 < 6 {
                KeyCode::Down
            } else {
                KeyCode::Up
            })));
            menu.render();
            t.elapsed().as_nanos()
        })
        .collect();
    let (f50, _) = median_and_p99(&mut frames);
    writeln!(
        out,
        "{:>24} {:>7} us {:>7} us {:>9} us",
        label,
        v50 / 1000,
        v99 / 1000,
        f50 / 1000
    )?;
    Ok(())
}

fn measure_moments(config: Config, out: &mut impl Write) -> Result<(), DemoError> {
    let mut buf = Buffer::new(config.cols, config.rows);
    writeln!(
        out,
        "{:>24} {:>10} {:>10} {:>12}",
        "moment", "view p50", "view p99", "frame p50"
    )?;
    let mut tree = Ui::new(config);
    tree.apply(Msg::Event(UiEvent::TreeChanged {
        tree: big_tree(200),
    }));
    tree.apply(Msg::Key(Key::ctrl('t')));
    tree.render();
    let (v50, v99) = time_view(&tree, &mut buf);
    let mut frames: Vec<u128> = (0..RUNS)
        .map(|i| {
            let t = Instant::now();
            tree.apply(Msg::Key(Key::plain(if i % 2 == 0 {
                KeyCode::Up
            } else {
                KeyCode::Down
            })));
            tree.render();
            t.elapsed().as_nanos()
        })
        .collect();
    let (f50, _) = median_and_p99(&mut frames);
    writeln!(
        out,
        "{:>24} {:>7} us {:>7} us {:>9} us",
        "tree overlay, 200 nodes",
        v50 / 1000,
        v99 / 1000,
        f50 / 1000
    )?;
    measure_deep(config, &mut buf, out)?;
    measure_menu(config, &mut buf, out, "/mode menu, moving", "/mode", 0)?;
    measure_menu(
        config,
        &mut buf,
        out,
        "/model menu, 12 engines",
        "/model",
        12,
    )?;
    let mut list = Ui::new(config);
    list.apply(Msg::Event(UiEvent::SessionsListed {
        sessions: (1..=50)
            .map(|id| SessionCard {
                id: SessionId(id),
                title: format!("session {id} with a title of some length"),
                folder: "~/src/project".to_owned(),
                model: "model q4".to_owned(),
                age_secs: id * 3_600,
                turns: 12,
                tokens: Some(Tokens(id * 2_000)),
                price: Price::default(),
            })
            .collect(),
        left_out: LeftOut::default(),
    }));
    list.render();
    let (v50, v99) = time_view(&list, &mut buf);
    writeln!(
        out,
        "{:>24} {:>7} us {:>7} us {:>12}",
        "session list, 50 cards",
        v50 / 1000,
        v99 / 1000,
        "-"
    )?;
    let mut meter = Ui::new(config);
    let (mut clock, mut frames, mut views) = (0u64, Vec::new(), Vec::new());
    for _ in 0..200 {
        meter.apply(Msg::Event(UiEvent::TurnStarted));
        meter.apply(Msg::Event(UiEvent::TextDelta {
            text: "Done.".to_owned(),
        }));
        meter.apply(Msg::Event(UiEvent::Usage {
            reused: Some(Tokens(41_200)),
            reread: Some(Tokens(312)),
            verdict: Some(UiVerdict::Met),
        }));
        meter.apply(Msg::Event(UiEvent::TurnEnded { stop: Stop::Done }));
        meter.render();
        while meter.tick_interval().is_some() {
            clock += 80;
            let t = Instant::now();
            meter.apply(Msg::Tick { at: Mono(clock) });
            meter.render();
            frames.push(t.elapsed().as_nanos());
            let t = Instant::now();
            view(meter.state(), &mut buf);
            views.push(t.elapsed().as_nanos());
        }
    }
    let (v50, v99) = median_and_p99(&mut views);
    let (f50, _) = median_and_p99(&mut frames);
    writeln!(
        out,
        "{:>24} {:>7} us {:>7} us {:>9} us",
        "meter filling, per tick",
        v50 / 1000,
        v99 / 1000,
        f50 / 1000
    )?;
    Ok(())
}
