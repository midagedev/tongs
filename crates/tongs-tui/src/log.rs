use crate::msg::Msg;
use std::fmt;

#[derive(Debug)]
pub struct LogError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "log line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for LogError {}

pub fn encode(msgs: &[Msg]) -> Result<String, LogError> {
    let mut out = String::new();
    for (index, msg) in msgs.iter().enumerate() {
        let line = serde_json::to_string(msg).map_err(|e| LogError {
            line: index + 1,
            message: e.to_string(),
        })?;
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

pub fn decode(log: &str) -> Result<Vec<Msg>, LogError> {
    let mut msgs = Vec::new();
    for (index, line) in log.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let msg = serde_json::from_str(line).map_err(|e| LogError {
            line: index + 1,
            message: e.to_string(),
        })?;
        msgs.push(msg);
    }
    Ok(msgs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Mono, Stop, Tokens, UiEvent, UiVerdict, WaitKind};
    use crate::msg::Key;

    fn sample() -> Vec<Msg> {
        vec![
            Msg::Resize { cols: 80, rows: 24 },
            Msg::Tick { at: Mono(80) },
            Msg::Key(Key::char('한')),
            Msg::Paste {
                text: "a\nb".to_owned(),
            },
            Msg::Focus { focused: false },
            Msg::Event(UiEvent::Wait {
                kind: WaitKind::Engine {
                    reread: Tokens(14_000),
                },
                since: Mono(0),
            }),
            Msg::Event(UiEvent::Usage {
                reused: Some(Tokens(8_800)),
                reread: Some(Tokens(1_200)),
                verdict: Some(UiVerdict::Displaced {
                    why: "branch switch".to_owned(),
                }),
            }),
            Msg::Event(UiEvent::TurnEnded { stop: Stop::Done }),
        ]
    }

    #[test]
    fn a_log_reads_back_as_written() {
        let text = encode(&sample()).unwrap_or_default();
        assert_eq!(text.lines().count(), 8, "one line per message");
        assert_eq!(
            decode(&text).ok(),
            Some(sample()),
            "every message survives the round trip"
        );
    }

    #[test]
    fn blank_lines_between_messages_are_skipped() {
        let log = "\n{\"msg\":\"focus\",\"focused\":true}\n   \n\n{\"msg\":\"focus\",\"focused\":false}\n";
        assert_eq!(
            decode(log).ok(),
            Some(vec![
                Msg::Focus { focused: true },
                Msg::Focus { focused: false }
            ]),
            "a hand-edited log may have blank lines"
        );
    }

    #[test]
    fn a_bad_line_is_named() {
        let err = decode("{\"msg\":\"focus\",\"focused\":true}\nnot json\n").err();
        assert_eq!(
            err.map(|e| e.line),
            Some(2),
            "the error names the line, so a damaged log is not replayed halfway"
        );
    }

    #[test]
    fn tags_do_not_collide() {
        let text = encode(&[Msg::Event(UiEvent::Wait {
            kind: WaitKind::FirstToken,
            since: Mono(5),
        })])
        .unwrap_or_default();
        assert_eq!(
            text,
            "{\"msg\":\"event\",\"event\":\"wait\",\"kind\":{\"for\":\"first_token\"},\"since\":5}\n",
            "the message tag, the event tag and the wait kind each have their own key"
        );
    }
}
