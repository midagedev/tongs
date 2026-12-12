//! Speed as the screen says it: decode tokens a second, prompt processing tokens a second, and the wait for the first
//! token, each as the numbers the host measured and the words the UI makes of them.
//!
//! The host (the core's `speed` module) owns what a figure is and where it came from; the UI is given the numbers and
//! the one thing a reader must see of a source: a decode rate that tongs measured on its own clock, which carries a
//! tilde (`~142 tok/s`), where the engine's own is bare. A figure that was not measured is `None` and has no words: there
//! is no zero to show.

use serde::{Deserialize, Serialize};

use crate::event::Tokens;
use crate::show::{Part, SpeedParts};

/// Who said a decode rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateSource {
    /// The engine's own figure.
    Server,
    /// tongs measured it on its own clock, network included: shown with a tilde.
    Clock,
}

/// A decode rate and who said it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeRate {
    /// Thousandths of a token a second.
    pub milli: u64,
    /// Who said it.
    pub source: RateSource,
    /// The rate is over too few tokens to be one (the host's floor): the end-of-turn line leaves it out, `/stats` marks it.
    #[serde(default)]
    pub sample: bool,
}

/// The speed of a run of requests, or of one: what is shown of it. Each part is absent when it was not measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Figures {
    /// The rate the model wrote at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode: Option<DecodeRate>,
    /// The rate the engine read the prompt at, in thousandths of a token a second. Always the engine's own: the clock has
    /// no honest form of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_milli: Option<u64>,
    /// The prompt rate is over too few tokens to be one: left out of the end-of-turn line, marked in `/stats`.
    #[serde(default)]
    pub prompt_sample: bool,
    /// The wait for the first token, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
}

impl Figures {
    /// Nothing measured.
    pub const NONE: Figures = Figures {
        decode: None,
        prompt_milli: None,
        prompt_sample: false,
        first_token_ms: None,
    };

    /// These figures with the parts `parts` leaves out removed, as if they had not been measured: what the end-of-turn
    /// line and `tongs run`'s summary say of them under the person's `show.speed`. `/stats` and `--json` never call it.
    #[must_use]
    pub fn masked(self, parts: SpeedParts) -> Figures {
        Figures {
            decode: self.decode.filter(|_| parts.has(Part::Decode)),
            prompt_milli: self.prompt_milli.filter(|_| parts.has(Part::Prompt)),
            prompt_sample: self.prompt_sample && parts.has(Part::Prompt),
            first_token_ms: self.first_token_ms.filter(|_| parts.has(Part::FirstToken)),
        }
    }

    /// Whether a rate was measured that is no sample: what a turn under a second speaks for.
    #[must_use]
    pub(crate) const fn has_rate(self) -> bool {
        let decode = match self.decode {
            Some(decode) => !decode.sample,
            None => false,
        };
        decode || (self.prompt_milli.is_some() && !self.prompt_sample)
    }

    /// What is shown of the figures after `done in 17s`, in the order a person reads them: the decode rate, the prompt
    /// rate, the wait. A part that was not measured is not here. The chat's end-of-turn line and `tongs run`'s summary
    /// both say these.
    #[must_use]
    pub fn parts(self) -> Vec<String> {
        self.words("first token", Samples::Left)
    }

    /// [`Figures::parts`] for `/stats`, with the wait named `wait` (`first token`, or `first token median` over many
    /// requests) and a rate over too few tokens kept and marked `(sample)` instead of left out.
    pub(crate) fn parts_with(self, wait: &str) -> Vec<String> {
        self.words(wait, Samples::Marked)
    }

    fn words(self, wait: &str, samples: Samples) -> Vec<String> {
        let mut parts = Vec::new();
        let said = |sample: bool| match (sample, samples) {
            (false, _) => Some(""),
            (true, Samples::Marked) => Some(" (sample)"),
            (true, Samples::Left) => None,
        };
        if let Some(decode) = self.decode
            && let Some(mark) = said(decode.sample)
        {
            let tilde = match decode.source {
                RateSource::Server => "",
                RateSource::Clock => "~",
            };
            parts.push(format!("{tilde}{} tok/s{mark}", rate_words(decode.milli)));
        }
        if let Some(milli) = self.prompt_milli
            && let Some(mark) = said(self.prompt_sample)
        {
            parts.push(format!("pp {} tok/s{mark}", rate_words(milli)));
        }
        if let Some(ms) = self.first_token_ms {
            parts.push(format!("{wait} {}", wait_words(ms)));
        }
        parts
    }
}

/// What a part that is only a sample becomes in words.
#[derive(Clone, Copy)]
enum Samples {
    /// Left out: the end-of-turn line says rates, and a rate over a handful of tokens is not one.
    Left,
    /// Kept and marked: `/stats` lists what each request measured.
    Marked,
}

/// One model request as `/stats` lists it: what it reused and read, what it wrote, and what it measured. A count the
/// engine did not report is absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsRequest {
    /// The prompt tokens the engine reused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused: Option<Tokens>,
    /// The prompt tokens the engine computed (`prompt − cached`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computed: Option<Tokens>,
    /// The tokens the model wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<Tokens>,
    /// What it measured: its own rates and its own wait for the first token.
    pub figures: Figures,
    /// From the request sent to the answer whole, in milliseconds.
    pub wall_ms: u64,
}

/// The session's requests added up, as `/stats` lists them: the counts summed over the requests that reported them,
/// the rates as tokens over time, the wait as the median.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsSession {
    /// How many model requests the session's path holds.
    pub requests: u32,
    /// The prompt tokens the engine reused, summed over the requests that reported counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused: Option<Tokens>,
    /// The prompt tokens the engine computed, summed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computed: Option<Tokens>,
    /// The tokens the model wrote, summed over the requests that reported them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<Tokens>,
    /// The decode and prompt rates as totals, and the median wait for the first token.
    pub figures: Figures,
    /// The requests' walls added, in milliseconds.
    pub wall_ms: u64,
}

/// What `/stats` lists: the requests of the last run, and the session's totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsCard {
    /// The model requests of the last run, in order; none when the session holds no answered request.
    pub last_run: Vec<StatsRequest>,
    /// The session's requests, added up.
    pub session: StatsSession,
}

/// A rate in thousandths of a token a second as people read it: `0.5`, `47.2`, `142`, `2.1k`, `12k`, `1.2M`.
#[must_use]
pub fn rate_words(milli: u64) -> String {
    let whole = milli.saturating_add(500) / 1_000;
    if whole < 100 {
        let tenths = milli.saturating_add(50) / 100;
        format!("{}.{}", tenths / 10, tenths % 10)
    } else if whole < 1_000 {
        whole.to_string()
    } else if whole < 9_950 {
        let tenths = whole.saturating_add(50) / 100;
        format!("{}.{}k", tenths / 10, tenths % 10)
    } else if whole < 999_500 {
        format!("{}k", whole.saturating_add(500) / 1_000)
    } else if whole < 9_950_000 {
        let tenths = whole.saturating_add(50_000) / 100_000;
        format!("{}.{}M", tenths / 10, tenths % 10)
    } else {
        format!("{}M", whole.saturating_add(500_000) / 1_000_000)
    }
}

/// A wait as people read it: `85ms`, `0.4s`, `9.9s`, then whole seconds as the status rule says them (`17s`, `1m05s`).
#[must_use]
pub fn wait_words(ms: u64) -> String {
    if ms < 100 {
        format!("{ms}ms")
    } else if ms < 9_950 {
        let tenths = ms.saturating_add(50) / 100;
        format!("{}.{}s", tenths / 10, tenths % 10)
    } else {
        // Rounded to the nearest second, so 9.9 s is followed by 10 s and never by 9 s.
        crate::status::elapsed(ms.saturating_add(500))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_is_said_in_the_fewest_digits_that_keep_it_and_never_rounds_across_a_unit() {
        let table = [
            (500, "0.5"),
            (47_232, "47.2"),
            (99_499, "99.5"),
            (99_500, "100"),
            (142_000, "142"),
            (999_499, "999"),
            (999_500, "1.0k"),
            (2_113_000, "2.1k"),
            (9_949_000, "9.9k"),
            (9_950_000, "10k"),
            (12_400_000, "12k"),
            (1_234_000_000, "1.2M"),
        ];
        for (milli, words) in table {
            assert_eq!(
                rate_words(milli),
                words,
                "{milli} thousandths of a token a second"
            );
        }
    }

    #[test]
    fn a_wait_is_milliseconds_under_a_tenth_of_a_second_then_tenths_then_the_rules_seconds() {
        let table = [
            (0, "0ms"),
            (85, "85ms"),
            (100, "0.1s"),
            (412, "0.4s"),
            (9_949, "9.9s"),
            (9_950, "10s"),
            (17_000, "17s"),
            (65_000, "1m05s"),
        ];
        for (ms, words) in table {
            assert_eq!(wait_words(ms), words, "{ms} ms");
        }
    }

    #[test]
    fn the_parts_are_in_reading_order_and_a_clock_rate_has_its_tilde() {
        let figures = Figures {
            decode: Some(DecodeRate {
                milli: 142_300,
                source: RateSource::Clock,
                sample: false,
            }),
            prompt_milli: Some(2_113_000),
            prompt_sample: false,
            first_token_ms: Some(412),
        };
        assert_eq!(
            figures.parts(),
            ["~142 tok/s", "pp 2.1k tok/s", "first token 0.4s"],
            "decode with its tilde, the prompt rate, the wait"
        );
        let server = Figures {
            decode: Some(DecodeRate {
                milli: 47_232,
                source: RateSource::Server,
                sample: false,
            }),
            ..Figures::NONE
        };
        assert_eq!(
            server.parts(),
            ["47.2 tok/s"],
            "the engine's own rate is bare, and a part not measured is not there"
        );
        assert!(
            Figures::NONE.parts().is_empty(),
            "nothing measured says nothing"
        );
    }

    #[test]
    fn a_sample_is_left_out_of_the_line_and_marked_on_the_card() {
        // The host says which rates are over too few tokens; the words follow it.
        let figures = Figures {
            decode: Some(DecodeRate {
                milli: 54_000,
                source: RateSource::Server,
                sample: true,
            }),
            prompt_milli: Some(2_113_000),
            prompt_sample: true,
            first_token_ms: Some(412),
        };
        assert_eq!(
            figures.parts(),
            ["first token 0.4s"],
            "the end-of-turn line says no rate that is a sample, and keeps the wait"
        );
        assert_eq!(
            figures.parts_with("first token"),
            [
                "54.0 tok/s (sample)",
                "pp 2.1k tok/s (sample)",
                "first token 0.4s"
            ],
            "`/stats` keeps the value and marks it"
        );
        let mixed = Figures {
            prompt_sample: false,
            ..figures
        };
        assert_eq!(
            mixed.parts(),
            ["pp 2.1k tok/s", "first token 0.4s"],
            "each rate is judged alone: the prompt's passes and is said"
        );
    }
}
