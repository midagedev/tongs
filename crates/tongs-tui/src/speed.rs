use serde::{Deserialize, Serialize};

use crate::event::Tokens;
use crate::show::{Part, SpeedParts};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateSource {
    Server,
    Clock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeRate {
    pub milli: u64,
    pub source: RateSource,
    #[serde(default)]
    pub sample: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Figures {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode: Option<DecodeRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_milli: Option<u64>,
    #[serde(default)]
    pub prompt_sample: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
}

impl Figures {
    pub const NONE: Figures = Figures {
        decode: None,
        prompt_milli: None,
        prompt_sample: false,
        first_token_ms: None,
    };

    #[must_use]
    pub fn masked(self, parts: SpeedParts) -> Figures {
        Figures {
            decode: self.decode.filter(|_| parts.has(Part::Decode)),
            prompt_milli: self.prompt_milli.filter(|_| parts.has(Part::Prompt)),
            prompt_sample: self.prompt_sample && parts.has(Part::Prompt),
            first_token_ms: self.first_token_ms.filter(|_| parts.has(Part::FirstToken)),
        }
    }

    #[must_use]
    pub(crate) const fn has_rate(self) -> bool {
        let decode = match self.decode {
            Some(decode) => !decode.sample,
            None => false,
        };
        decode || (self.prompt_milli.is_some() && !self.prompt_sample)
    }

    #[must_use]
    pub fn parts(self) -> Vec<String> {
        self.words("first token", Samples::Left)
    }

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

#[derive(Clone, Copy)]
enum Samples {
    Left,
    Marked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computed: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<Tokens>,
    pub figures: Figures,
    pub wall_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsSession {
    pub requests: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computed: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<Tokens>,
    pub figures: Figures,
    pub wall_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsCard {
    pub last_run: Vec<StatsRequest>,
    pub session: StatsSession,
}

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

#[must_use]
pub fn wait_words(ms: u64) -> String {
    if ms < 100 {
        format!("{ms}ms")
    } else if ms < 9_950 {
        let tenths = ms.saturating_add(50) / 100;
        format!("{}.{}s", tenths / 10, tenths % 10)
    } else {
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
