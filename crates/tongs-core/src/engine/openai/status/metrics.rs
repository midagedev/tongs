use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;

use super::Unreadable;

// PIN(2026-12-14): design value; llama-server's README lists 15 series, so a page this long is not a metrics page.
const MAX_METRIC_LINES: usize = 4096;

// PIN(2026-12-14): 2^53, the largest span in which every whole number is an exact f64.
const EXACT_SPAN: f64 = 9_007_199_254_740_992.0;

// PIN(2026-12-14): 22, the largest power of ten an f64 holds exactly. With at most 2^53 in the digits, one
// multiplication or one division by it is correctly rounded (Clinger, 1990), so no float parser is linked for a sample;
// the one the standard library brings was 13.5 KB [m: aarch64 release, `core::num::dec2flt`]. Past 2^53 the digits
// are rounded once more on the way in, so a value is within one unit in the last place [d]. llama-server streams a
// double at six digits [d: its `server-task.cpp`], bloomery-serve prints the shortest round trip, up to 17 [d:
// `f64::to_string`], which is past 2^53 in 51 % of 400,000 simulated rates [d].
const MAX_POWER: usize = 22;

const POWERS_OF_TEN: [f64; MAX_POWER + 1] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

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
    fn of(text: &str) -> Option<Self> {
        let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
        if unsigned.eq_ignore_ascii_case("nan") {
            return Some(Self::NotFinite(NotFinite::Nan));
        }
        if unsigned.eq_ignore_ascii_case("inf") || unsigned.eq_ignore_ascii_case("infinity") {
            return Some(Self::NotFinite(if text.starts_with('-') {
                NotFinite::NegativeInfinity
            } else {
                NotFinite::PositiveInfinity
            }));
        }
        decimal(text).map(Self::Number)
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
    Some((key, Sample::of(value)?))
}

fn decimal(text: &str) -> Option<f64> {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (mantissa_text, power) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa_text, power)) => (mantissa_text, power.parse::<i32>().ok()?),
        None => (unsigned, 0),
    };
    let (whole, fraction) = mantissa_text.split_once('.').unwrap_or((mantissa_text, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut mantissa: u64 = 0;
    let mut full = false;
    let mut power = power;
    for (byte, behind_point) in whole
        .bytes()
        .map(|byte| (byte, false))
        .chain(fraction.bytes().map(|byte| (byte, true)))
    {
        let digit = byte.checked_sub(b'0').filter(|digit| *digit <= 9)?;
        let held = mantissa
            .checked_mul(10)
            .and_then(|tens| tens.checked_add(u64::from(digit)))
            .filter(|_| !full);
        match (held, behind_point) {
            (Some(next), true) => {
                mantissa = next;
                power = power.checked_sub(1)?;
            }
            (Some(next), false) => mantissa = next,
            (None, true) => full = true,
            (None, false) => {
                full = true;
                power = power.checked_add(1)?;
            }
        }
    }
    let scale = *POWERS_OF_TEN.get(usize::try_from(power.unsigned_abs()).ok()?)?;
    let exact = to_f64(mantissa);
    let value = if power < 0 {
        exact / scale
    } else {
        exact * scale
    };
    Some(if negative { -value } else { value })
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a mantissa past 2^53 is rounded to the nearest double, which the PIN above counts"
)]
const fn to_f64(mantissa: u64) -> f64 {
    mantissa as f64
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
