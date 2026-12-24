use std::collections::BTreeMap;

use hyper::StatusCode;

use crate::dialect::Dialect;
use crate::reuse::ReuseModel;
use crate::units::Tokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    Plain,
    #[default]
    Slot,
    Hosted,
    Bloomery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CountsMode {
    Usage,
    #[default]
    UsageAndTimings,
    TimingsOnly,
    UsageWithoutCached,
    UsageTotalsAndTimings,
    UsageOnHit,
    Unreported,
}

impl CountsMode {
    pub(crate) fn has_usage(self) -> bool {
        matches!(
            self,
            Self::Usage
                | Self::UsageAndTimings
                | Self::UsageWithoutCached
                | Self::UsageTotalsAndTimings
                | Self::UsageOnHit
        )
    }

    pub(crate) fn has_usage_cached(self, cached: Tokens) -> bool {
        match self {
            Self::Usage | Self::UsageAndTimings => true,
            Self::UsageOnHit => cached.get() > 0,
            Self::TimingsOnly
            | Self::UsageWithoutCached
            | Self::UsageTotalsAndTimings
            | Self::Unreported => false,
        }
    }

    pub(crate) fn has_timings(self) -> bool {
        matches!(
            self,
            Self::UsageAndTimings | Self::TimingsOnly | Self::UsageTotalsAndTimings
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Spoken {
    #[default]
    Nothing,
    Rates {
        prompt_ms: u32,
        predicted_ms: u32,
    },
    Times {
        prompt_ms: u32,
        predicted_ms: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageInput {
    #[default]
    Read,
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PropsRoute {
    #[default]
    Absent,
    Sees,
    NoImages,
    Silent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowRoute {
    Props(Tokens),
    OllamaPs(Tokens),
    OllamaShow(Tokens),
    OllamaModelfile(Tokens),
    LmStudio(Tokens),
}

impl WindowRoute {
    pub(crate) const fn tokens(self) -> Tokens {
        match self {
            Self::Props(tokens)
            | Self::OllamaPs(tokens)
            | Self::OllamaShow(tokens)
            | Self::OllamaModelfile(tokens)
            | Self::LmStudio(tokens) => tokens,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CountRoute {
    #[default]
    Absent,
    InputTokens,
    Stall,
    Page(Page),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelsRoute {
    #[default]
    Listed,
    Absent,
    Unreadable,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declares {
    pub window: Option<u64>,
    pub build: Option<String>,
    pub slots: Option<u64>,
    pub caps: Option<Caps>,
    pub thinking_off: Option<String>,
    pub reasoning_budget: Option<String>,
    pub cache_release: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub tools: bool,
    pub parallel: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gate {
    Loading { requests: usize },
    Busy { retry_after: u64 },
    Key(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Echo {
    pub short_by: Tokens,
    pub past_reasoning: PastReasoning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PastReasoning {
    #[default]
    Rendered,
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    Body { content_type: String, body: String },
    Status { status: StatusCode, body: String },
    Hold,
    Cut { body: String },
}

impl Page {
    #[must_use]
    pub fn json(body: impl Into<String>) -> Self {
        Self::Body {
            content_type: "application/json; charset=utf-8".to_owned(),
            body: body.into(),
        }
    }

    #[must_use]
    pub fn text(body: impl Into<String>) -> Self {
        Self::Body {
            content_type: "text/plain; version=0.0.4; charset=utf-8".to_owned(),
            body: body.into(),
        }
    }

    #[must_use]
    pub fn status(status: StatusCode, body: impl Into<String>) -> Self {
        Self::Status {
            status,
            body: body.into(),
        }
    }

    #[must_use]
    pub fn hold() -> Self {
        Self::Hold
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) reuse: Option<ReuseModel>,
    pub(crate) counts: CountsMode,
    pub(crate) echo: Echo,
    pub(crate) models: Vec<String>,
    pub(crate) models_route: ModelsRoute,
    pub(crate) dialect: Dialect,
    pub(crate) images: ImageInput,
    pub(crate) props: PropsRoute,
    pub(crate) props_window: Option<u64>,
    pub(crate) window: Option<WindowRoute>,
    pub(crate) count_route: CountRoute,
    pub(crate) spoken: Spoken,
    pub(crate) declares: Declares,
    pub(crate) gate: Option<Gate>,
    pub(crate) prompt_rate: Option<u64>,
    pub(crate) start_up_rate: Option<u64>,
    pub(crate) answers_as: Option<String>,
    pub(crate) pages: BTreeMap<String, Page>,
    pub(crate) mount: String,
    pub(crate) read_delay: Option<std::time::Duration>,
    pub(crate) release: Option<Page>,
    pub(crate) port: Option<u16>,
    pub(crate) looped: bool,
    pub(crate) keeps_texts: bool,
}

pub(crate) const DEFAULT_MODEL: &str = "tongs-fake";

impl Config {
    pub(crate) fn of(profile: Profile) -> Self {
        // PIN(2026-12-09): `tests/shapes/llama` steps 12, 21 and 31: a repeat of the last prompt re-reads 4 tokens
        // (66 of 70, 192 of 196, 34 of 38 cached).
        let llama_slot = ReuseModel::LiveAppend {
            slack: Tokens::new(4),
        };
        // PIN(2026-12-09): `tests/shapes/llama` steps 11, 13 and 22: the previous prompt plus its completion, less 1,
        // is what an extension has cached (52 of 53, 74 of 75, 221 of 222).
        let llama_echo = Echo {
            short_by: Tokens::new(1),
            ..Echo::default()
        };
        // PIN(2026-12-09): `tests/shapes/bloomery` steps 12 and 31: a repeat re-reads 1 token (69 of 70, 37 of 38).
        let bloomery_slot = ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        };
        // PIN(2026-12-09): design §4.3 — "a hosted API documents 1,024 and 128" [u: not run].
        let hosted = ReuseModel::Granular {
            min: Tokens::new(1024),
            step: Tokens::new(128),
        };
        let (reuse, counts, echo) = match profile {
            Profile::Plain => (None, CountsMode::Usage, Echo::default()),
            Profile::Slot => (Some(llama_slot), CountsMode::UsageAndTimings, llama_echo),
            Profile::Hosted => (Some(hosted), CountsMode::Usage, Echo::default()),
            Profile::Bloomery => (
                Some(bloomery_slot),
                CountsMode::UsageAndTimings,
                Echo::default(),
            ),
        };
        Self {
            reuse,
            counts,
            echo,
            models: vec![DEFAULT_MODEL.to_owned()],
            models_route: ModelsRoute::Listed,
            dialect: Dialect::of(profile),
            images: ImageInput::Read,
            props: PropsRoute::Absent,
            props_window: None,
            window: None,
            count_route: CountRoute::Absent,
            spoken: Spoken::Nothing,
            declares: Declares::default(),
            gate: None,
            prompt_rate: None,
            start_up_rate: None,
            answers_as: None,
            pages: BTreeMap::new(),
            mount: String::new(),
            read_delay: None,
            release: None,
            port: None,
            looped: false,
            keeps_texts: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // RE-PIN(2026-12-09): the first fake gave `Slot` a slack of 1 and an exact echo, and made `Bloomery` the same
    // settings. The captures in `tests/shapes` show otherwise: `llama-server` re-reads 4 tokens of a repeat and caches
    // 1 token less of an answer sent back (steps 11, 12, 13, 21, 22, 31); bloomery re-reads 1 and caches the answer
    // whole (steps 11, 12, 13, 31). The numbers are the rows of the table in the crate docs.
    #[test]
    fn each_profile_is_the_engine_the_captures_show() {
        let plain = Config::of(Profile::Plain);
        assert_eq!(plain.reuse, None, "plain reuses nothing");
        assert_eq!(plain.counts, CountsMode::Usage, "plain counts in usage");

        let slot = Config::of(Profile::Slot);
        assert_eq!(
            slot.reuse,
            Some(ReuseModel::LiveAppend {
                slack: Tokens::new(4)
            }),
            "llama-server re-reads 4 tokens of an exact repeat"
        );
        assert_eq!(
            slot.echo.short_by,
            Tokens::new(1),
            "and holds back the last token of an answer"
        );
        assert_eq!(
            slot.counts,
            CountsMode::UsageAndTimings,
            "slot counts in usage and in timings"
        );

        let bloomery = Config::of(Profile::Bloomery);
        assert_eq!(
            bloomery.reuse,
            Some(ReuseModel::LiveAppend {
                slack: Tokens::new(1)
            }),
            "bloomery re-reads 1 token of an exact repeat"
        );
        assert_eq!(
            bloomery.echo,
            Echo::default(),
            "and caches an answer sent back whole"
        );
        assert_eq!(
            bloomery.counts,
            CountsMode::UsageAndTimings,
            "bloomery counts in usage and in timings"
        );

        let hosted = Config::of(Profile::Hosted);
        assert_eq!(
            hosted.reuse,
            Some(ReuseModel::Granular {
                min: Tokens::new(1024),
                step: Tokens::new(128)
            }),
            "hosted caches from 1,024 tokens in steps of 128"
        );
        assert_eq!(
            hosted.counts,
            CountsMode::Usage,
            "hosted counts in usage only"
        );
        for profile in [Profile::Plain, Profile::Hosted, Profile::Bloomery] {
            assert_eq!(
                Config::of(profile).echo.short_by,
                Tokens::new(0),
                "{profile:?} renders an answer back exactly"
            );
        }
    }

    #[test]
    fn a_counts_mode_says_which_counts_it_carries() {
        let table = [
            (CountsMode::Usage, true, false, true, true),
            (CountsMode::UsageAndTimings, true, true, true, true),
            (CountsMode::TimingsOnly, false, true, false, false),
            (CountsMode::UsageWithoutCached, true, false, false, false),
            (CountsMode::UsageTotalsAndTimings, true, true, false, false),
            (CountsMode::UsageOnHit, true, false, false, true),
            (CountsMode::Unreported, false, false, false, false),
        ];
        for (mode, usage, timings, cached_zero, cached_hit) in table {
            assert_eq!(
                (
                    mode.has_usage(),
                    mode.has_timings(),
                    mode.has_usage_cached(Tokens::new(0)),
                    mode.has_usage_cached(Tokens::new(1)),
                ),
                (usage, timings, cached_zero, cached_hit),
                "{mode:?}"
            );
        }
    }
}
