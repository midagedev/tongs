use std::borrow::Cow;
use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;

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
        return Cow::Borrowed(target);
    }
    // WHY: arguments cut at the card's bound, or that are no object, do not parse: they stay as they came.
    let Ok(Arguments(pairs)) = serde_json::from_str::<Arguments>(target) else {
        return Cow::Borrowed(target);
    };
    Cow::Owned(match pairs.as_slice() {
        [(_, Value::String(only))] if !only.trim().is_empty() => one_line(only),
        pairs => pairs
            .iter()
            .map(|(key, value)| match value {
                Value::String(text) if !text.trim().is_empty() => {
                    format!("{}: {}", one_line(key), one_line(text))
                }
                Value::Null
                | Value::Bool(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_) => format!("{}: {value}", one_line(key)),
            })
            .collect::<Vec<_>>()
            .join(" · "),
    })
}

fn one_line(text: &str) -> String {
    text.replace('\n', "\\n")
}

struct Arguments(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Arguments {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        from.deserialize_map(InOrder)
    }
}

struct InOrder;

impl<'de> Visitor<'de> for InOrder {
    type Value = Arguments;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Arguments, A::Error> {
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
}
