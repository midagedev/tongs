#![forbid(unsafe_code)]

mod args;
mod file;

use std::ffi::OsString;
use std::fmt;
use std::future::pending;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use tokio::sync::oneshot;
use tongs_fake::{FakeError, FakeServer, Reply};

use crate::args::{ArgError, Command, Serve};
use crate::file::FileError;

#[derive(Debug)]
enum Failure {
    Usage(ArgError),
    Unreadable { script: PathBuf, source: io::Error },
    BadScript { script: PathBuf, source: FileError },
    Runtime(io::Error),
    Signals(io::Error),
    Stdin(io::Error),
    Server(FakeError),
    Output(io::Error),
}

impl Failure {
    // PIN(2026-12-21): design values, the sysexits numbers `tongs` gives the same causes (`tongs-cli/src/exit.rs`).
    const fn code(&self) -> u8 {
        match self {
            Self::Usage(_) => 64,
            Self::BadScript { .. } => 65,
            Self::Unreadable { .. } => 66,
            Self::Server(_) => 69,
            Self::Runtime(_) | Self::Signals(_) | Self::Stdin(_) => 70,
            Self::Output(_) => 74,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(error) => write!(f, "{error}"),
            Self::Unreadable { script, source } => write!(
                f,
                "script_unreadable: cannot read {}: {source} — give --script a file that exists",
                script.display()
            ),
            Self::BadScript { script, source } => {
                write!(f, "bad_script: {}: {source}", script.display())
            }
            Self::Runtime(source) => write!(
                f,
                "no_runtime: the async runtime did not start: {source} — run it again"
            ),
            Self::Signals(source) => write!(
                f,
                "no_signals: cannot listen for SIGINT and SIGTERM: {source} — run it again"
            ),
            Self::Stdin(source) => write!(
                f,
                "no_stdin_watch: cannot start the thread that reads standard input: {source} — run it without --until-stdin-eof"
            ),
            Self::Server(error) => write!(f, "{error}"),
            Self::Output(source) => write!(
                f,
                "no_output: cannot write the address to standard output: {source} — give it an open standard output"
            ),
        }
    }
}

#[cfg(unix)]
struct Signals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    fn new() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn next(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
    }
}

#[cfg(not(unix))]
struct Signals;

#[cfg(not(unix))]
impl Signals {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the Unix listener, which can fail"
    )]
    fn new() -> io::Result<Self> {
        Ok(Self)
    }

    async fn next(&mut self) {
        if tokio::signal::ctrl_c().await.is_err() {
            pending::<()>().await;
        }
    }
}

fn stdin_end() -> io::Result<oneshot::Receiver<()>> {
    let (ended, end) = oneshot::channel();
    std::thread::Builder::new()
        .name("stdin".to_owned())
        .spawn(move || {
            // WHY: a read error ends the wait as the end of input does: nobody holds the other end either way.
            io::copy(&mut io::stdin().lock(), &mut io::sink()).ok();
            // WHY: a closed receiver means the server is already stopping.
            ended.send(()).ok();
        })?;
    Ok(end)
}

async fn stdin_ended(end: Option<oneshot::Receiver<()>>) {
    match end {
        // WHY: a dropped sender is a reader thread that is gone, which is the end of the input it read.
        Some(end) => drop(end.await),
        None => pending().await,
    }
}

async fn serve(serve: Serve, replies: Vec<Reply>, out: &mut impl Write) -> Result<(), Failure> {
    let mut signals = Signals::new().map_err(Failure::Signals)?;
    let end = if serve.until_stdin_eof {
        Some(stdin_end().map_err(Failure::Stdin)?)
    } else {
        None
    };
    let mut builder = FakeServer::builder(serve.profile)
        .replies(replies)
        .without_texts();
    if let Some(port) = serve.port {
        builder = builder.port(port);
    }
    if serve.looped {
        builder = builder.looped();
    }
    let server = builder.start().await.map_err(Failure::Server)?;
    writeln!(out, "{}", server.url())
        .and_then(|()| out.flush())
        .map_err(Failure::Output)?;
    let told_to_end = async {
        tokio::select! {
            () = signals.next() => {}
            () = stdin_ended(end) => {}
        }
    };
    server
        .shutdown_after(told_to_end)
        .await
        .map_err(Failure::Server)
}

fn run(arguments: &[OsString], out: &mut impl Write) -> Result<(), Failure> {
    let serving = match args::parse(arguments).map_err(Failure::Usage)? {
        Command::Help => {
            return out
                .write_all(args::HELP.as_bytes())
                .map_err(Failure::Output);
        }
        Command::Serve(serving) => serving,
    };
    let text = std::fs::read_to_string(&serving.script).map_err(|source| Failure::Unreadable {
        script: serving.script.clone(),
        source,
    })?;
    let replies = file::replies(&text).map_err(|source| Failure::BadScript {
        script: serving.script.clone(),
        source,
    })?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?
        .block_on(serve(serving, replies, out))
}

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    match run(&arguments, &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            // WHY: with standard error closed there is nowhere left to say so; the exit code still tells.
            writeln!(io::stderr().lock(), "tongs-fake: {failure}").ok();
            ExitCode::from(failure.code())
        }
    }
}
