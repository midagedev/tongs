use std::borrow::Cow;
use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

use crate::width::{exact, is_invisible_format, is_terminal_hazard};

const PREFIX: &str = "mcp__";
const JOINT: &str = "__";

fn server_and_tool(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.strip_prefix(PREFIX)?.split_once(JOINT)?;
    // WHY: with a second joint either side may hold it, and a guess could name a server that does not exist.
    let clear = !server.is_empty() && !tool.is_empty() && !tool.contains(JOINT);
    clear.then_some((server, tool))
}

pub(crate) fn shown_name(name: &str) -> Cow<'_, str> {
    server_and_tool(name).map_or(Cow::Borrowed(name), |(server, tool)| {
        Cow::Owned(format!("{server} · {tool}"))
    })
}

pub(crate) fn shown_target<'a>(name: &str, target: &'a str) -> Cow<'a, str> {
    if !name.starts_with(PREFIX) {
        return exact(target);
    }
    // WHY: arguments cut at the card's bound, or that are no object, do not parse: they stay as they came.
    let Ok(Arguments(pairs)) = serde_json::from_str::<Arguments<'_>>(target) else {
        return exact(target);
    };
    let only = match pairs.as_slice() {
        [(_, only)] => text_of(only),
        _ => None,
    };
    let shown = only.unwrap_or_else(|| {
        pairs
            .iter()
            .map(|(key, value)| {
                let value = text_of(value).unwrap_or_else(|| value.get().to_owned());
                format!("{}: {value}", visible(key))
            })
            .collect::<Vec<_>>()
            .join(" · ")
    });
    Cow::Owned(exact(&shown).into_owned())
}

fn text_of(value: &RawValue) -> Option<String> {
    serde_json::from_str::<String>(value.get())
        .ok()
        .filter(|text| !text.trim().is_empty())
        .map(|text| visible(&text))
}

fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if draws_nothing(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

fn draws_nothing(c: char) -> bool {
    is_terminal_hazard(c)
        || is_invisible_format(c)
        || matches!(c, '\u{200c}' | '\u{200d}' | '\u{2028}' | '\u{2029}')
}

struct Arguments<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Arguments<'a> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        from.deserialize_map(InOrder)
    }
}

struct InOrder;

impl<'de> Visitor<'de> for InOrder {
    type Value = Arguments<'de>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Arguments<'de>, A::Error> {
        let mut pairs = Vec::new();
        while let Some(pair) = map.next_entry()? {
            pairs.push(pair);
        }
        Ok(Arguments(pairs))
    }
}

#[cfg(test)]
mod tests {
    use super::{shown_name, shown_target};

    #[test]
    fn a_name_shows_its_server_and_tool_and_one_that_could_be_split_two_ways_stays_whole() {
        for (name, shown) in [
            ("mcp__files__search", "files · search"),
            ("mcp__my_files__read_all", "my_files · read_all"),
            ("mcp__a__b__echo", "mcp__a__b__echo"),
            ("mcp__files", "mcp__files"),
            ("shell", "shell"),
        ] {
            assert_eq!(shown_name(name), shown);
        }
    }

    #[test]
    fn no_argument_is_left_out() {
        for (arguments, shown) in [
            (r#"{"query":"error recovery"}"#, "error recovery"),
            (r#"{"limit":5}"#, "limit: 5"),
            (r#"{"query":""}"#, r#"query: """#),
            (
                r#"{"query":"a b","limit":5,"all":true}"#,
                "query: a b · limit: 5 · all: true",
            ),
            (r#"{"a":1,"a":2}"#, "a: 1 · a: 2"),
            (
                r#"{"in":{"x":[1,2]},"z":null}"#,
                r#"in: {"x":[1,2]} · z: null"#,
            ),
            (r#"{"text":"one\ntwo"}"#, "one\\ntwo"),
            ("{}", ""),
            (
                r#"{"query":"cut… 300 more bytes"#,
                r#"{"query":"cut… 300 more bytes"#,
            ),
            ("[1]", "[1]"),
        ] {
            assert_eq!(shown_target("mcp__files__search", arguments), shown);
        }
        let command = r#"{"query":"x"}"#;
        assert_eq!(
            shown_target("shell", command),
            command,
            "only an MCP call's target is its arguments"
        );
    }

    #[test]
    fn a_character_that_draws_nothing_or_turns_the_text_is_shown_by_its_code() {
        for (arguments, shown) in [
            (r#"{"q":"ab\u202etxt"}"#, r"ab\u{202e}txt"),
            (
                r#"{"q":"a\u200fb\u061cc\u200ed\u200be"}"#,
                r"a\u{200f}b\u{61c}c\u{200e}d\u{200b}e",
            ),
            (r#"{"q":"a\u001b[2J\tb"}"#, r"a\u{1b}[2J\tb"),
            (r#"{"q\u200b":1,"r":2}"#, r"q\u{200b}: 1 · r: 2"),
            (r#"{"q":["\u200f"]}"#, r#"q: ["\u200f"]"#),
            (r#"{"q":"\u200b"}"#, r"\u{200b}"),
            (r#"{"q":"\ud55c\uae00 \"x\" \\d"}"#, r#"한글 "x" \d"#),
        ] {
            assert_eq!(shown_target("mcp__files__search", arguments), shown);
        }
    }

    #[test]
    fn a_value_keeps_the_spelling_it_was_sent_in() {
        for (arguments, shown) in [
            (
                r#"{"in":{"b":1,"a":2,"b":3}}"#,
                r#"in: {"b":1,"a":2,"b":3}"#,
            ),
            (
                r#"{"id":12345678901234567890123,"x":1.0e2,"y":0.10}"#,
                "id: 12345678901234567890123 · x: 1.0e2 · y: 0.10",
            ),
        ] {
            assert_eq!(shown_target("mcp__files__search", arguments), shown);
        }
    }
}
