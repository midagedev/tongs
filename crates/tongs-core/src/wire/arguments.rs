use std::borrow::Cow;

use serde_json::{Map, Value};

const NONE: &str = "{}";
const UNICODE_ESCAPE: usize = 5;

// WHY: a server that reads the arguments of a past call as JSON answers 400 to every later request of the session.
pub(super) fn sent(arguments: &str) -> Cow<'_, str> {
    if is_object(arguments) {
        return Cow::Borrowed(arguments);
    }
    closed(arguments).map_or(Cow::Borrowed(NONE), Cow::Owned)
}

fn is_object(text: &str) -> bool {
    serde_json::from_str::<Map<String, Value>>(text).is_ok()
}

fn closed(arguments: &str) -> Option<String> {
    let mut text = String::with_capacity(arguments.len());
    let mut open = Vec::new();
    let mut whole_until = 0;
    let mut quoted = false;
    let mut escape: Option<(usize, usize)> = None;
    for char in arguments.chars() {
        if let Some((start, length)) = escape {
            let length = if text.len() == start + 1 && char == 'u' {
                UNICODE_ESCAPE
            } else {
                length
            };
            text.push(char);
            escape = (text.len() <= start + length).then_some((start, length));
            continue;
        }
        match char {
            '\\' if quoted => escape = Some((text.len(), 1)),
            '"' => quoted = !quoted,
            '\n' if quoted => {
                text.push_str("\\n");
                continue;
            }
            '\t' if quoted => {
                text.push_str("\\t");
                continue;
            }
            ',' if !quoted => whole_until = text.len(),
            _ => {}
        }
        text.push(char);
        if !quoted {
            match char {
                '{' => open.push('}'),
                '[' => open.push(']'),
                '}' | ']' if open.pop().is_some() => {}
                _ => continue,
            }
            whole_until = text.len();
        }
    }
    let ends: String = open.iter().rev().collect();
    let last_whole = format!("{}{ends}", text.get(..whole_until)?);
    if let Some((start, _)) = escape {
        text.truncate(start);
    }
    if quoted {
        text.push('"');
    }
    text.push_str(&ends);
    [text, last_whole].into_iter().find(|text| is_object(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_object_is_sent_byte_for_byte() {
        for whole in [r#"{"path": "a"}"#, "{}", " {\"a\":[1,{}]}\n"] {
            assert_eq!(sent(whole), whole, "a whole object is not touched");
        }
    }

    #[test]
    fn cut_arguments_are_closed_where_they_were_cut() {
        for (cut, closed) in [
            (r#"{"command":"cd /"#, r#"{"command":"cd /"}"#),
            (r#"{"command":"a \"#, r#"{"command":"a "}"#),
            (r#"{"command":"a \\"#, r#"{"command":"a \\"}"#),
            (r#"{"command":"a \u00e"#, r#"{"command":"a "}"#),
            (r#"{"command":"a \u00e9"#, r#"{"command":"a \u00e9"}"#),
            (r#"{"a":1,"#, r#"{"a":1}"#),
            (r#"{"items":[{"text":"x {"#, r#"{"items":[{"text":"x {"}]}"#),
            (r#"{"path":"w","content":"#, r#"{"path":"w"}"#),
            (r#"{"a":1} b"#, r#"{"a":1}"#),
            (r#"{"a":1}}"#, r#"{"a":1}"#),
            (r#"{"path":"w","cont"#, r#"{"path":"w"}"#),
            (r#"{"path":"w","content":"hi \ud83d"#, r#"{"path":"w"}"#),
            (r#"{"items":[{"a":1},{"b":"#, r#"{"items":[{"a":1},{}]}"#),
        ] {
            assert_eq!(sent(cut), closed, "{cut}");
        }
    }

    #[test]
    fn what_cannot_be_closed_is_an_empty_object() {
        for text in [
            "",
            "null",
            "[1]",
            "x",
            r#"{"comm"#,
            r#"{"a":"#,
            r#"{"a":"\ud83d"#,
            r#"{"a":"\ud83d"}"#,
            r#"{"a":1e999}"#,
        ] {
            assert_eq!(sent(text), NONE, "{text}");
        }
    }

    #[test]
    fn a_line_break_written_raw_in_a_string_is_escaped() {
        assert_eq!(sent("{\"command\":\"a\n\tb\"}"), r#"{"command":"a\n\tb"}"#);
    }

    #[test]
    fn an_object_nested_past_the_parsers_limit_is_not_sent() {
        let deep = format!(r#"{{"a":{}{}}}"#, "[".repeat(200), "]".repeat(200));
        assert_eq!(sent(&deep), NONE);
    }

    #[test]
    fn every_cut_of_a_call_is_sent_as_an_object() {
        let whole = r#"{"path":"a\n\u00e9\\.txt","items":[{"n":-1.5e3,"on":true},null],"text":"가 \"b\" {["}"#;
        for (at, _) in whole.char_indices() {
            let text = sent(&whole[..at]);
            assert!(
                serde_json::from_str::<Map<String, Value>>(&text).is_ok(),
                "cut at {at}: {text}"
            );
        }
    }
}
