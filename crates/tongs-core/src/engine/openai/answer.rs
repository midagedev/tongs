use super::units::Tokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delta<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    CallStart {
        index: u32,
        id: &'a str,
        name: &'a str,
    },
    CallArgs {
        index: u32,
        piece: &'a str,
    },
}

pub trait Sink {
    fn delta(&mut self, delta: Delta<'_>);

    fn heard(&mut self) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub text: String,
    pub reasoning: String,
    pub calls: Vec<Call>,
    pub finish: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reused {
    Reported { prompt: Tokens, cached: Tokens },
    PromptOnly { prompt: Tokens },
    NotReported,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub usage_prompt: Option<Tokens>,
    pub usage_completion: Option<Tokens>,
    pub usage_cached: Option<Tokens>,
    pub timings: Option<TimingsReport>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimingsReport {
    pub prompt_read: Option<Tokens>,
    pub cache: Option<Tokens>,
    pub prompt_rate: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub answer: Answer,
    pub reused: Reused,
    pub completion: Option<Tokens>,
    pub cache_refused: Option<String>,
    pub timed: Timed,
    pub report: Report,
    pub model: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timed {
    pub prompt: Figures,
    pub predicted: Figures,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Figures {
    pub tokens: Option<Tokens>,
    pub micros: Option<u64>,
    pub milli_per_second: Option<u64>,
}
