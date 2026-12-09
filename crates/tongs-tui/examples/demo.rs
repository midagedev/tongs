//! The demo runtime: plays a recorded session in a real terminal and measures the view.
//!
//! This is the only place in the crate with terminal I/O and a clock. The library is pure (messages in, bytes out);
//! everything impure is here, and thin:
//!
//! - **Input never waits for output.** A thread reads the terminal and sends messages down a channel; the main loop
//!   applies every message that has arrived before it draws, so a slow terminal delays the picture and not the keys.
//! - **One frame at most every 16 ms**, and one write per frame (the presenter wraps it in a synchronized update).
//! - **One clock.** The main loop reads it once per turn of the loop; the UI only ever sees the ticks it is sent.
//!
//! ```text
//! cargo run --release --example demo                      # play the bundled session, then type to it
//! cargo run --release --example demo -- --log my.jsonl --speed 200 --theme light --depth 16 --reduced-motion
//! cargo run --release --example demo -- --frame-time      # no terminal: time `view` on a 100k-token transcript
//! ```
//!
//! Keys: type and press Enter to send (Alt-Enter or Ctrl-J adds a line), Ctrl-T opens the tree, Ctrl-Y copies the
//! last answer, Ctrl-C interrupts or quits.

use crossterm::event::{self, Event, KeyCode as CtKey, KeyEventKind, KeyModifiers};
use std::fmt;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tongs_tui::{
    Buffer, Config, Depth, Effect, Key, KeyCode, LogError, Mods, Mono, Motion, Msg, Pacer, Theme,
    Ui, UiEvent, copy_to_clipboard, decode, setup, teardown, view,
};

const BUNDLED_LOG: &str = include_str!("../demo/session.jsonl");
const FRAME_MS: u64 = 16;

#[derive(Debug)]
enum DemoError {
    /// The command line is not one this example accepts.
    Usage(String),
    /// The terminal or an output failed.
    Io(io::Error),
    /// The log is damaged.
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
    /// Playback speed in percent of real time.
    speed: u64,
    theme: Theme,
    depth: Depth,
    motion: Motion,
    frame_time: bool,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Args, DemoError> {
    let mut parsed = Args {
        log: None,
        speed: 100,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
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
            // Nothing sensible is left to do if even stderr is gone.
            if writeln!(io::stderr(), "demo: {err}").is_err() {
                return ExitCode::from(74);
            }
            ExitCode::from(code)
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Playing a session in a terminal.

/// Raw mode for as long as the guard lives.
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

/// Reads the terminal until the main loop is gone. It does nothing but translate and send.
fn read_input(tx: &mpsc::Sender<Msg>) {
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
            && tx.send(msg).is_err()
        {
            return;
        }
    }
}

fn clock(start: Instant, speed: u64) -> Mono {
    Mono(
        u64::try_from(start.elapsed().as_millis())
            .unwrap_or(u64::MAX)
            .saturating_mul(speed)
            / 100,
    )
}

/// What the demo does about an effect: it has no engine, so a sent text is answered with an echo.
fn handle(effect: Effect, ui: &mut Ui, out: &mut impl Write) -> io::Result<bool> {
    match effect {
        Effect::Quit => return Ok(true),
        Effect::Bell => out.write_all(b"\x07")?,
        Effect::Copy { text } => out.write_all(&copy_to_clipboard(&text))?,
        Effect::Submit { text } => {
            ui.apply(Msg::Event(UiEvent::TextDelta {
                text: format!("(demo) you sent: {text}"),
            }));
            ui.apply(Msg::Event(UiEvent::TurnEnded));
        }
        Effect::Interrupt => {
            ui.apply(Msg::Event(UiEvent::TurnEnded));
        }
        Effect::Decide { .. } | Effect::SwitchTo { .. } => {}
    }
    Ok(false)
}

/// How long the loop may sleep: until a frame, a tick or the next scripted message is due.
fn sleep_for(
    pacer: &Pacer,
    ui: &Ui,
    now: Mono,
    next_script: Option<&Msg>,
    speed: u64,
) -> Option<u64> {
    let script = match next_script {
        Some(Msg::Tick { at }) => Some(at.since(now).saturating_mul(100) / speed.max(1)),
        Some(_) => Some(0),
        None => None,
    };
    let own = pacer.wait(
        now,
        if next_script.is_none() {
            ui.tick_interval()
        } else {
            None
        },
    );
    match (script, own) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn play(args: &Args) -> Result<(), DemoError> {
    let log = match &args.log {
        Some(path) => std::fs::read_to_string(path)?,
        None => BUNDLED_LOG.to_owned(),
    };
    let mut script = decode(&log)?.into_iter().peekable();
    let (cols, rows) = crossterm::terminal::size()?;
    let mut ui = Ui::new(Config {
        cols,
        rows,
        theme: args.theme,
        depth: args.depth,
        motion: args.motion,
    });
    let mut out = io::stdout().lock();
    let _raw = RawMode::enter()?;
    out.write_all(&setup())?;
    out.flush()?;
    let (tx, rx) = mpsc::channel::<Msg>();
    std::thread::spawn(move || read_input(&tx));
    let start = Instant::now();
    let mut pacer = Pacer::new(FRAME_MS);
    let mut carry: Option<Msg> = None;
    loop {
        let now = clock(start, args.speed);
        let mut effects = Vec::new();
        while let Some(next) = script.peek() {
            if matches!(next, Msg::Tick { at } if *at > now) {
                break;
            }
            if let Some(msg) = script.next() {
                effects.extend(ui.apply(msg));
                pacer.mark_dirty();
            }
        }
        for msg in carry
            .take()
            .into_iter()
            .chain(std::iter::from_fn(|| rx.try_recv().ok()))
        {
            effects.extend(ui.apply(msg));
            pacer.mark_dirty();
        }
        if script.peek().is_none() && pacer.tick_due(now, ui.tick_interval()) {
            ui.apply(Msg::Tick { at: now });
            pacer.ticked(now);
            pacer.mark_dirty();
        }
        let mut quit = false;
        for effect in effects {
            quit |= handle(effect, &mut ui, &mut out)?;
        }
        if quit {
            // Leave now: the wait below blocks on input, and a quit that waits for one more key is no quit.
            break;
        }
        if pacer.frame_due(now) {
            out.write_all(&ui.render())?;
            out.flush()?;
            pacer.presented(now);
        }
        let wait = sleep_for(&pacer, &ui, now, script.peek(), args.speed);
        carry = match wait {
            Some(ms) => match rx.recv_timeout(Duration::from_millis(ms.max(1))) {
                Ok(msg) => Some(msg),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => break,
            },
        };
    }
    out.write_all(&ui.finish())?;
    out.write_all(&teardown())?;
    out.flush()?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Timing `view`.

const BLOCKS: [&str; 6] = [
    "A paragraph of ordinary prose, long enough that it wraps on a terminal of any width and carries a few **strong** words, some `inline code` and a [link](https://example.com/page) so the renderer has real work.\n\n",
    "- first item of a list that has enough words in it to wrap around once\n- second item\n- third item with `code`\n\n",
    "```rust\nfn scan(src: &str) -> Result<Vec<Item>, Error> {\n    let mut items = Vec::new();\n    for line in src.lines() {\n        items.push(parse(line)?);\n    }\n    Ok(items)\n}\n```\n\n",
    "## A heading\n\n",
    "한글로 쓴 문단도 섞여 있습니다. 두 칸을 차지하는 글자가 줄바꿈 경계에서도 잘리지 않아야 하고, 한 글자씩 도착해도 같은 줄이 나와야 합니다.\n\n",
    "> A quoted remark that continues for a little while so that the gutter and the hanging indent both show up.\n\n",
];

/// Source text of about `tokens` tokens (4 bytes each), as the model would send it: deltas of one token, which fall
/// anywhere in a word or a markup run.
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

/// Streams 100k tokens into a 100 by 30 terminal and times `view` and a whole frame (a tick, the view and the
/// presenter's diff) at 1k, 10k and 100k tokens.
fn measure(out: &mut impl Write) -> Result<(), DemoError> {
    const RUNS: usize = 2000;
    const TOKEN_BYTES: usize = 4;
    let config = Config {
        cols: 100,
        rows: 30,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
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
        "{:>9} {:>10} {:>10} {:>12} {:>14} {:>10}",
        "tokens", "view p50", "view p99", "frame p50", "reduce mean", "frames"
    )?;
    let mut buf = Buffer::new(100, 30);
    let (mut spent, mut applied, mut frames_written, mut streamed, mut clock_ms) =
        (0u128, 0u128, 0usize, 0usize, 0u64);
    let mut checkpoints = [1_000usize, 10_000, 100_000].into_iter().peekable();
    for delta in &all {
        let t = Instant::now();
        ui.apply(Msg::Event(UiEvent::TextDelta {
            text: delta.clone(),
        }));
        spent += t.elapsed().as_nanos();
        applied += 1;
        streamed += delta.len();
        frames_written += usize::from(!ui.render().is_empty());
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
            "{target:>9} {:>7} us {:>7} us {:>9} us {:>11} ns {frames_written:>10}",
            v50 / 1000,
            v99 / 1000,
            f50 / 1000,
            spent / applied.max(1)
        )?;
    }
    Ok(())
}
