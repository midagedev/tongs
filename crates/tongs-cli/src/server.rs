use std::future::Future;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;
use tokio::select;
use tongs_core::engine::openai::{Kind, OpenAiConfig, Remembered, ServerStatus, Transport};
use tongs_core::run::{Timer, TokioTimer};
use tongs_core::units::Millis;

use crate::app::{self, Env, Process};
use crate::args::{self, ServerArgs};
use crate::config;
use crate::exit::Exit;
use crate::failure::{self, Failure};
use crate::printed::Stdout;
use crate::signals::Signals;

mod rows;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug)]
pub(crate) struct Aim {
    pub(crate) endpoint: String,
    pub(crate) config: OpenAiConfig,
    seen: Arc<Mutex<Remembered>>,
}

impl Aim {
    pub(crate) fn new(endpoint: String, config: OpenAiConfig) -> Self {
        Self {
            endpoint,
            config,
            seen: Arc::new(Mutex::new(Remembered::default())),
        }
    }

    pub(crate) async fn read(&self, transport: &Transport) -> ServerStatus {
        let mut known = self
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let status = transport.status(&mut known).await;
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = known;
        status
    }
}

pub(crate) async fn rows_after(aim: &Aim, missed: bool) -> String {
    match aim.config.status_transport() {
        Ok(transport) => {
            let status = aim.read(&transport).await;
            rows::report(&aim.endpoint, &status, missed)
        }
        Err(error) => format!("endpoint  {}\n  {error}\n", aim.endpoint),
    }
}

#[derive(Serialize)]
struct Document<'a> {
    endpoint: &'a str,
    #[serde(flatten)]
    status: &'a ServerStatus,
}

pub(crate) struct Shape {
    pub(crate) json: bool,
    pub(crate) watch: Option<NonZeroU64>,
}

pub(crate) fn exit_of(status: &ServerStatus) -> Exit {
    if !status.reached() {
        return Exit::Unavailable;
    }
    let kinds = status.kinds();
    if let Some(refused) = kinds.iter().find_map(|(_, kind)| match kind {
        Kind::Refused { status } => Some(*status),
        Kind::Answered
        | Kind::NotOffered
        | Kind::Loading
        | Kind::Unreadable
        | Kind::Unreachable => None,
    }) {
        return failure::of_status(refused);
    }
    if kinds.iter().any(|(_, kind)| *kind == Kind::Loading) {
        Exit::TryAgain
    } else {
        Exit::Ok
    }
}

fn text_of(
    aim: &Aim,
    status: &ServerStatus,
    stdout: Stdout,
    json: bool,
) -> Result<String, Failure> {
    if !json {
        return Ok(rows::report(&aim.endpoint, status, false));
    }
    let document = Document {
        endpoint: &aim.endpoint,
        status,
    };
    let line = serde_json::to_string(&document)
        .map_err(|error| Failure::Output(io::Error::other(error)))?;
    Ok(format!("{}\n", stdout.json_line(&line)))
}

pub(crate) async fn watch<S: Future<Output = Exit>>(
    aim: &Aim,
    transport: &Transport,
    shape: &Shape,
    stdout: Stdout,
    out: &mut dyn Write,
    timer: &dyn Timer,
    stop: S,
) -> Result<Exit, Failure> {
    tokio::pin!(stop);
    let mut printed = false;
    loop {
        let status = select! {
            biased;
            exit = &mut stop => return Ok(exit),
            status = aim.read(transport) => status,
        };
        let mut text = text_of(aim, &status, stdout, shape.json)?;
        if printed && !shape.json {
            text.insert(0, '\n');
        }
        out.write_all(text.as_bytes()).map_err(Failure::Output)?;
        out.flush().map_err(Failure::Output)?;
        printed = true;
        let Some(seconds) = shape.watch else {
            return Ok(exit_of(&status));
        };
        let wait = Millis::new(seconds.get().saturating_mul(1000));
        select! {
            biased;
            exit = &mut stop => return Ok(exit),
            () = timer.sleep(wait) => {}
        }
    }
}

pub(crate) fn run(
    args: &ServerArgs,
    env: Env<'_>,
    process: &Process,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let settings = config::settings(process.os, args.config.as_deref(), &args.flags(), env)
        .map_err(Failure::ConfigFile)?;
    let Some(given) = settings.endpoint.as_ref() else {
        return Err(Failure::Args(args::missing_endpoint()));
    };
    let (_, config) = app::engine_config(&settings, env)?;
    let aim = Aim::new(given.value.clone(), config);
    let transport = aim
        .config
        .status_transport()
        .map_err(|error| Failure::Connect {
            error: error.into(),
            from: settings.address().map(Box::new),
        })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let shape = Shape {
        json: args.json,
        watch: args.watch,
    };
    runtime.block_on(async {
        let mut signals =
            Signals::new().map_err(|e| Failure::Chat(crate::chat::ChatError::Signals(e)))?;
        watch(
            &aim,
            &transport,
            &shape,
            process.stdout,
            out,
            &TokioTimer,
            signals.next(),
        )
        .await
    })
}
