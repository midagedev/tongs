//! Zero-dependency, single-pass syntax highlighter for fenced code blocks.
//!
//! Operates line-by-line with a small [`HlState`] carried across lines so multi-line block comments and multi-line
//! strings highlight identically whether rendered in one shot or committed incrementally while streaming. Emits slices
//! of the input line paired with semantic [`Role`]s (never [`Role::Faint`] on words), allocating no per-token strings.

use std::num::NonZeroU8;

use crate::style::Role;

/// The language of a fenced code block, parsed from its opening info string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Lang {
    /// Rust.
    Rust,
    /// JavaScript / TypeScript / JSX / TSX.
    Js,
    /// Python.
    Python,
    /// Go.
    Go,
    /// C, C++, Java, C#, Swift, Kotlin, Zig.
    CFamily,
    /// POSIX shell / Bash / Zsh / Fish.
    Shell,
    /// JSON / JSONC.
    Json,
    /// TOML / YAML / INI.
    Config,
    /// SQL.
    Sql,
    /// HTML / XML / SVG / CSS.
    Markup,
    /// Unified diff / patch.
    Diff,
    /// Unknown or unlabelled code block: rendered in [`Role::Code`].
    #[default]
    Plain,
}

impl Lang {
    /// Recognises a fence info string (taking its first word, ASCII lowercased, before `,` or whitespace).
    pub(crate) fn from_info(info: &str) -> Lang {
        let token = info
            .trim()
            .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
            .next()
            .unwrap_or("");
        match token.to_ascii_lowercase().as_str() {
            "rs" | "rust" => Lang::Rust,
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "javascript" | "typescript" => Lang::Js,
            "py" | "py3" | "python" => Lang::Python,
            "go" | "golang" => Lang::Go,
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "c++" | "java" | "cs" | "csharp"
            | "swift" | "kt" | "kotlin" | "zig" => Lang::CFamily,
            "sh" | "bash" | "zsh" | "shell" | "fish" | "console" => Lang::Shell,
            "json" | "jsonc" | "jsonl" => Lang::Json,
            "toml" | "yaml" | "yml" | "ini" | "conf" => Lang::Config,
            "sql" | "postgres" | "postgresql" | "sqlite" | "mysql" => Lang::Sql,
            "html" | "htm" | "xml" | "svg" | "css" | "scss" => Lang::Markup,
            "diff" | "patch" => Lang::Diff,
            _ => Lang::Plain,
        }
    }

    /// The short display tag shown in a fenced block's header when non-empty.
    pub(crate) fn label(info: &str) -> Option<&str> {
        let token = info
            .trim()
            .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
            .next()
            .unwrap_or("");
        (!token.is_empty()).then_some(token)
    }

    const fn has_c_comments(self) -> bool {
        matches!(
            self,
            Lang::Rust | Lang::Js | Lang::Go | Lang::CFamily | Lang::Json
        )
    }

    const fn has_hash_comments(self) -> bool {
        matches!(self, Lang::Python | Lang::Shell | Lang::Config)
    }

    const fn has_block_comments(self) -> bool {
        matches!(
            self,
            Lang::Rust | Lang::Js | Lang::Go | Lang::CFamily | Lang::Sql | Lang::Markup
        )
    }

    const fn nested_block_comments(self) -> bool {
        matches!(self, Lang::Rust)
    }

    const fn has_backtick_strings(self) -> bool {
        matches!(self, Lang::Js | Lang::Go | Lang::Shell)
    }

    const fn keywords(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => RUST_KW,
            Lang::Js => JS_KW,
            Lang::Python => PY_KW,
            Lang::Go => GO_KW,
            Lang::CFamily => C_KW,
            Lang::Shell => SH_KW,
            Lang::Sql => SQL_KW,
            Lang::Json | Lang::Config | Lang::Markup | Lang::Diff | Lang::Plain => &[],
        }
    }

    const fn types(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => RUST_TY,
            Lang::Js => JS_TY,
            Lang::Python => PY_TY,
            Lang::Go => GO_TY,
            Lang::CFamily => C_TY,
            Lang::Shell
            | Lang::Json
            | Lang::Config
            | Lang::Sql
            | Lang::Markup
            | Lang::Diff
            | Lang::Plain => &[],
        }
    }
}

/// Multi-line lexical state carried from one line of a code block to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HlState {
    /// Outside any multi-line comment or string.
    #[default]
    Normal,
    /// Inside `/* ... */` (depth >= 1 for Rust nested comments, 1 otherwise; 0 is unrepresentable).
    BlockComment(NonZeroU8),
    /// Inside a backtick template/raw string (JS/Go/Shell).
    Backtick,
    /// Inside Python `"""..."""`.
    TripleDouble,
    /// Inside Python `'''...'''`.
    TripleSingle,
    /// Inside HTML/XML `<!-- ... -->`.
    HtmlComment,
}

// Sorted ASCII tables for O(log N) binary search and minimal binary footprint.
const RUST_KW: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
    "where", "while",
];
const RUST_TY: &[&str] = &[
    "Arc", "Box", "Cow", "Option", "Rc", "Result", "Self", "String", "Vec", "bool", "char", "f32",
    "f64", "i128", "i16", "i32", "i64", "i8", "isize", "str", "u128", "u16", "u32", "u64", "u8",
    "usize",
];
const JS_KW: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
];
const JS_TY: &[&str] = &[
    "Array", "BigInt", "Map", "Promise", "Record", "Set", "any", "boolean", "never", "number",
    "object", "string", "unknown",
];
const PY_KW: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "case", "class",
    "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if",
    "import", "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise", "return",
    "try", "while", "with", "yield",
];
const PY_TY: &[&str] = &[
    "Any", "Dict", "List", "Optional", "Sequence", "Set", "Tuple", "Union", "bool", "bytes",
    "dict", "float", "int", "list", "object", "set", "str", "tuple",
];
const GO_KW: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "false",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "iota",
    "map",
    "nil",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "true",
    "type",
    "var",
];
const GO_TY: &[&str] = &[
    "any",
    "bool",
    "byte",
    "comparable",
    "error",
    "float32",
    "float64",
    "int",
    "int16",
    "int32",
    "int64",
    "int8",
    "rune",
    "string",
    "uint",
    "uint16",
    "uint32",
    "uint64",
    "uint8",
    "uintptr",
];
const C_KW: &[&str] = &[
    "auto",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "constexpr",
    "continue",
    "default",
    "defer",
    "delete",
    "do",
    "else",
    "enum",
    "extern",
    "false",
    "final",
    "fn",
    "for",
    "fun",
    "func",
    "goto",
    "if",
    "import",
    "in",
    "inline",
    "interface",
    "let",
    "namespace",
    "new",
    "nil",
    "null",
    "nullptr",
    "override",
    "private",
    "protected",
    "pub",
    "public",
    "return",
    "sizeof",
    "static",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "typename",
    "union",
    "using",
    "val",
    "var",
    "virtual",
    "void",
    "volatile",
    "while",
];
const C_TY: &[&str] = &[
    "Bool", "Int", "String", "bool", "char", "double", "f32", "f64", "float", "i32", "i64", "int",
    "int32_t", "int64_t", "long", "short", "size_t", "u32", "u64", "u8", "uint32_t", "uint64_t",
    "uint8_t", "unsigned", "usize",
];
const SH_KW: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "false", "fi", "for", "function", "if",
    "in", "local", "readonly", "return", "set", "then", "true", "unset", "until", "while",
];
const SQL_KW: &[&str] = &[
    "add",
    "all",
    "alter",
    "and",
    "as",
    "asc",
    "between",
    "by",
    "case",
    "create",
    "cross",
    "default",
    "delete",
    "desc",
    "distinct",
    "drop",
    "else",
    "end",
    "exists",
    "false",
    "from",
    "full",
    "group",
    "having",
    "in",
    "index",
    "inner",
    "insert",
    "into",
    "is",
    "join",
    "key",
    "left",
    "like",
    "limit",
    "not",
    "null",
    "offset",
    "on",
    "or",
    "order",
    "outer",
    "primary",
    "returning",
    "right",
    "select",
    "set",
    "table",
    "then",
    "true",
    "union",
    "unique",
    "update",
    "values",
    "view",
    "when",
    "where",
    "with",
];

/// Accumulates adjacent same-role slices of one line without pointer arithmetic or extra strings.
struct Runs<'a> {
    line: &'a str,
    out: Vec<(&'a str, Role)>,
    last_start: usize,
    last_end: usize,
}

impl<'a> Runs<'a> {
    fn new(line: &'a str) -> Self {
        Self {
            line,
            out: Vec::new(),
            last_start: 0,
            last_end: 0,
        }
    }

    fn push(&mut self, start: usize, end: usize, role: Role) {
        if start >= end {
            return;
        }
        if self.last_end == start
            && let Some((prev, prev_role)) = self.out.last_mut()
            && *prev_role == role
            && let Some(merged) = self.line.get(self.last_start..end)
        {
            *prev = merged;
            self.last_end = end;
            return;
        }
        if let Some(piece) = self.line.get(start..end) {
            self.out.push((piece, role));
            self.last_start = start;
            self.last_end = end;
        }
    }

    fn finish(self) -> Vec<(&'a str, Role)> {
        self.out
    }
}

/// Highlights one already-cleaned code line in `lang`, starting from `state`. Returns merged `(slice, Role)` runs
/// covering `line` verbatim and the [`HlState`] at the end of the line.
pub(crate) fn highlight_line(
    line: &str,
    lang: Lang,
    state: HlState,
) -> (Vec<(&str, Role)>, HlState) {
    if line.is_empty() {
        return (Vec::new(), state);
    }
    match lang {
        Lang::Plain => (vec![(line, Role::Code)], HlState::Normal),
        Lang::Diff => (highlight_diff(line), HlState::Normal),
        Lang::Json => (highlight_json(line), HlState::Normal),
        Lang::Config => (highlight_config(line), HlState::Normal),
        Lang::Markup => highlight_markup(line, state),
        Lang::Rust
        | Lang::Js
        | Lang::Python
        | Lang::Go
        | Lang::CFamily
        | Lang::Shell
        | Lang::Sql => highlight_code(line, lang, state),
    }
}

fn highlight_diff(line: &str) -> Vec<(&str, Role)> {
    let role = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") {
        Role::Accent
    } else if line.starts_with("@@") {
        Role::Cold
    } else if line.starts_with('+') {
        Role::Ok
    } else if line.starts_with('-') {
        Role::Error
    } else {
        Role::Dim
    };
    vec![(line, role)]
}

fn highlight_json(line: &str) -> Vec<(&str, Role)> {
    let bytes = line.as_bytes();
    let mut runs = Runs::new(line);
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            runs.push(i, bytes.len(), Role::Comment);
            break;
        }
        if b == b'"' {
            let end = scan_quoted(bytes, i, b'"');
            let mut after = end;
            while matches!(bytes.get(after), Some(b' ' | b'\t')) {
                after += 1;
            }
            let role = if bytes.get(after) == Some(&b':') {
                Role::Function
            } else {
                Role::String
            };
            runs.push(i, end, role);
            i = end;
            continue;
        }
        if b.is_ascii_digit() || (b == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let end = scan_number(bytes, i);
            runs.push(i, end, Role::Number);
            i = end;
            continue;
        }
        if b.is_ascii_alphabetic() {
            let end = scan_ident(bytes, i);
            let word = line.get(i..end).unwrap_or("");
            let role = match word {
                "true" | "false" | "null" => Role::Keyword,
                _ => Role::Text,
            };
            runs.push(i, end, role);
            i = end;
            continue;
        }
        let next = next_char_boundary(line, i);
        runs.push(i, next, Role::Dim);
        i = next;
    }
    runs.finish()
}

fn highlight_config(line: &str) -> Vec<(&str, Role)> {
    let bytes = line.as_bytes();
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if trimmed.starts_with('#') || trimmed.starts_with(';') {
        return vec![(line, Role::Comment)];
    }
    if trimmed.starts_with('[') && trimmed.trim_end().ends_with(']') {
        return vec![(line, Role::Type)];
    }
    let mut runs = Runs::new(line);
    let mut i = 0usize;
    if indent > 0 {
        runs.push(0, indent, Role::Text);
        i = indent;
    }
    if let Some(sep) = find_config_key_end(trimmed) {
        let key_end = indent + sep;
        runs.push(indent, key_end, Role::Function);
        i = key_end;
    }
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'#' {
            runs.push(i, bytes.len(), Role::Comment);
            break;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted(bytes, i, b);
            runs.push(i, end, Role::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit()
            && i > 0
            && !bytes
                .get(i - 1)
                .is_some_and(|p| p.is_ascii_alphanumeric() || *p == b'_')
        {
            let end = scan_number(bytes, i);
            runs.push(i, end, Role::Number);
            i = end;
            continue;
        }
        if b.is_ascii_alphabetic() {
            let end = scan_ident(bytes, i);
            let word = line.get(i..end).unwrap_or("");
            let role = match word {
                "true" | "false" | "null" | "yes" | "no" => Role::Keyword,
                _ => Role::Text,
            };
            runs.push(i, end, role);
            i = end;
            continue;
        }
        let next = next_char_boundary(line, i);
        runs.push(i, next, Role::Text);
        i = next;
    }
    runs.finish()
}

fn find_config_key_end(trimmed: &str) -> Option<usize> {
    let bytes = trimmed.as_bytes();
    if matches!(bytes.first(), Some(b'-' | b'"' | b'\'' | b'[' | b'{')) {
        return None;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'=' || (b == b':' && matches!(bytes.get(idx + 1), None | Some(b' ' | b'\t'))) {
            return (idx > 0).then_some(idx);
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b' ')) {
            return None;
        }
    }
    None
}

fn highlight_markup(line: &str, mut state: HlState) -> (Vec<(&str, Role)>, HlState) {
    let bytes = line.as_bytes();
    let mut runs = Runs::new(line);
    let mut i = 0usize;
    let mut in_tag = false;
    while i < bytes.len() {
        match state {
            HlState::HtmlComment => {
                if let Some(rel) = line.get(i..).and_then(|s| s.find("-->")) {
                    let end = i + rel + 3;
                    runs.push(i, end, Role::Comment);
                    i = end;
                    state = HlState::Normal;
                } else {
                    runs.push(i, bytes.len(), Role::Comment);
                    break;
                }
            }
            HlState::BlockComment(_) => {
                if let Some(rel) = line.get(i..).and_then(|s| s.find("*/")) {
                    let end = i + rel + 2;
                    runs.push(i, end, Role::Comment);
                    i = end;
                    state = HlState::Normal;
                } else {
                    runs.push(i, bytes.len(), Role::Comment);
                    break;
                }
            }
            HlState::Normal | HlState::Backtick | HlState::TripleDouble | HlState::TripleSingle => {
                let rest = line.get(i..).unwrap_or("");
                if rest.starts_with("<!--") {
                    state = HlState::HtmlComment;
                    runs.push(i, i + 4, Role::Comment);
                    i += 4;
                    continue;
                }
                if rest.starts_with("/*") {
                    state = HlState::BlockComment(NonZeroU8::MIN);
                    runs.push(i, i + 2, Role::Comment);
                    i += 2;
                    continue;
                }
                let b = bytes.get(i).copied().unwrap_or(0);
                if b == b'<' {
                    in_tag = true;
                    let mut end = i + 1;
                    if matches!(bytes.get(end), Some(b'/' | b'!')) {
                        end += 1;
                    }
                    let tag_start = end;
                    while bytes.get(end).is_some_and(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, b'-' | b':' | b'_')
                    }) {
                        end += 1;
                    }
                    runs.push(i, tag_start, Role::Dim);
                    runs.push(tag_start, end, Role::Keyword);
                    i = end;
                    continue;
                }
                if b == b'>' {
                    in_tag = false;
                    runs.push(i, i + 1, Role::Dim);
                    i += 1;
                    continue;
                }
                if b == b'"' || b == b'\'' {
                    let end = scan_quoted(bytes, i, b);
                    runs.push(i, end, Role::String);
                    i = end;
                    continue;
                }
                if in_tag && (b.is_ascii_alphabetic() || b == b'-') {
                    let mut end = i;
                    while bytes.get(end).is_some_and(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b':')
                    }) {
                        end += 1;
                    }
                    runs.push(i, end, Role::Function);
                    i = end;
                    continue;
                }
                if b == b'#' && bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit) {
                    let mut end = i + 1;
                    while bytes.get(end).is_some_and(u8::is_ascii_hexdigit) {
                        end += 1;
                    }
                    runs.push(i, end, Role::Number);
                    i = end;
                    continue;
                }
                let next = next_char_boundary(line, i);
                runs.push(i, next, Role::Text);
                i = next;
            }
        }
    }
    (runs.finish(), state)
}

fn highlight_code(line: &str, lang: Lang, mut state: HlState) -> (Vec<(&str, Role)>, HlState) {
    let bytes = line.as_bytes();
    let mut runs = Runs::new(line);
    let mut i = 0usize;

    while i < bytes.len() {
        if let Some((next_i, next_state)) = resume_multiline(line, lang, i, state, &mut runs) {
            i = next_i;
            state = next_state;
            continue;
        }

        let b = bytes.get(i).copied().unwrap_or(0);

        // Line comments: `//`, `#`, `--`
        if (lang.has_c_comments() && b == b'/' && bytes.get(i + 1) == Some(&b'/'))
            || (lang.has_hash_comments() && b == b'#')
            || (lang == Lang::Sql && b == b'-' && bytes.get(i + 1) == Some(&b'-'))
        {
            runs.push(i, bytes.len(), Role::Comment);
            break;
        }

        // Block comments: `/* ... */`
        if lang.has_block_comments() && b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            state = HlState::BlockComment(NonZeroU8::MIN);
            runs.push(i, i + 2, Role::Comment);
            i += 2;
            continue;
        }

        // Rust attributes `#[...]` / `#![...]`
        if let Some(end) = scan_rust_attr(line, lang, i) {
            runs.push(i, end, Role::Type);
            i = end;
            continue;
        }

        // Python triple-quoted strings
        if let Some((end, next)) = scan_py_triple(line, lang, i) {
            runs.push(i, end, Role::String);
            i = end;
            state = next;
            continue;
        }

        // Backtick strings (JS template literal, Go raw string, Shell command substitution)
        if lang.has_backtick_strings() && b == b'`' {
            runs.push(i, i + 1, Role::String);
            i += 1;
            state = HlState::Backtick;
            continue;
        }

        // Double-quoted strings
        if b == b'"' {
            let end = scan_quoted(bytes, i, b'"');
            runs.push(i, end, Role::String);
            i = end;
            continue;
        }

        // Single-quoted strings / char literals / Rust lifetimes
        if b == b'\'' {
            if lang == Lang::Rust {
                if let Some(end) = scan_rust_char(bytes, i) {
                    runs.push(i, end, Role::String);
                    i = end;
                    continue;
                }
                if bytes
                    .get(i + 1)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                {
                    let end = scan_ident(bytes, i + 1);
                    runs.push(i, end, Role::Type);
                    i = end;
                    continue;
                }
            } else {
                let end = scan_quoted(bytes, i, b'\'');
                runs.push(i, end, Role::String);
                i = end;
                continue;
            }
        }

        // Shell variables `$FOO`, `${FOO}`
        if lang == Lang::Shell && b == b'$' {
            let end = scan_shell_var(bytes, i);
            if end > i + 1 {
                runs.push(i, end, Role::Type);
                i = end;
                continue;
            }
        }

        // Numeric literals
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            runs.push(i, end, Role::Number);
            i = end;
            continue;
        }

        // Identifiers, keywords, types, functions, macros
        if b.is_ascii_alphabetic() || b == b'_' {
            let end = scan_ident(bytes, i);
            let word = line.get(i..end).unwrap_or("");
            let is_macro = lang == Lang::Rust && bytes.get(end) == Some(&b'!');
            let token_end = if is_macro { end + 1 } else { end };
            let role = classify_ident(word, lang, is_macro, bytes, token_end);
            runs.push(i, token_end, role);
            i = token_end;
            continue;
        }

        // Python decorator `@name`
        if lang == Lang::Python
            && b == b'@'
            && bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic)
        {
            let end = scan_ident(bytes, i + 1);
            runs.push(i, end, Role::Type);
            i = end;
            continue;
        }

        let next = next_char_boundary(line, i);
        runs.push(i, next, Role::Text);
        i = next;
    }

    (runs.finish(), state)
}

fn resume_multiline<'a>(
    line: &'a str,
    lang: Lang,
    mut i: usize,
    state: HlState,
    runs: &mut Runs<'a>,
) -> Option<(usize, HlState)> {
    let bytes = line.as_bytes();
    match state {
        HlState::BlockComment(depth) => {
            let start = i;
            let mut open_depth = Some(depth);
            while i < bytes.len() {
                if lang.nested_block_comments()
                    && bytes.get(i) == Some(&b'/')
                    && bytes.get(i + 1) == Some(&b'*')
                {
                    if let Some(d) = open_depth {
                        open_depth = Some(d.saturating_add(1));
                    }
                    i += 2;
                } else if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'/') {
                    i += 2;
                    open_depth = open_depth.and_then(|d| NonZeroU8::new(d.get() - 1));
                    if open_depth.is_none() {
                        break;
                    }
                } else {
                    i = next_char_boundary(line, i);
                }
            }
            let next_state = open_depth.map_or(HlState::Normal, HlState::BlockComment);
            runs.push(start, i, Role::Comment);
            Some((i, next_state))
        }
        HlState::Backtick => {
            let start = i;
            let mut closed = false;
            while i < bytes.len() {
                let b = bytes.get(i).copied().unwrap_or(0);
                if b == b'\\' && lang != Lang::Go && i + 1 < bytes.len() {
                    i = next_char_boundary(line, i + 1);
                } else if b == b'`' {
                    i += 1;
                    closed = true;
                    break;
                } else {
                    i = next_char_boundary(line, i);
                }
            }
            runs.push(start, i, Role::String);
            Some((
                i,
                if closed {
                    HlState::Normal
                } else {
                    HlState::Backtick
                },
            ))
        }
        HlState::TripleDouble | HlState::TripleSingle => {
            let delim = if state == HlState::TripleDouble {
                "\"\"\""
            } else {
                "'''"
            };
            if let Some(rel) = line.get(i..).and_then(|s| s.find(delim)) {
                let end = i + rel + 3;
                runs.push(i, end, Role::String);
                Some((end, HlState::Normal))
            } else {
                runs.push(i, bytes.len(), Role::String);
                Some((bytes.len(), state))
            }
        }
        HlState::HtmlComment | HlState::Normal => None,
    }
}

fn scan_rust_attr(line: &str, lang: Lang, start: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    if lang != Lang::Rust || bytes.get(start) != Some(&b'#') {
        return None;
    }
    if !(bytes.get(start + 1) == Some(&b'[')
        || (bytes.get(start + 1) == Some(&b'!') && bytes.get(start + 2) == Some(&b'[')))
    {
        return None;
    }
    let mut end = start + 1;
    while end < bytes.len() && bytes.get(end) != Some(&b']') {
        end = next_char_boundary(line, end);
    }
    if bytes.get(end) == Some(&b']') {
        end += 1;
    }
    Some(end)
}

fn scan_py_triple(line: &str, lang: Lang, start: usize) -> Option<(usize, HlState)> {
    if lang != Lang::Python {
        return None;
    }
    let rest = line.get(start..)?;
    if rest.starts_with("\"\"\"") {
        Some((start + 3, HlState::TripleDouble))
    } else if rest.starts_with("'''") {
        Some((start + 3, HlState::TripleSingle))
    } else {
        None
    }
}

fn classify_ident(word: &str, lang: Lang, is_macro: bool, bytes: &[u8], after: usize) -> Role {
    if is_macro {
        return Role::Function;
    }
    if lang == Lang::Sql {
        let lower = word.to_ascii_lowercase();
        if lang.keywords().binary_search(&lower.as_str()).is_ok() {
            return Role::Keyword;
        }
    } else if lang.keywords().binary_search(&word).is_ok() {
        return Role::Keyword;
    }
    if lang.types().binary_search(&word).is_ok() {
        return Role::Type;
    }
    let mut look = after;
    while matches!(bytes.get(look), Some(b' ' | b'\t')) {
        look += 1;
    }
    if bytes.get(look) == Some(&b'(') {
        return Role::Function;
    }
    // Generic function declaration or turbofish call: `parse<'a>(...)` / `collect::<Vec<_>>()`.
    if bytes.get(look) == Some(&b'<')
        || (bytes.get(look) == Some(&b':')
            && bytes.get(look + 1) == Some(&b':')
            && bytes.get(look + 2) == Some(&b'<'))
    {
        let mut depth = 0u16;
        let mut j = look;
        while let Some(&b) = bytes.get(j) {
            if b == b'<' {
                depth = depth.saturating_add(1);
            } else if b == b'>' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let mut next = j + 1;
                    while matches!(bytes.get(next), Some(b' ' | b'\t')) {
                        next += 1;
                    }
                    if bytes.get(next) == Some(&b'(') {
                        return Role::Function;
                    }
                    break;
                }
            }
            j += 1;
        }
    }
    if is_pascal_case(word) && !matches!(lang, Lang::Shell | Lang::Sql) {
        return Role::Type;
    }
    Role::Text
}

fn is_pascal_case(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.any(|c| c.is_ascii_lowercase())
}

fn scan_ident(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        i += 1;
    }
    i
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    if bytes.get(i) == Some(&b'0')
        && matches!(
            bytes.get(i + 1),
            Some(b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
        )
    {
        i += 2;
        while bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_hexdigit() || *b == b'_')
        {
            i += 1;
        }
        return i;
    }
    while bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_digit() || *b == b'_')
    {
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_digit() || *b == b'_')
        {
            i += 1;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut exp = i + 1;
        if matches!(bytes.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        if bytes.get(exp).is_some_and(u8::is_ascii_digit) {
            i = exp;
            while bytes
                .get(i)
                .is_some_and(|b| b.is_ascii_digit() || *b == b'_')
            {
                i += 1;
            }
        }
    }
    while bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        i += 1;
    }
    i
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else if b == quote {
            return i + 1;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn scan_rust_char(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start + 1) == Some(&b'\\') {
        let mut i = start + 2;
        while i < bytes.len() && i <= start + 10 {
            if bytes.get(i) == Some(&b'\'') {
                return Some(i + 1);
            }
            i += 1;
        }
        return None;
    }
    for len in 1..=4 {
        if bytes.get(start + 1 + len) == Some(&b'\'') {
            return Some(start + 2 + len);
        }
    }
    None
}

fn scan_shell_var(bytes: &[u8], start: usize) -> usize {
    if bytes.get(start + 1) == Some(&b'{') {
        let mut i = start + 2;
        while i < bytes.len() {
            if bytes.get(i) == Some(&b'}') {
                return i + 1;
            }
            i += 1;
        }
        return start + 1;
    }
    let mut i = start + 1;
    while bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        i += 1;
    }
    i
}

fn next_char_boundary(s: &str, mut i: usize) -> usize {
    i += 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i.min(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_and_type_tables_are_sorted_for_binary_search() {
        for (name, table) in [
            ("RUST_KW", RUST_KW),
            ("RUST_TY", RUST_TY),
            ("JS_KW", JS_KW),
            ("JS_TY", JS_TY),
            ("PY_KW", PY_KW),
            ("PY_TY", PY_TY),
            ("GO_KW", GO_KW),
            ("GO_TY", GO_TY),
            ("C_KW", C_KW),
            ("C_TY", C_TY),
            ("SH_KW", SH_KW),
            ("SQL_KW", SQL_KW),
        ] {
            assert!(
                table.windows(2).all(|w| w[0] < w[1]),
                "{name} must be strictly sorted for binary_search"
            );
        }
    }

    #[test]
    fn highlights_rust_keywords_types_functions_strings_numbers_and_comments() {
        let line =
            "pub fn parse<'a>(src: &str) -> Result<Vec<u8>, Err> { println!(\"ok\", 42); // done";
        let (runs, state) = highlight_line(line, Lang::Rust, HlState::Normal);
        assert_eq!(state, HlState::Normal);
        let rejoined: String = runs.iter().map(|(s, _)| *s).collect();
        assert_eq!(rejoined, line, "runs must cover input verbatim");
        assert!(runs.contains(&("pub", Role::Keyword)));
        assert!(runs.contains(&("fn", Role::Keyword)));
        assert!(runs.contains(&("parse", Role::Function)));
        assert!(runs.contains(&("'a", Role::Type)));
        assert!(runs.contains(&("Result", Role::Type)));
        assert!(runs.contains(&("println!", Role::Function)));
        assert!(runs.contains(&("\"ok\"", Role::String)));
        assert!(runs.contains(&("42", Role::Number)));
        assert!(runs.contains(&("// done", Role::Comment)));
        assert!(
            runs.iter().all(|(_, role)| *role != Role::Faint),
            "no syntax token may use Role::Faint"
        );
    }

    #[test]
    fn tracks_nested_rust_block_comments_and_python_triple_strings_across_lines() {
        let (_, s1) = highlight_line("/* outer /* inner", Lang::Rust, HlState::Normal);
        assert_eq!(s1, HlState::BlockComment(NonZeroU8::new(2).unwrap()));
        let (_, s2) = highlight_line("still comment */", Lang::Rust, s1);
        assert_eq!(s2, HlState::BlockComment(NonZeroU8::MIN));
        let (runs, s3) = highlight_line("end */ let x = 1;", Lang::Rust, s2);
        assert_eq!(s3, HlState::Normal);
        assert!(runs.contains(&("end */", Role::Comment)));
        assert!(runs.contains(&("let", Role::Keyword)));

        let (_, ps1) = highlight_line("doc = \"\"\"hello", Lang::Python, HlState::Normal);
        assert_eq!(ps1, HlState::TripleDouble);
        let (pruns, ps2) = highlight_line("world\"\"\" # tail", Lang::Python, ps1);
        assert_eq!(ps2, HlState::Normal);
        assert!(pruns.contains(&("world\"\"\"", Role::String)));
        assert!(pruns.contains(&("# tail", Role::Comment)));
    }

    #[test]
    fn highlights_json_keys_separately_from_values_and_handles_utf8() {
        let line = r#"  "이름": "한글", "count": 10, "ok": true"#;
        let (runs, _) = highlight_line(line, Lang::Json, HlState::Normal);
        let rejoined: String = runs.iter().map(|(s, _)| *s).collect();
        assert_eq!(rejoined, line);
        assert!(runs.contains(&("\"이름\"", Role::Function)));
        assert!(runs.contains(&("\"한글\"", Role::String)));
        assert!(runs.contains(&("10", Role::Number)));
        assert!(runs.contains(&("true", Role::Keyword)));
    }
}
