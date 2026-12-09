//! What a fake server is configured as: its profile, the reuse model, the echo, and which counts it reports.

use crate::reuse::ReuseModel;
use crate::units::Tokens;

/// A preset of the engine a fake imitates (design §15.1). A builder starts from one and a test overrides single
/// settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    /// An endpoint that reuses nothing: `cached_tokens` is 0 on every request. Counts in `usage`.
    Plain,
    /// A server with one held sequence, such as `llama-server` with one slot: [`ReuseModel::LiveAppend`] with a slack
    /// of 1 token. Counts in `usage` and in `timings`.
    #[default]
    Slot,
    /// A hosted API with a prompt cache: [`ReuseModel::Granular`] with a minimum of 1,024 tokens and steps of 128.
    /// Counts in `usage` only.
    Hosted,
    /// bloomery: the [`Profile::Slot`] settings today. It will differ from `Slot` when the cache routes and
    /// `timings.cache_refused` arrive (design §15.1, M3).
    Bloomery,
}

/// Which counts a server reports with an answer.
///
/// The fake always counts (a [`RecordedRequest`](crate::RecordedRequest) holds the counts it computed); this decides
/// what reaches the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CountsMode {
    /// `usage` only (OpenAI's shape): `prompt_tokens`, `completion_tokens` and `prompt_tokens_details.cached_tokens`. A
    /// stream carries it only when the request set `stream_options.include_usage`.
    Usage,
    /// Both `usage` and `timings` (what `llama-server` and bloomery send): `timings` holds `prompt_n` (the tokens
    /// read again, so the prompt is `prompt_n + cache_n`), `cache_n` and `predicted_n`. A stream carries `timings` in
    /// its last chunk whether or not `include_usage` was set.
    #[default]
    UsageAndTimings,
    /// `timings` only, never `usage`: a server a client must read the second way.
    TimingsOnly,
    /// Neither: the server reports no counts.
    Unreported,
}

impl CountsMode {
    /// Whether answers carry `usage`.
    pub(crate) fn has_usage(self) -> bool {
        matches!(self, Self::Usage | Self::UsageAndTimings)
    }

    /// Whether answers carry `timings`.
    pub(crate) fn has_timings(self) -> bool {
        matches!(self, Self::UsageAndTimings | Self::TimingsOnly)
    }
}

/// How an answer sent back renders for the server (design §4.3, the `echo` fact).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Echo {
    /// How many tokens short of what the model wrote an answer renders when it is sent back: the last `short_by`
    /// tokens of the answer never match, so the server reuses that much less of the answer. 0 is exact. It never eats
    /// into the prompt before the answer.
    pub short_by: Tokens,
    /// Whether the template keeps the reasoning of past runs.
    pub past_reasoning: PastReasoning,
}

/// What the template does with the reasoning of a past run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PastReasoning {
    /// Past runs render with their reasoning: what the model wrote is what comes back.
    #[default]
    Rendered,
    /// Assistant messages before the request's last user message render without their `reasoning_content`, so the
    /// server re-reads from the first of them. Messages of the run in progress (after the last user message) keep it.
    Dropped,
}

/// A fake server's settings, resolved from a profile and the builder's overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) reuse: Option<ReuseModel>,
    pub(crate) counts: CountsMode,
    pub(crate) echo: Echo,
    pub(crate) models: Vec<String>,
}

/// The model id `GET /v1/models` lists, and the name an answer carries when its request names none.
pub(crate) const DEFAULT_MODEL: &str = "tongs-fake";

impl Config {
    /// The settings of a profile.
    pub(crate) fn of(profile: Profile) -> Self {
        // PIN(2026-12-09): design §4.3 — an exact repeat re-reads its last token on bloomery and llama-server.
        let slot = ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        };
        // PIN(2026-12-09): design §4.3 — "a hosted API documents 1,024 and 128" [u: not run].
        let hosted = ReuseModel::Granular {
            min: Tokens::new(1024),
            step: Tokens::new(128),
        };
        let (reuse, counts) = match profile {
            Profile::Plain => (None, CountsMode::Usage),
            Profile::Slot | Profile::Bloomery => (Some(slot), CountsMode::UsageAndTimings),
            Profile::Hosted => (Some(hosted), CountsMode::Usage),
        };
        Self {
            reuse,
            counts,
            echo: Echo::default(),
            models: vec![DEFAULT_MODEL.to_owned()],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_profile_is_the_engine_the_design_names() {
        let plain = Config::of(Profile::Plain);
        assert_eq!(plain.reuse, None, "plain reuses nothing");
        assert_eq!(plain.counts, CountsMode::Usage, "plain counts in usage");

        let slot = Config::of(Profile::Slot);
        assert_eq!(
            slot.reuse,
            Some(ReuseModel::LiveAppend {
                slack: Tokens::new(1)
            }),
            "slot holds one sequence and re-reads its last token"
        );
        assert_eq!(
            slot.counts,
            CountsMode::UsageAndTimings,
            "slot counts in usage and in timings"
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

        assert_eq!(
            Config::of(Profile::Bloomery),
            slot,
            "bloomery is slot until the cache routes arrive"
        );
        for profile in [
            Profile::Plain,
            Profile::Slot,
            Profile::Hosted,
            Profile::Bloomery,
        ] {
            assert_eq!(
                Config::of(profile).echo,
                Echo::default(),
                "{profile:?} renders an answer back exactly"
            );
        }
    }

    #[test]
    fn a_counts_mode_says_which_counts_it_carries() {
        let table = [
            (CountsMode::Usage, true, false),
            (CountsMode::UsageAndTimings, true, true),
            (CountsMode::TimingsOnly, false, true),
            (CountsMode::Unreported, false, false),
        ];
        for (mode, usage, timings) in table {
            assert_eq!(
                (mode.has_usage(), mode.has_timings()),
                (usage, timings),
                "{mode:?}"
            );
        }
    }
}
