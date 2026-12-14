// PIN(2026-12-13): 40 [m: measured on one local model, 2026-12-13: the 36 text answers to summary requests, no
// call among them: the rule rejected the 2 answers that were markup alone (111 and 169 characters whole, none left once the
// markup was removed) and accepted the other 34, the shortest 257 characters; 0 false rejects. A fit on one model's 36
// answers, not a proof for another template]. Red line: `tests::the_rule_at_the_boundary_of_forty`.
pub const MIN_SUMMARY_CHARS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotASummary {
    Marked,
    Short { chars: usize },
}

#[must_use]
pub fn not_a_summary(text: &str) -> Option<NotASummary> {
    let mut rest = text;
    let mut chars = 0_usize;
    let mut held_a_block = false;
    let mut opens = false;
    while let Some(block) = first_block(rest) {
        opens = opens || (!held_a_block && block.before.trim().is_empty());
        held_a_block = true;
        chars = chars.saturating_add(non_space(block.before));
        rest = block.after;
    }
    chars = chars.saturating_add(non_space(rest));
    if opens || (held_a_block && chars < MIN_SUMMARY_CHARS) {
        return Some(NotASummary::Marked);
    }
    (chars < MIN_SUMMARY_CHARS).then_some(NotASummary::Short { chars })
}

fn non_space(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

struct Block<'a> {
    before: &'a str,
    after: &'a str,
}

#[derive(Clone, Copy)]
enum Form {
    Fixed {
        open: &'static str,
        close: &'static str,
    },
    Function,
}

const FORMS: [Form; 4] = [
    Form::Fixed {
        open: "<tool_call>",
        close: "</tool_call>",
    },
    Form::Function,
    Form::Fixed {
        open: "<|tool_call|>",
        close: "<|/tool_call|>",
    },
    Form::Fixed {
        open: "[TOOL_CALL]",
        close: "[/TOOL_CALL]",
    },
];

const FUNCTION_OPEN: &str = "<function=";

const FUNCTION_CLOSE: &str = "</function>";

fn first_block(text: &str) -> Option<Block<'_>> {
    FORMS
        .iter()
        .filter_map(|form| form.find_in(text))
        .min_by_key(|block| block.before.len())
}

impl Form {
    fn find_in(self, text: &str) -> Option<Block<'_>> {
        match self {
            Self::Fixed { open, close } => {
                let (before, from) = text.split_at_checked(text.find(open)?)?;
                let body = from.strip_prefix(open)?;
                Some(Block {
                    before,
                    after: after_close(body, close),
                })
            }
            Self::Function => text.match_indices(FUNCTION_OPEN).find_map(|(at, _)| {
                let (before, from) = text.split_at_checked(at)?;
                let named = from.strip_prefix(FUNCTION_OPEN)?;
                let end = named.find(|c: char| !is_name(c)).unwrap_or(named.len());
                let (name, tail) = named.split_at_checked(end)?;
                let body = tail.strip_prefix('>').filter(|_| !name.is_empty())?;
                Some(Block {
                    before,
                    after: after_close(body, FUNCTION_CLOSE),
                })
            }),
        }
    }
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '-')
}

fn after_close<'a>(body: &'a str, close: &str) -> &'a str {
    body.split_once(close).map_or("", |(_, after)| after)
}

#[cfg(test)]
mod tests;
