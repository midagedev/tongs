#[cfg(unix)]
mod eof;

use std::io::{self, Write};
use std::num::NonZeroU64;

use tongs_core::engine::openai::{ConnectError, LoadProgress, Loading, OpenAiConfig, ServerState};
use tongs_core::units::Millis;
use tongs_tui::display_width;

use crate::failure::Failure;
use crate::printed::as_written;

pub(crate) const ERASED: &str = "\r\x1b[K";

const HEAD: &str = "tongs: ";

const fn way_out(has_ctrl_d: bool) -> &'static str {
    if has_ctrl_d {
        " (ctrl+c or ctrl+d quits)"
    } else {
        " (ctrl+c quits)"
    }
}

// WHY: where `ctrl_d` waits forever the row must not offer the key.
const WAY_OUT: &str = way_out(cfg!(unix));

#[cfg(unix)]
pub(crate) use self::eof::ctrl_d;

#[cfg(not(unix))]
pub(crate) async fn ctrl_d() {
    std::future::pending::<()>().await;
}

fn size_of(done: Option<u64>, total: Option<u64>) -> Option<String> {
    let unit = total.or(done)?;
    let (divisor, name, tenths) = if unit >= 1_000_000_000 {
        (1_000_000_000, "GB", true)
    } else if unit >= 1_000_000 {
        (1_000_000, "MB", false)
    } else if unit >= 1_000 {
        (1_000, "KB", false)
    } else {
        (1, "B", false)
    };
    let part = |bytes: u64| {
        let whole = bytes / divisor;
        if tenths {
            format!("{whole}.{}", bytes % divisor * 10 / divisor)
        } else {
            whole.to_string()
        }
    };
    Some(match (done, total) {
        (Some(done), Some(total)) => {
            format!("{} of {} {name}", part(done.min(total)), part(total))
        }
        (Some(only), None) | (None, Some(only)) => format!("{} {name}", part(only)),
        (None, None) => return None,
    })
}

pub(crate) fn progress_words(progress: &LoadProgress) -> String {
    let size = size_of(progress.bytes_done, progress.bytes_total);
    match (progress.step.as_deref().map(as_written), size) {
        (Some(step), Some(size)) => format!("{step} {size}"),
        (Some(step), None) => step.into_owned(),
        (None, Some(size)) => size,
        (None, None) => String::new(),
    }
}

// WHY: the server's own words are the one part of the row that can hold a wide character, which takes two cells.
fn cells(text: &str) -> usize {
    usize::from(display_width(text))
}

pub(crate) fn live(server: &str, waited: Millis, progress: &str, cols: u16) -> String {
    lined(server, waited, progress, cols, WAY_OUT)
}

fn lined(server: &str, waited: Millis, progress: &str, cols: u16, way_out: &str) -> String {
    let width = usize::from(cols).saturating_sub(1);
    let seconds = format!(" is loading the model · {} s", waited.get() / 1_000);
    let told = if progress.is_empty() {
        seconds.clone()
    } else {
        format!("{seconds} · {progress}")
    };
    let rest = if cells(HEAD) + cells(&told) + cells(server) <= width {
        told
    } else {
        seconds
    };
    let fixed = cells(HEAD) + cells(&rest);
    let full = fixed + cells(server);
    for way_out in [way_out, self::way_out(false)] {
        if full + cells(way_out) <= width {
            return format!("{HEAD}{server}{rest}{way_out}");
        }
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

fn again(words: &str, cols: u16) -> String {
    let width = usize::from(cols).saturating_sub(1);
    let way_out = way_out(false);
    if cells(HEAD) + cells(words) + cells(way_out) <= width {
        return format!("{HEAD}{words}{way_out}");
    }
    format!("{HEAD}{words}").chars().take(width).collect()
}

pub(crate) fn once(server: &str, limit: Millis) -> String {
    format!(
        "{HEAD}{server} is loading the model — waiting for it, at most {} (ctrl+c stops)",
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
        let elapsed = loading.elapsed;
        let progress = loading
            .progress
            .map_or_else(String::new, |progress| progress_words(&progress));
        let text = live(&self.server, elapsed, &progress, self.cols);
        self.draw(&text);
    }

    pub(crate) fn asked_again(&mut self, words: &str) {
        self.draw(&again(words, self.cols));
    }

    fn draw(&mut self, text: &str) {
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
