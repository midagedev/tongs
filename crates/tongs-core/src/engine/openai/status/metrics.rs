use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;

use super::Unreadable;

// PIN(2026-12-14): design value; llama-server's README lists 15 series, so a page this long is not a metrics page.
const MAX_METRIC_LINES: usize = 4096;

// PIN(2026-12-14): 2^53, the largest span in which every whole number is an exact f64.
const EXACT_SPAN: f64 = 9_007_199_254_740_992.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    TokensPerSecond,
    Tokens,
    Requests,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    PromptRate,
    PredictedRate,
    PromptTotal,
    PredictedTotal,
    Processing,
    Deferred,
    ContextMax,
}

impl Known {
    pub const ALL: [Self; 7] = [
        Self::PromptRate,
        Self::PredictedRate,
        Self::PromptTotal,
        Self::PredictedTotal,
        Self::Processing,
        Self::Deferred,
        Self::ContextMax,
    ];

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::PromptRate => "llamacpp:prompt_tokens_seconds",
            Self::PredictedRate => "llamacpp:predicted_tokens_seconds",
            Self::PromptTotal => "llamacpp:prompt_tokens_total",
            Self::PredictedTotal => "llamacpp:tokens_predicted_total",
            Self::Processing => "llamacpp:requests_processing",
            Self::Deferred => "llamacpp:requests_deferred",
            Self::ContextMax => "llamacpp:n_tokens_max",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PromptRate => "prompt throughput",
            Self::PredictedRate => "generation throughput",
            Self::PromptTotal => "prompt tokens processed",
            Self::PredictedTotal => "generation tokens processed",
            Self::Processing => "requests processing",
            Self::Deferred => "requests deferred",
            Self::ContextMax => "context size high watermark",
        }
    }

    #[must_use]
    pub const fn unit(self) -> Unit {
        match self {
            Self::PromptRate | Self::PredictedRate => Unit::TokensPerSecond,
            Self::PromptTotal | Self::PredictedTotal | Self::ContextMax => Unit::Tokens,
            Self::Processing | Self::Deferred => Unit::Requests,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum NotFinite {
    #[serde(rename = "NaN")]
    Nan,
    #[serde(rename = "+Inf")]
    PositiveInfinity,
    #[serde(rename = "-Inf")]
    NegativeInfinity,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Sample {
    Number(f64),
    NotFinite(NotFinite),
}

impl Sample {
    fn of(value: f64) -> Self {
        if value.is_nan() {
            Self::NotFinite(NotFinite::Nan)
        } else if value.is_infinite() && value.is_sign_positive() {
            Self::NotFinite(NotFinite::PositiveInfinity)
        } else if value.is_infinite() {
            Self::NotFinite(NotFinite::NegativeInfinity)
        } else {
            Self::Number(value)
        }
    }

    #[must_use]
    pub fn whole(self) -> Option<u64> {
        match self {
            Self::Number(value) if value.fract().abs() < f64::EPSILON => exact(value),
            Self::Number(_) | Self::NotFinite(_) => None,
        }
    }

    #[must_use]
    pub fn thousandths(self) -> Option<u64> {
        match self {
            Self::Number(value) => exact((value * 1_000.0).round()),
            Self::NotFinite(_) => None,
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the range check keeps the value finite, not negative and below 2^53, where the conversion is exact"
)]
fn exact(value: f64) -> Option<u64> {
    (0.0..EXACT_SPAN)
        .contains(&value)
        .then_some(value.trunc() as u64)
}

impl fmt::Display for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(value) => write!(f, "{value}"),
            Self::NotFinite(NotFinite::Nan) => f.write_str("NaN"),
            Self::NotFinite(NotFinite::PositiveInfinity) => f.write_str("+Inf"),
            Self::NotFinite(NotFinite::NegativeInfinity) => f.write_str("-Inf"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MetricsView {
    pub series: BTreeMap<String, Sample>,
    pub unreadable_lines: usize,
    pub cut_at_lines: Option<usize>,
}

impl MetricsView {
    #[must_use]
    pub fn known(&self) -> Vec<(Known, Sample)> {
        Known::ALL
            .into_iter()
            .filter_map(|known| self.series.get(known.key()).map(|sample| (known, *sample)))
            .collect()
    }

    #[must_use]
    pub fn other(&self) -> usize {
        self.series.len().saturating_sub(self.known().len())
    }
}

pub(super) fn parse(body: &[u8]) -> Result<MetricsView, Unreadable> {
    let text = std::str::from_utf8(body).map_err(|_| Unreadable::NotText)?;
    let mut view = MetricsView::default();
    let mut read = 0usize;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if read == MAX_METRIC_LINES {
            view.cut_at_lines = Some(MAX_METRIC_LINES);
            break;
        }
        read += 1;
        match series(line) {
            Some((key, sample)) if !view.series.contains_key(key) => {
                view.series.insert(key.to_owned(), sample);
            }
            Some(_) | None => view.unreadable_lines += 1,
        }
    }
    match (view.series.is_empty(), view.unreadable_lines) {
        (false, _) => Ok(view),
        (true, 0) => Err(Unreadable::NoMetrics),
        (true, lines) => Err(Unreadable::NoReadableMetrics { lines }),
    }
}

fn series(line: &str) -> Option<(&str, Sample)> {
    let (key, rest) = line.split_at_checked(key_end(line)?)?;
    let mut words = rest.split_whitespace();
    let value = words.next()?;
    let stamp = words.next();
    if words.next().is_some() || stamp.is_some_and(|stamp| stamp.parse::<i64>().is_err()) {
        return None;
    }
    let number: f64 = value.parse().ok()?;
    Some((key, Sample::of(number)))
}

fn key_end(line: &str) -> Option<usize> {
    let at = line.find(['{', ' ', '\t'])?;
    if line.get(at..)?.starts_with('{') {
        labels_end(line, at)
    } else {
        Some(at)
    }
}

fn labels_end(line: &str, open: usize) -> Option<usize> {
    let mut quoted = false;
    let mut escaped = false;
    for (at, c) in line.char_indices().skip_while(|(at, _)| *at <= open) {
        match (escaped, quoted, c) {
            (true, _, _) => escaped = false,
            (false, true, '\\') => escaped = true,
            (false, _, '"') => quoted = !quoted,
            (false, false, '}') => return Some(at + 1),
            (false, _, _) => {}
        }
    }
    None
}
