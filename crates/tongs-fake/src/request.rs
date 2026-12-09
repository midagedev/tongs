//! The chat request as the fake reads it: the fields it uses, checked, with unknown fields ignored.

use serde::Deserialize;
use serde_json::Value;

use crate::wire::ApiError;

/// `POST /v1/chat/completions`, the fields the fake acts on.
#[derive(Debug, Deserialize)]
pub(crate) struct ChatRequest {
    /// The model name, echoed in the answer; the fake serves any.
    pub(crate) model: Option<String>,
    /// The messages, each a JSON object with a string `role`; checked by [`ChatRequest::parse`].
    pub(crate) messages: Vec<Value>,
    /// Whether the answer is a server-sent event stream.
    #[serde(default)]
    pub(crate) stream: bool,
    /// Options of the stream.
    #[serde(default)]
    pub(crate) stream_options: StreamOptions,
    /// Tool specs; part of the header unit of the prompt.
    pub(crate) tools: Option<Value>,
    /// Template render settings; part of the header unit of the prompt.
    pub(crate) chat_template_kwargs: Option<Value>,
}

/// `stream_options`.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct StreamOptions {
    /// Whether a stream ends with a chunk carrying `usage` (a stream without this reports none, as OpenAI's does).
    #[serde(default)]
    pub(crate) include_usage: bool,
}

impl ChatRequest {
    /// Reads a request body. A body that is not JSON of this shape, or whose `messages` is empty or holds an entry
    /// without a string `role`, is a 400 with the reason.
    pub(crate) fn parse(body: &[u8]) -> Result<Self, ApiError> {
        let request: Self = serde_json::from_slice(body).map_err(|source| {
            ApiError::invalid_request(format!("the body is not a chat request: {source}"))
        })?;
        if request.messages.is_empty() {
            return Err(ApiError::invalid_request("messages is empty".to_owned()));
        }
        if let Some(index) = request
            .messages
            .iter()
            .position(|message| !message.get("role").is_some_and(Value::is_string))
        {
            return Err(ApiError::invalid_request(format!(
                "messages[{index}] has no string role"
            )));
        }
        Ok(request)
    }
}
