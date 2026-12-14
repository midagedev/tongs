use tongs_core::compaction::{Line, Upkeep};
use tongs_core::engine::ModelName;
use tongs_core::engine::openai::NoList;
use tongs_core::image::IMAGES_PER_REQUEST;
use tongs_core::sight::Sight;
use tongs_core::units::Tokens;

use crate::config::{CompactAt, Percent};

// PIN(2026-12-11): 20, the bound a request carries ([`IMAGES_PER_REQUEST`]: Anthropic's documentation, "keep the request to
// 20 or fewer image and document blocks"); a design value, not measured here, and a server that takes fewer says so by
// refusing (`image_refused`).
pub(crate) const IMAGES_ARM: usize = IMAGES_PER_REQUEST;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Window {
    Unnamed,
    File(Tokens),
    Server(Tokens),
    Differ { file: Tokens, server: Tokens },
}

impl Window {
    pub(crate) fn settle(file: Option<u64>, server: Option<Tokens>) -> Self {
        let file = file.filter(|window| *window > 0).map(Tokens::new);
        let server = server.filter(|window| window.get() > 0);
        match (file, server) {
            (None, None) => Self::Unnamed,
            (None, Some(server)) => Self::Server(server),
            (Some(file), None) => Self::File(file),
            (Some(file), Some(server)) if file == server => Self::File(file),
            (Some(file), Some(server)) => Self::Differ { file, server },
        }
    }

    pub(crate) const fn tokens(self) -> Option<u64> {
        match self {
            Self::Unnamed => None,
            Self::File(window) | Self::Server(window) | Self::Differ { file: window, .. } => {
                Some(window.get())
            }
        }
    }

    pub(crate) fn note(self, compact: CompactAt) -> Option<String> {
        let upkeep = match compact {
            CompactAt::Percent(share) => {
                format!("compacts on its own at {} % of it", share.get())
            }
            CompactAt::Off => {
                "does not compact on its own (`compact_at` is off in the file)".to_owned()
            }
        };
        match self {
            Self::Unnamed | Self::File(_) => None,
            Self::Server(server) => Some(format!(
                "the server declares a context window of {server} (at /props) and the config file names none, so the meter counts against it and the chat {upkeep} — write `context` in the engine's entry to name another"
            )),
            Self::Differ { file, server } => Some(format!(
                "the config file names a context window of {file} and the server declares {server} (at /props): the chat uses the file's {file}, and {upkeep} — fix `context` in the engine's entry, or remove it to use the server's"
            )),
        }
    }
}

pub(crate) fn info_rows(
    window: Window,
    compact: CompactAt,
    unlisted: Option<(&ModelName, NoList)>,
    sight: Sight,
) -> Vec<String> {
    window
        .note(compact)
        .into_iter()
        .chain(unlisted.map(|(model, why)| unlisted_row(model, why, window, sight)))
        .collect()
}

pub(crate) fn unlisted_row(model: &ModelName, why: NoList, window: Window, sight: Sight) -> String {
    let mut unknown: Vec<(&str, &str)> = Vec::new();
    if window == Window::Unnamed {
        unknown.push(("the context window", "context"));
    }
    if sight == Sight::Unknown {
        unknown.push(("whether it takes images", "vision"));
    }
    let head = format!(
        "the server's list of its models could not be read (GET /v1/models: {why}), so {} is used as named and was not checked against the server",
        model.as_str()
    );
    let (names, keys): (Vec<&str>, Vec<&str>) = unknown.into_iter().unzip();
    let tail = match (names.as_slice(), keys.as_slice()) {
        ([], _) | (_, []) => String::new(),
        ([name], [key]) => {
            format!(
                ". {} is unknown here — write `{key}` in the engine's entry to say it",
                capital(name)
            )
        }
        (names, keys) => format!(
            ". {} are unknown here — write {} in the engine's entry to say them",
            capital(&names.join(" and ")),
            keys.iter()
                .map(|key| format!("`{key}`"))
                .collect::<Vec<_>>()
                .join(" and ")
        ),
    };
    format!("{head}{tail}")
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Context {
    Unknown,
    Known { window: Tokens, policy: Policy },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Policy {
    Off,
    Armed(Percent),
    Stopped(Percent),
}

impl Policy {
    const fn of(at: CompactAt) -> Self {
        match at {
            CompactAt::Percent(share) => Self::Armed(share),
            CompactAt::Off => Self::Off,
        }
    }

    const fn stopped(self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::Armed(share) | Self::Stopped(share) => Self::Stopped(share),
        }
    }

    const fn armed(self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::Armed(share) | Self::Stopped(share) => Self::Armed(share),
        }
    }
}

impl Context {
    pub(crate) fn of(window: Option<u64>, at: CompactAt) -> Self {
        let Some(window) = window.filter(|window| *window > 0) else {
            return Self::Unknown;
        };
        Self::Known {
            window: Tokens::new(window),
            policy: Policy::of(at),
        }
    }

    pub(crate) const fn window(self) -> Option<Tokens> {
        match self {
            Self::Unknown => None,
            Self::Known { window, .. } => Some(window),
        }
    }

    pub(crate) fn limit(self) -> Option<Tokens> {
        let share = match self {
            Self::Unknown => return None,
            Self::Known {
                policy: Policy::Armed(share) | Policy::Stopped(share),
                ..
            } => share,
            Self::Known {
                policy: Policy::Off,
                ..
            } => Percent::DEFAULT,
        };
        self.window()
            .and_then(|window| Line::new(window, share.get()))
            .map(Line::limit)
    }

    fn line(self) -> Option<Line> {
        match self {
            Self::Unknown
            | Self::Known {
                policy: Policy::Off | Policy::Stopped(_),
                ..
            } => None,
            Self::Known {
                window,
                policy: Policy::Armed(share),
            } => Line::new(window, share.get()),
        }
    }

    pub(crate) fn due(self, prompt: Tokens) -> bool {
        self.line().is_some_and(|line| line.due(prompt))
    }

    pub(crate) fn upkeep(self) -> Upkeep {
        self.line().map_or(Upkeep::Off, Upkeep::Armed)
    }

    pub(crate) const fn due_by_images(self, images: usize) -> bool {
        match self {
            Self::Unknown
            | Self::Known {
                policy: Policy::Off | Policy::Stopped(_),
                ..
            } => false,
            Self::Known {
                policy: Policy::Armed(_),
                ..
            } => images >= IMAGES_ARM,
        }
    }

    pub(crate) const fn stopped(self) -> Self {
        match self {
            Self::Unknown => Self::Unknown,
            Self::Known { window, policy } => Self::Known {
                window,
                policy: policy.stopped(),
            },
        }
    }

    pub(crate) const fn armed(self) -> Self {
        match self {
            Self::Unknown => Self::Unknown,
            Self::Known { window, policy } => Self::Known {
                window,
                policy: policy.armed(),
            },
        }
    }
}

#[cfg(test)]
mod tests;
