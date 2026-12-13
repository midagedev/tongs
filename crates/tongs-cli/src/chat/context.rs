//! What the chat knows of the engine's context window, and what follows from it: the share the meter shows, when a
//! compaction is due on its own, and how long a summary may be (design §8).
//!
//! The window is a fact: the file's engine entry names it (`context`), or the server declares it at `/props`
//! (llama-server and bloomery-serve both do), and the file's is the person's own word. It is never guessed: [`Window`]
//! says which of the two the number came from, and names a difference between them. [`Context::Unknown`] is that fact
//! missing from both: the meter shows the count alone, nothing compacts on its own, and only `/compact` and the engine's
//! own refusal (which names what can succeed) are left.
//!
//! # The policy
//!
//! Whether the chat compacts on its own, and where that stands, is one value: [`Policy`]. `Off` is the file's `"off"`;
//! `Armed` compacts at the share; `Stopped` is an armed policy an automatic compaction put out. What puts it out and
//! what leaves it armed is the table in `controller::job` (`Unworked`): the policy is changed in one place, a compaction run's
//! end, and a new session arms it again.
//!
//! # The default share
//!
//! Compacting on its own happens between turns, once the last request's prompt `P` is at least `p` percent of the
//! window `W`. The summary request that follows is the history before the turn it keeps, which is at most the whole
//! history (`P`, and the answer the turn ended with, `A`), then the instruction (`I`, which is
//! [`INSTRUCTION`](tongs_core::compaction::INSTRUCTION)'s length in bytes at most, as a token is at least a byte), and it
//! may answer with up to `L = W / 8` tokens ([`Context::limit`]; since 2026-12-13 `Line::limit` raises it above an eighth
//! only where the window leaves at least a sixteenth past the line, which the sum below still holds). It fits when
//! `P + A + I + L <= W`. At the line itself
//! `P = pW`, so the room left for `A` and for the prompt's growth past the line is `W - pW - I - L`. At `p = 75` that is
//! `W / 8 - I` tokens: at least `W / 16` once `W >= 16 I`, which is 9904 tokens for the instruction's 619 bytes (the test
//! `the_default_share_leaves_the_summary_request_its_room` holds that arithmetic and the re-pin that follows from a
//! change of the instruction's length). A window under that leaves less: its file should name a lower `compact_at`. The
//! kept turn is not in the request, so a turn that is large on its own does not make it too long; one that grows the
//! history before it past `W - I - L` in one go overflows the summary request itself: that compaction fails by name
//! (`summary_too_long`) and the chat does not try again on its own until a `/compact` has worked.

use tongs_core::compaction::{Line, Upkeep};
use tongs_core::engine::ModelName;
use tongs_core::engine::openai::NoList;
use tongs_core::image::IMAGES_PER_REQUEST;
use tongs_core::sight::Sight;
use tongs_core::units::Tokens;

use crate::config::{CompactAt, Percent};

/// The images on the path at which an armed policy compacts, whatever the prompt's share: the second input of the same
/// policy (the vision design §e). An image leaves a request only by a compaction (no horizon rewrites old messages), so
/// the count of images a request carries is bounded by this.
// PIN(2026-12-11): 20, the bound a request carries ([`IMAGES_PER_REQUEST`]: Anthropic's documentation, "keep the request to
// 20 or fewer image and document blocks"); a design value, not measured here, and a server that takes fewer says so by
// refusing (`image_refused`).
pub(crate) const IMAGES_ARM: usize = IMAGES_PER_REQUEST;

/// Where the engine's context window comes from: what the file says and what the server declares, settled by one rule.
///
/// ```text
///   file    server
///   none    none      Unnamed            no window: the count alone
///   none    n         Server(n)          the server's, said once at the start
///   n       none      File(n)            the file's: a server that says nothing contradicts nothing
///   n       n         File(n)            the same number twice
///   n       m         Differ{n, m}       the file's n is used, and the chat names both
/// ```
///
/// The file wins a difference because it is the person's word (a smaller window than the server's is a way to compact
/// early), and the difference is shown, never settled in silence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Window {
    /// Neither names a window.
    Unnamed,
    /// The file names one and the server declares none or the same.
    File(Tokens),
    /// The file names none and the server declares one.
    Server(Tokens),
    /// Both name one, and they differ.
    Differ {
        /// The file's, which is used.
        file: Tokens,
        /// The server's.
        server: Tokens,
    },
}

impl Window {
    /// The window the file's `context` (if any) and the server's `/props` (if it declared one) come to. A window of zero
    /// is none.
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

    /// The window in force, in tokens.
    pub(crate) const fn tokens(self) -> Option<u64> {
        match self {
            Self::Unnamed => None,
            Self::File(window) | Self::Server(window) | Self::Differ { file: window, .. } => {
                Some(window.get())
            }
        }
    }

    /// What the chat tells the person about where the window came from, when the person did not write it alone: the
    /// server's number, or a difference between the two, and what the number means for the chat (the meter counts against
    /// it, and compaction is armed at `compact`'s share of it). A fact, said as a sentence: it is drawn as information,
    /// and a real refusal keeps the refusal row. `None` for a window the file names (the server agrees or says nothing)
    /// and for none at all.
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

/// What the person is told as information when an engine has connected: where its window came from ([`Window::note`]),
/// and, when the server's model list could not be read (`unlisted`: the model used as named and why), what that leaves
/// unknown. One owner for the chat's start, the chat's `/model` move and `tongs run PROMPT`, so they say it alike.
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

/// The sentence that says the server's list of its models could not be read and the model named is used as named: what
/// that leaves unknown is told by name, once, and each fact only when no other source (the file, `/props`) gave it. The
/// first request is what finds out that the name is served; `why` is the answer the list route gave.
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

/// `text` with its first letter capital: it begins a sentence.
fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// What the chat knows of the engine's context window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Context {
    /// Neither the file nor the server names a window for the engine: no share, no compaction of its own, no bound on
    /// the summary's length but the session's own.
    Unknown,
    /// A window is named (see [`Window`]), and the file says whether the chat compacts on its own.
    Known {
        /// The window in tokens.
        window: Tokens,
        /// Whether it compacts on its own, and at what share.
        policy: Policy,
    },
}

/// Whether the chat compacts on its own, for an engine whose window is known, and where that stands.
///
/// ```text
///   Off                      (the file said "off": no transition leaves it)
///   Armed(share) ── an automatic compaction the engine answered unusably, or the person stopped ──▶ Stopped(share)
///   Stopped(share) ── a compaction that worked, or a new session ──▶ Armed(share)
/// ```
///
/// An automatic compaction that never got an answer, or that had nothing before the kept turn to summarize, leaves
/// `Armed` as it is: the next turn's end asks again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Policy {
    /// Only `/compact` does.
    Off,
    /// Between turns, once the last request's prompt reaches this share of the window.
    Armed(Percent),
    /// The last automatic compaction did not give a summary the chat can use, and asking again would get the same
    /// answer: only `/compact` compacts until a compaction has worked.
    Stopped(Percent),
}

impl Policy {
    /// The policy the file's `compact_at` says, armed.
    const fn of(at: CompactAt) -> Self {
        match at {
            CompactAt::Percent(share) => Self::Armed(share),
            CompactAt::Off => Self::Off,
        }
    }

    /// The policy after an automatic compaction it cannot repeat: stopped. `Off` stays off.
    const fn stopped(self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::Armed(share) | Self::Stopped(share) => Self::Stopped(share),
        }
    }

    /// The policy after a compaction that worked, or in a new session: armed. `Off` stays off.
    const fn armed(self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::Armed(share) | Self::Stopped(share) => Self::Armed(share),
        }
    }
}

impl Context {
    /// The context of an engine whose file entry names `window` tokens (or none) and says `at`. A share without a window
    /// has nothing to be a share of: the file refuses that, so here it is `Unknown`, which compacts on nothing.
    pub(crate) fn of(window: Option<u64>, at: CompactAt) -> Self {
        let Some(window) = window.filter(|window| *window > 0) else {
            return Self::Unknown;
        };
        Self::Known {
            window: Tokens::new(window),
            policy: Policy::of(at),
        }
    }

    /// The window, when it is named.
    pub(crate) const fn window(self) -> Option<Tokens> {
        match self {
            Self::Unknown => None,
            Self::Known { window, .. } => Some(window),
        }
    }

    /// How many tokens a summary may generate at most: [`Line::limit`], the core's one owner of the arithmetic, at the
    /// share the policy compacts at (armed or stopped) and, for a policy that is off, at the default share, since a
    /// `/compact` then has no line of its own. `None` when the window is unknown: the session's own bound is all there is.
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

    /// The line an armed policy compacts at: the window and the share; `None` when the window is unknown or the policy
    /// is off or stopped.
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

    /// Whether the last request's `prompt` (as the engine counted it) calls for a compaction now: the window is known,
    /// the policy is armed, and the prompt is at least the share of the window ([`Line::due`]).
    pub(crate) fn due(self, prompt: Tokens) -> bool {
        self.line().is_some_and(|line| line.due(prompt))
    }

    /// Whether a run compacts its own tool loop (design §8, "Inside a run"): at the same line as the policy between turns,
    /// and only while it is armed. The core holds the run's own state; this is what a run starts with.
    pub(crate) fn upkeep(self) -> Upkeep {
        self.line().map_or(Upkeep::Off, Upkeep::Armed)
    }

    /// Whether the images the next request carries call for a compaction now: the window is known, the policy is armed,
    /// and the path holds [`IMAGES_ARM`] images or more. The same policy as [`Context::due`], by a second input: `Off` and
    /// `Stopped` stay what they are, and an engine with no window named has no policy to arm.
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

    /// This context with its policy stopped (see [`Policy`]).
    pub(crate) const fn stopped(self) -> Self {
        match self {
            Self::Unknown => Self::Unknown,
            Self::Known { window, policy } => Self::Known {
                window,
                policy: policy.stopped(),
            },
        }
    }

    /// This context with its policy armed (see [`Policy`]).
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
