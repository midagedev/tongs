//! What a fake server is configured as: its profile, the reuse model, the echo, and which counts it reports.

use crate::dialect::Dialect;
use crate::reuse::ReuseModel;
use crate::units::Tokens;

/// A preset of the engine a fake imitates (design §15.1): what it reuses, what it counts, and the shapes it writes. A
/// builder starts from one and a test overrides single settings.
///
/// `Slot` and `Bloomery` are the two servers captured in `tests/shapes`: their answers have the keys, the nulls and the
/// error bodies those captures hold, and their reuse is the one the captured counts show (the crate docs list where the
/// fake and a capture still differ). `Plain` and `Hosted` write OpenAI's documented wire and are **unverified**: no
/// capture of such an endpoint exists yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    /// An endpoint that reuses nothing: `cached_tokens` is 0 on every request. Counts in `usage`. [u: unverified]
    Plain,
    /// `llama-server` with one slot, as captured: [`ReuseModel::LiveAppend`] with a slack of 4 tokens (an exact repeat
    /// re-reads 4) and an echo one token short (an answer sent back is cached less its last token). Counts in `usage`
    /// and in `timings`, a `system_fingerprint` on every answer, no `param` in an error.
    #[default]
    Slot,
    /// A hosted API with a prompt cache: [`ReuseModel::Granular`] with a minimum of 1,024 tokens and steps of 128.
    /// Counts in `usage` only. [u: unverified, from the documented numbers]
    Hosted,
    /// bloomery 0.4.6, as captured: [`ReuseModel::LiveAppend`] with a slack of 1 token and an exact echo. Counts in
    /// `usage` and in `timings` (with `n_ctx`, `n_past` and `cache_ms`), `/health` with its slots, an error that names
    /// the field at fault. The cache routes and `timings.cache_refused` are not modelled yet (design §15.1, M3).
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
    /// `usage` with `prompt_tokens` and `completion_tokens`, no `prompt_tokens_details`, and no `timings`: a server that
    /// reports token totals and nothing about its cache.
    UsageWithoutCached,
    /// `usage` without `prompt_tokens_details` alongside `timings` carrying `prompt_n` and `cache_n`: a server whose
    /// cached count comes from `timings` while `usage` carries only the totals.
    UsageTotalsAndTimings,
    /// `usage` that omits `prompt_tokens_details` when `cached_tokens` is 0 and sends it when a hit occurs.
    UsageOnHit,
    /// Neither: the server reports no counts.
    Unreported,
}

impl CountsMode {
    /// Whether answers carry `usage`.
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

    /// Whether `usage` carries `prompt_tokens_details.cached_tokens` for a request that cached `cached` tokens.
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

    /// Whether answers carry `timings`.
    pub(crate) fn has_timings(self) -> bool {
        matches!(
            self,
            Self::UsageAndTimings | Self::TimingsOnly | Self::UsageTotalsAndTimings
        )
    }
}

/// What the fake's `timings` say of time it did not spend. The fake does no work, so by default its figures are zero and
/// a client reads the counts and never them; a test of a client that shows speed scripts the figures here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Spoken {
    /// Zero milliseconds and zero rates, as a server that did no work writes them.
    #[default]
    Nothing,
    /// `prompt_ms` and `predicted_ms` as given, and the rates they make (`*_per_second`, `*_per_token_ms`): what
    /// `llama-server` and bloomery send. A dialect with only the three counts has no such keys and writes none.
    Rates {
        /// The time to read the prompt it did read again, in milliseconds.
        prompt_ms: u32,
        /// The time to write the answer, in milliseconds.
        predicted_ms: u32,
    },
    /// The same times and no rate keys: a server a client has to divide for.
    Times {
        /// The time to read the prompt it did read again, in milliseconds.
        prompt_ms: u32,
        /// The time to write the answer, in milliseconds.
        predicted_ms: u32,
    },
}

/// Whether the server reads the images a request carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageInput {
    /// Image parts in user messages are read, decoded and counted (the roles that carry one are the dialect's).
    #[default]
    Read,
    /// The server has no image input: a request with an image part is refused with the status and the words the profile's
    /// server uses (500 from `llama-server` started without an `--mmproj`, 400 from a bloomery seat that reads text only;
    /// `Dialect::blind_refusal`). The OpenAI-wire profiles have no captured words, so a server of one that refuses
    /// images does not start.
    Refused,
}

/// Whether the server answers `GET /props`, and what its document says of image input. A client reads the route once, at
/// connect, and takes the server's declared sight from it (design §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PropsRoute {
    /// No such route: the 404 a server without `/props` answers. What the fake did before the route existed, so a test
    /// that does not ask for `/props` is as it was.
    #[default]
    Absent,
    /// The document declares `modalities.vision` true.
    Sees,
    /// The document declares `modalities.vision` false.
    NoImages,
    /// The document answers and has no `modalities` key: a server that does not declare its sight.
    Silent,
}

/// Whether the server lists its models at `GET /v1/models`, and what the answer is. Many hosted OpenAI-compatible APIs
/// have no such route, and a client that asks them for the list is told so by a status or by a body that is no list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelsRoute {
    /// The route lists the builder's models (the default).
    #[default]
    Listed,
    /// No such route: the 404 a server without it answers, for every method.
    Absent,
    /// The route answers 200 with a JSON array, which is no model list (the list is an object with a `data` array).
    Unreadable,
}

/// What a `/props` document declares beyond the server's identity and its sight, in the keys of the captured documents
/// (`tests/shapes/*/03-props.body`, which are captures). A part left `None` is a key the document does not have.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declares {
    /// `default_generation_settings.n_ctx`: the window in tokens.
    pub window: Option<u64>,
    /// `build_info`.
    pub build: Option<String>,
    /// `total_slots`, instead of the profile's 1.
    pub slots: Option<u64>,
    /// `chat_template_caps`: the template's capabilities; `None` leaves the key out.
    pub caps: Option<Caps>,
    /// `thinking_off`.
    pub thinking_off: Option<String>,
    /// `reasoning_budget`, beside `thinking_off` in the top object: `request` says each request takes an integer
    /// `reasoning_budget`, `-1` for no cap.
    pub reasoning_budget: Option<String>,
}

/// What `chat_template_caps` says of tool calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// `supports_tools` (and `supports_tool_calls`).
    pub tools: bool,
    /// `supports_parallel_tool_calls`.
    pub parallel: bool,
}

/// What a server answers every route with before it answers anything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gate {
    /// 503 `unavailable_error` "Loading model" for the first `requests` requests of any route, then ready.
    Loading { requests: usize },
    /// 503 `unavailable_error` with `Retry-After` of `retry_after` seconds, on every request.
    Busy { retry_after: u64 },
    /// 401 on every request that does not carry `Authorization: Bearer <key>`.
    Key(String),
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
    /// Whether `GET /v1/models` is served, and what it answers.
    pub(crate) models_route: ModelsRoute,
    /// How the profile writes what it sends.
    pub(crate) dialect: Dialect,
    /// Whether image parts are read or refused.
    pub(crate) images: ImageInput,
    /// Whether `GET /props` is served, and what it declares.
    pub(crate) props: PropsRoute,
    /// The context window `GET /props` declares in `default_generation_settings.n_ctx`; none by default, as the fake has
    /// no window of its own to declare.
    pub(crate) props_window: Option<u64>,
    /// The time its `timings` claim.
    pub(crate) spoken: Spoken,
    /// What the `/props` document declares beyond the sight.
    pub(crate) declares: Declares,
    /// What every route is answered with first, when the server is not ready, is busy or wants a key.
    pub(crate) gate: Option<Gate>,
    /// The prompt rate `timings` reports, in tokens a second, for the dialects that carry rates; `None` reports 0.
    pub(crate) prompt_rate: Option<u64>,
    /// The prompt rate the first prompt the server reads reports, in place of `prompt_rate`: a server that has just started.
    pub(crate) start_up_rate: Option<u64>,
    /// The model name every answer carries, in place of the request's own: a server that serves another model than the
    /// one asked for.
    pub(crate) answers_as: Option<String>,
}

/// The model id `GET /v1/models` lists, and the name an answer carries when its request names none.
pub(crate) const DEFAULT_MODEL: &str = "tongs-fake";

impl Config {
    /// The settings of a profile.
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
            spoken: Spoken::Nothing,
            declares: Declares::default(),
            gate: None,
            prompt_rate: None,
            start_up_rate: None,
            answers_as: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RE-PIN(2026-12-09): the first fake gave `Slot` a slack of 1 and an exact echo, and made `Bloomery` the same
    /// settings. The captures in `tests/shapes` show otherwise: `llama-server` re-reads 4 tokens of a repeat and caches
    /// 1 token less of an answer sent back (steps 11, 12, 13, 21, 22, 31); bloomery re-reads 1 and caches the answer
    /// whole (steps 11, 12, 13, 31). The numbers are the rows of the table in the crate docs.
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
