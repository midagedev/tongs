//! The languages the built-in check knows, by file extension.

/// A language with lexing rules of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lang {
    /// JavaScript.
    Js,
    /// TypeScript, without JSX.
    Ts,
    /// JSON, checked by the strict parser rather than the scanner.
    Json,
    /// CSS.
    Css,
    /// C and C++.
    C,
    /// Java.
    Java,
    /// Go.
    Go,
    /// Rust.
    Rust,
    /// Python.
    Python,
    /// POSIX shell and bash.
    Shell,
    /// HTML, with its script and style bodies read as the language they hold.
    Html,
}

impl Lang {
    /// The language of a file with this extension (without the dot, any case); `None` for one the check does not know:
    /// a file of that kind is not checked at all, and says nothing.
    pub(crate) fn of_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "js" | "mjs" | "cjs" => Some(Self::Js),
            "ts" | "mts" | "cts" => Some(Self::Ts),
            "json" => Some(Self::Json),
            "css" => Some(Self::Css),
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Some(Self::C),
            "java" => Some(Self::Java),
            "go" => Some(Self::Go),
            "rs" => Some(Self::Rust),
            "py" => Some(Self::Python),
            "sh" | "bash" => Some(Self::Shell),
            "html" | "htm" => Some(Self::Html),
            _ => None,
        }
    }
}

/// The extension of a path as the check reads it: what follows the last `.` of the file name, when the name has
/// something before that dot.
pub(crate) fn extension_of(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty() && !extension.is_empty()).then_some(extension)
}
