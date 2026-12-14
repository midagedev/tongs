use std::time::{Duration, Instant};

use hyper::StatusCode;

use crate::image::SeenImage;
use crate::units::Tokens;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub body: String,
    pub status: StatusCode,
    pub prompt_tokens: Option<Tokens>,
    pub cached_tokens: Option<Tokens>,
    pub images: Vec<SeenImage>,
    pub answer: Vec<u8>,
    pub first_byte_at: Instant,
    pub answer_last_byte_at: Option<Instant>,
    pub deltas_sent: usize,
    pub client_left_at: Option<Instant>,
}

impl RecordedRequest {
    #[must_use]
    pub fn gap_since(&self, previous: &Self) -> Option<Duration> {
        let sent = previous.answer_last_byte_at?;
        self.first_byte_at.checked_duration_since(sent)
    }
}
