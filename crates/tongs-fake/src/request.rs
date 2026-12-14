use serde_json::Value;

use crate::api_error::ApiError;
use crate::config::ImageInput;
use crate::dialect::{BlindRefusal, Dialect, ImageRoles};
use crate::image::{PLACEHOLDER, SeenImage, read_data_url};

#[derive(Debug)]
pub(crate) struct ChatRequest {
    pub(crate) model: Option<String>,
    pub(crate) messages: Vec<Value>,
    pub(crate) images: Vec<SeenImage>,
    pub(crate) stream: bool,
    pub(crate) include_usage: bool,
    pub(crate) tools: Option<Value>,
    pub(crate) chat_template_kwargs: Option<Value>,
}

impl ChatRequest {
    pub(crate) fn parse(
        body: &[u8],
        dialect: Dialect,
        input: ImageInput,
    ) -> Result<Self, Box<ApiError>> {
        let value: Value = serde_json::from_slice(body)
            .map_err(|source| refuse(format!("invalid JSON body: {source}"), None))?;
        let Value::Object(fields) = &value else {
            return Err(refuse(
                format!("the body must be a JSON object, not {}", kind_of(&value)),
                None,
            ));
        };
        let Some(Value::Array(messages)) = fields.get("messages") else {
            return Err(refuse(
                "'messages' is required and must be an array".to_owned(),
                Some("messages"),
            ));
        };
        if messages.is_empty() {
            return Err(refuse("'messages' is empty".to_owned(), Some("messages")));
        }
        check_messages(messages, dialect)?;
        let mut messages = messages.clone();
        let images = read_images(&mut messages, dialect, input)?;
        let tools = match fields.get("tools") {
            None | Some(Value::Null) => None,
            Some(Value::Array(tools)) if tools.is_empty() => None,
            Some(tools @ Value::Array(list)) => {
                if dialect.follows_openai_schema() {
                    check_tool_specs(list)?;
                }
                Some(tools.clone())
            }
            Some(other) => {
                return Err(refuse(
                    format!("tools must be an array, not {}", kind_of(other)),
                    Some("tools"),
                ));
            }
        };
        let stream = flag(fields.get("stream"), "stream")?;
        let include_usage = match fields.get("stream_options") {
            None | Some(Value::Null) => false,
            Some(Value::Object(options)) => flag(options.get("include_usage"), "stream_options")?,
            Some(other) => {
                return Err(refuse(
                    format!("stream_options must be an object, not {}", kind_of(other)),
                    Some("stream_options"),
                ));
            }
        };
        Ok(Self {
            model: fields
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned),
            messages,
            images,
            stream,
            include_usage,
            tools,
            chat_template_kwargs: fields
                .get("chat_template_kwargs")
                .filter(|value| !value.is_null())
                .cloned(),
        })
    }
}

fn refuse(message: String, param: Option<&str>) -> Box<ApiError> {
    Box::new(ApiError::invalid_request(message, param))
}

fn flag(value: Option<&Value>, param: &str) -> Result<bool, Box<ApiError>> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(other) => Err(refuse(
            format!("{param} must be a boolean, not {}", kind_of(other)),
            Some(param),
        )),
    }
}

fn check_messages(messages: &[Value], dialect: Dialect) -> Result<(), Box<ApiError>> {
    for (index, message) in messages.iter().enumerate() {
        let Value::Object(fields) = message else {
            return Err(refuse(
                format!(
                    "messages[{index}] must be an object, not {}",
                    kind_of(message)
                ),
                Some("messages"),
            ));
        };
        if !fields.get("role").is_some_and(Value::is_string) {
            return Err(refuse(
                format!("messages[{index}] needs a string 'role'"),
                Some("messages"),
            ));
        }
        match fields.get("content") {
            None | Some(Value::Null | Value::String(_) | Value::Array(_)) => {}
            Some(other) => {
                return Err(refuse(
                    format!(
                        "messages[{index}].content must be a string or an array of parts, not {}",
                        kind_of(other)
                    ),
                    Some("messages"),
                ));
            }
        }
    }
    if dialect.follows_openai_schema() {
        check_tool_traffic(messages)?;
    }
    Ok(())
}

fn read_images(
    messages: &mut [Value],
    dialect: Dialect,
    input: ImageInput,
) -> Result<Vec<SeenImage>, Box<ApiError>> {
    let mut seen = Vec::new();
    for (index, message) in messages.iter_mut().enumerate() {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let Some(Value::Array(parts)) = message.get_mut("content") else {
            continue;
        };
        for (at, part) in parts.iter_mut().enumerate() {
            if part.get("type").and_then(Value::as_str) != Some("image_url") {
                continue;
            }
            if role != "user" && dialect.image_roles() == ImageRoles::UserOnly {
                return Err(refuse(Dialect::role_refusal(&role), Some("messages")));
            }
            if input == ImageInput::Refused
                && let Some(refusal) = dialect.blind_refusal()
            {
                return Err(match refusal {
                    BlindRefusal::InvalidRequest(words) => {
                        refuse(words.to_owned(), Some("messages"))
                    }
                    BlindRefusal::ServerError(words) => Box::new(ApiError::server_error(words)),
                });
            }
            let place = format!("messages[{index}].content[{at}].image_url.url");
            let Some(Value::String(url)) = part.pointer_mut("/image_url/url") else {
                return Err(refuse(
                    format!("{place} must be a string"),
                    Some("messages"),
                ));
            };
            let image = read_data_url(url).map_err(|error| {
                refuse(
                    format!("{place} must be a base64 image data: URL: {error}"),
                    Some("messages"),
                )
            })?;
            *url = format!("{PLACEHOLDER}{}", image.sha256());
            seen.push(image);
        }
    }
    Ok(seen)
}

impl ChatRequest {
    pub(crate) fn echo_images(&self) -> String {
        let mut lines = vec![format!("images: {}", self.images.len())];
        lines.extend(self.images.iter().map(|image| {
            format!(
                "{} {} bytes sha256 {}",
                image.media,
                image.bytes.len(),
                image.sha256()
            )
        }));
        lines.join("\n")
    }
}

fn check_tool_specs(tools: &[Value]) -> Result<(), Box<ApiError>> {
    for (index, tool) in tools.iter().enumerate() {
        let is_function = tool.get("type").and_then(Value::as_str) == Some("function");
        let named = tool.pointer("/function/name").is_some_and(Value::is_string);
        if !(is_function && named) {
            return Err(refuse(
                format!(
                    "tools[{index}] must be {{\"type\": \"function\", \"function\": {{\"name\": ...}}}}"
                ),
                Some("tools"),
            ));
        }
    }
    Ok(())
}

fn check_tool_traffic(messages: &[Value]) -> Result<(), Box<ApiError>> {
    let mut open_calls: Vec<&str> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                open_calls.clear();
                let calls = message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice);
                for (call_index, call) in calls.iter().enumerate() {
                    if let Some(arguments) = call.pointer("/function/arguments")
                        && !arguments.is_string()
                    {
                        return Err(refuse(
                            format!(
                                "messages[{index}].tool_calls[{call_index}].function.arguments must be a string, not {}",
                                kind_of(arguments)
                            ),
                            Some("messages"),
                        ));
                    }
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        open_calls.push(id);
                    }
                }
            }
            Some("tool") => {
                let Some(id) = message.get("tool_call_id").and_then(Value::as_str) else {
                    return Err(refuse(
                        format!(
                            "messages[{index}] is a tool message and needs a string 'tool_call_id'"
                        ),
                        Some("messages"),
                    ));
                };
                if !open_calls.contains(&id) {
                    return Err(refuse(
                        format!(
                            "messages[{index}].tool_call_id {id:?} answers no tool call of the assistant message before it"
                        ),
                        Some("messages"),
                    ));
                }
            }
            _ => open_calls.clear(),
        }
    }
    Ok(())
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse(body: &Value, dialect: Dialect) -> Result<ChatRequest, Box<ApiError>> {
        ChatRequest::parse(body.to_string().as_bytes(), dialect, ImageInput::Read)
    }

    fn refused(body: &Value, dialect: Dialect) -> String {
        match parse(body, dialect) {
            Ok(request) => format!("accepted: {request:?}"),
            Err(error) => String::from_utf8_lossy(&error.body(crate::dialect::ParamField::Always))
                .into_owned(),
        }
    }

    #[test]
    fn a_tool_result_must_answer_a_call_on_the_openai_wire_only() {
        let call =
            json!({"id": "c1", "type": "function", "function": {"name": "f", "arguments": "{}"}});
        let paired = json!({"messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": "", "tool_calls": [call]},
            {"role": "tool", "tool_call_id": "c1", "content": "ok"},
        ]});
        let orphan = json!({"messages": [
            {"role": "user", "content": "go"},
            {"role": "tool", "tool_call_id": "c1", "content": "ok"},
        ]});
        assert!(
            parse(&paired, Dialect::OpenAi).is_ok(),
            "a result that answers its call is accepted"
        );
        assert!(
            refused(&orphan, Dialect::OpenAi).contains("answers no tool call"),
            "a result with no call before it is refused on OpenAI's wire"
        );
        assert!(
            parse(&orphan, Dialect::Llama).is_ok() && parse(&orphan, Dialect::Bloomery).is_ok(),
            "the captured servers' sources do not refuse it, so their dialects accept it"
        );
    }

    #[test]
    fn empty_tools_are_no_tools() {
        let request = parse(
            &json!({"messages": [{"role": "user", "content": "x"}], "tools": []}),
            Dialect::Bloomery,
        );
        assert!(
            request.is_ok_and(|request| request.tools.is_none()),
            "an empty tool list is dropped so it shares a prefix with a request that has none"
        );
    }
}
