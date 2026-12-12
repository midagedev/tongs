//! What a person reads while a server holds the connection and is still loading its model: the chat's one live line, the
//! one line `tongs run` writes to standard error, and how long a run waits. Pure: text from the server's address and the
//! seconds waited, so a test reads them with no terminal and no clock.
//!
//! The wait itself is the core's ([`tongs_core::engine::openai::OpenAi::connect_ready`]); a server that refuses the key or
//! is busy is not waited for, it is named.

use std::io::{self, Write};
use std::num::NonZeroU64;

use tongs_core::engine::openai::{ConnectError, Loading, OpenAiConfig, ServerState};
use tongs_core::units::Millis;

use crate::failure::Failure;

/// What clears the live line: the cursor back to the line's start, then the line erased.
pub(crate) const ERASED: &str = "\r\x1b[K";

/// How every line of this module starts.
const HEAD: &str = "tongs: ";

/// The way out the live line names, which a terminal too narrow for all of it loses first. The chat is not on the terminal
/// yet (raw mode starts when it opens), so Esc is not read: the signal is.
const WAY_OUT: &str = " (Ctrl-C stops waiting)";

/// The chat's live line while the server loads: `tongs: <server> is loading the model · 48 s (Ctrl-C stops waiting)`,
/// in fewer than `cols` columns (a wrapped line could not be erased by the one that clears it), so the way out goes first
/// and then the server's address is cut with an ellipsis. It does not end in a line break.
pub(crate) fn live(server: &str, waited: Millis, cols: u16) -> String {
    // One column short of the width: a line that fills the last column leaves the cursor pending on a wrap in some
    // terminals.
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
    // The server's address, cut to what is left and ended with an ellipsis; a terminal narrower than the words around it
    // gets the line cut at its width.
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

/// The one line `tongs run` writes to standard error when the server it attached to is loading its model, and the longest
/// it waits.
pub(crate) fn once(server: &str, limit: Millis) -> String {
    format!(
        "{HEAD}{server} is loading the model — waiting for it, at most {} (Ctrl-C stops)",
        limit.words()
    )
}

/// How long a run waits for a server that is loading its model, and whether `--timeout` is what ends the wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limit {
    /// The longest the wait lasts.
    pub(crate) wait: Millis,
    /// `--timeout`, in seconds, when it is shorter than the transport's own wait and so ends the wait first.
    timeout: Option<NonZeroU64>,
}

impl Limit {
    /// The wait for a connect with `config` in a run bound by `timeout` seconds, if it is: the shorter of that and the
    /// transport's wait for a silent server's first byte, which a loading server is given as well.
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

    /// The failure of a connect that ended after the wait: `--timeout` ran out while the server was still loading
    /// ([`Failure::LoadingTimedOut`], which ends with the exit of every other way `--timeout` ends a run), or the
    /// connect's own failure, as `refusal` makes it (it says where the address came from, as every refusal of the connect
    /// does).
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

/// The chat's live line on the terminal, written each time the connect finds the server still loading and erased when the
/// connect is over. A terminal that cannot take it is remembered, not raised from the wait: [`Line::finish`] gives the
/// first failure back, for the caller to weigh against how the connect ended.
pub(crate) struct Line<'a> {
    out: &'a mut dyn Write,
    server: String,
    cols: u16,
    shown: bool,
    failed: Option<io::Error>,
}

impl<'a> Line<'a> {
    /// A line for the server at `server` on a terminal `cols` wide, that has written nothing.
    pub(crate) fn new(out: &'a mut dyn Write, server: String, cols: u16) -> Self {
        Self {
            out,
            server,
            cols,
            shown: false,
            failed: None,
        }
    }

    /// Redraws the line for a server found loading.
    pub(crate) fn notice(&mut self, loading: Loading) {
        let text = live(&self.server, loading.elapsed, self.cols);
        let written = write!(self.out, "{ERASED}{text}").and_then(|()| self.out.flush());
        self.shown = true;
        if let Err(error) = written {
            self.failed.get_or_insert(error);
        }
    }

    /// Erases the line when one was drawn.
    ///
    /// # Errors
    ///
    /// The first failure of drawing the line, or of erasing it.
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
