use super::table::Dialect;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Parsed {
    Passed,
    Found {
        line: Option<usize>,
        message: String,
    },
    Depends,
    NotUnderstood,
}

const MODULE_SYNTAX: &[&str] = &[
    "Cannot use import statement outside a module",
    "Unexpected token 'export'",
    "Cannot use 'import.meta' outside a module",
    "await is only valid in async functions and the top level bodies of modules",
];

pub(crate) fn read(dialect: Dialect, code: i32, output: &str) -> Parsed {
    if code == 0 {
        return Parsed::Passed;
    }
    let found = match dialect {
        Dialect::Node => node(output),
        Dialect::Python => python(output),
        Dialect::Shell => shell(output),
        Dialect::Generic => generic(output),
    };
    match found {
        None => Parsed::NotUnderstood,
        Some((_, message)) if dialect == Dialect::Node && is_module_syntax(&message) => {
            Parsed::Depends
        }
        Some((line, message)) => Parsed::Found { line, message },
    }
}

fn is_module_syntax(message: &str) -> bool {
    MODULE_SYNTAX.iter().any(|known| message.starts_with(known))
}

pub(crate) fn is_redeclaration(message: &str) -> bool {
    message.starts_with("Identifier '") && message.ends_with("' has already been declared")
}

fn number(text: &str) -> Option<usize> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn node(output: &str) -> Option<(Option<usize>, String)> {
    let message = output
        .lines()
        .find_map(|line| line.strip_prefix("SyntaxError: "))?;
    let line = output
        .lines()
        .filter(|line| !line.starts_with(char::is_whitespace))
        .find_map(|line| line.rsplit_once(':').and_then(|(_, tail)| number(tail)));
    Some((line, message.trim().to_owned()))
}

fn python(output: &str) -> Option<(Option<usize>, String)> {
    let message = output.lines().rev().find(|line| {
        line.split_once(": ").is_some_and(|(class, _)| {
            class.ends_with("Error") && class.chars().all(char::is_alphanumeric)
        })
    })?;
    let line = output
        .lines()
        .filter(|line| line.contains("File \"") && !line.contains("File \"<"))
        .filter_map(|line| line.rsplit_once(", line "))
        .filter_map(|(_, tail)| {
            number(
                tail.split(|c: char| !c.is_ascii_digit())
                    .next()
                    .unwrap_or(""),
            )
        })
        .next_back();
    Some((line, message.trim().to_owned()))
}

fn shell(output: &str) -> Option<(Option<usize>, String)> {
    output.lines().find_map(|text| {
        let parts: Vec<&str> = text.splitn(4, ": ").collect();
        match parts.as_slice() {
            [_, line, message, rest @ ..] if line.starts_with("line ") => {
                let line = number(line.trim_start_matches("line "))?;
                Some((Some(line), join(message, rest)))
            }
            [_, line, message, rest @ ..] => {
                let line = number(line)?;
                Some((Some(line), join(message, rest)))
            }
            _ => None,
        }
    })
}

fn join(first: &str, rest: &[&str]) -> String {
    let mut message = first.to_owned();
    for part in rest {
        message.push_str(": ");
        message.push_str(part);
    }
    message.trim().to_owned()
}

fn generic(output: &str) -> Option<(Option<usize>, String)> {
    for text in output.lines() {
        let parts: Vec<&str> = text.split(':').collect();
        for at in 1..parts.len() {
            let Some(line) = parts.get(at).and_then(|part| number(part.trim())) else {
                continue;
            };
            let mut from = at + 1;
            if parts
                .get(from)
                .is_some_and(|part| number(part.trim()).is_some())
            {
                from += 1;
            }
            let message = parts.get(from..).unwrap_or(&[]).join(":");
            if message.trim().is_empty() {
                break;
            }
            return Some((Some(line), message.trim().to_owned()));
        }
    }
    let first = output.lines().find(|text| !text.trim().is_empty())?;
    Some((None, first.trim().to_owned()))
}
