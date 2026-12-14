use std::io::{self, Write};
use std::num::NonZeroU64;

use tongs_core::engine::openai::{ConnectError, Loading, OpenAiConfig, ServerState};
use tongs_core::units::Millis;

use crate::failure::Failure;

pub(crate) const ERASED: &str = "\r\x1b[K";

const HEAD: &str = "tongs: ";

const WAY_OUT: &str = " (Ctrl-C stops waiting)";

pub(crate) fn live(server: &str, waited: Millis, cols: u16) -> String {
    let width = usize::from(cols).saturating_sub(1);
    let rest = format!(" is loading the model · {} s", waited.get() / 1_000);
    let fixed = HEAD.chars().count() + rest.chars().count();
    let full = fixed + server.chars().count();
    if full + WAY_OUT.chars().count() <= width {
        return format!("{HEAD}{server}{rest}{WAY_OUT}");
    }
    if full <= width {
        return format!("{HEAD}{server}{rest}");
    }
    let room = width.saturating_sub(fixed);
    if room >= 2 {
        let kept: String = server.chars().take(room - 1).collect();
        return format!("{HEAD}{kept}…{rest}");
    }
    format!("{HEAD}{server}{rest}")
        .chars()
        .take(width)
        .collect()
}

pub(crate) fn once(server: &str, limit: Millis) -> String {
    format!(
        "{HEAD}{server} is loading the model — waiting for it, at most {} (Ctrl-C stops)",
        limit.words()
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limit {
    pub(crate) wait: Millis,
    timeout: Option<NonZeroU64>,
}

impl Limit {
    pub(crate) fn of(config: &OpenAiConfig, timeout: Option<NonZeroU64>) -> Self {
        let transport = config.first_byte_limit();
        match timeout {
            Some(seconds) if seconds.get().saturating_mul(1_000) < transport.get() => Self {
                wait: Millis::new(seconds.get().saturating_mul(1_000)),
                timeout: Some(seconds),
            },
            Some(_) | None => Self {
                wait: transport,
                timeout: None,
            },
        }
    }

    pub(crate) fn ended(
        self,
        error: ConnectError,
        refusal: impl FnOnce(ConnectError) -> Failure,
    ) -> Failure {
        match (self.timeout, error) {
            (
                Some(seconds),
                ConnectError::Named {
                    endpoint,
                    state: ServerState::Loading,
                    ..
                },
            ) => Failure::LoadingTimedOut { endpoint, seconds },
            (_, error) => refusal(error),
        }
    }
}

pub(crate) struct Line<'a> {
    out: &'a mut dyn Write,
    server: String,
    cols: u16,
    shown: bool,
    failed: Option<io::Error>,
}

impl<'a> Line<'a> {
    pub(crate) fn new(out: &'a mut dyn Write, server: String, cols: u16) -> Self {
        Self {
            out,
            server,
            cols,
            shown: false,
            failed: None,
        }
    }

    pub(crate) fn notice(&mut self, loading: Loading) {
        let text = live(&self.server, loading.elapsed, self.cols);
        let written = write!(self.out, "{ERASED}{text}").and_then(|()| self.out.flush());
        self.shown = true;
        if let Err(error) = written {
            self.failed.get_or_insert(error);
        }
    }

    pub(crate) fn finish(mut self) -> io::Result<()> {
        if self.shown {
            let erased = write!(self.out, "{ERASED}").and_then(|()| self.out.flush());
            if let Err(error) = erased {
                self.failed.get_or_insert(error);
            }
        }
        self.failed.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests;
