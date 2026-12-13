//! The pure half of the work-folder limit: path text as a model or a symlink wrote it, parsed under one of two styles,
//! and compared by component. Nothing here reads a file system, so the Windows forms are tested on any host (design
//! §7.4).

use std::fmt;

/// The path grammar a text is read under. A host reads its own; the other one exists so its forms are unit-tested
/// everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathStyle {
    /// `/` separates, a leading `/` roots, every other byte is part of a name.
    Posix,
    /// `/` and `\` separate; drives, shares and the `\\?\` form root; many names are refused.
    Windows,
}

impl PathStyle {
    /// Whether `name` is `wanted` under this style and `case`: the same name by the volume's letter-case rule, and under
    /// the Windows style also an 8.3 short form NTFS gives a name that starts with a dot (`GIT~1`, or `GIT~2` where
    /// another name held `GIT~1` first, for `.git`), which reaches the same directory.
    pub(crate) fn names(self, name: &str, wanted: &str, case: CaseRule) -> bool {
        if same_name(name, wanted, case) {
            return true;
        }
        match self {
            Self::Posix => false,
            Self::Windows => wanted
                .strip_prefix('.')
                .is_some_and(|stem| is_short_form(name, stem)),
        }
    }

    /// The style of the machine this build runs on.
    pub(crate) const HOST: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Posix
    };
}

/// Whether `name` is `<STEM>~<N>` in any letter case, the 8.3 short name NTFS gives a long name whose base is `stem` (the
/// leading dot of the long name is dropped), `N` being the smallest number another name in the directory does not hold.
// PIN(2026-12-11): design value; the number is any digits, not only 1 (Microsoft's 8.3 name generation) [u]
fn is_short_form(name: &str, stem: &str) -> bool {
    name.rsplit_once('~').is_some_and(|(base, number)| {
        base.eq_ignore_ascii_case(stem)
            && !number.is_empty()
            && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// Whether two names that differ only in letter case are the same name on a volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaseRule {
    /// `Notes.txt` and `notes.txt` are two names.
    #[cfg_attr(
        all(windows, not(test)),
        expect(
            dead_code,
            reason = "Windows volumes are taken as ignoring case; only the pure tests build this"
        )
    )]
    Sensitive,
    /// They are one name (Windows volumes by default, macOS volumes by default).
    Insensitive,
}

/// Why a path text is refused before any file system is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathFault {
    /// The text is empty.
    Empty,
    /// The text holds a NUL byte.
    Nul,
    /// The text holds a control character.
    ControlChar,
    /// A `\\.\` device path or a `\\?\` path that names no drive or share.
    DeviceNamespace,
    /// A `\\server` with no share, or a `\\?\UNC` form missing a part.
    BadShare,
    /// `C:name`: relative to a per-process current directory on a drive, which no folder can answer for.
    DriveRelative,
    /// A name Windows treats as a device (`NUL`, `COM1`, ...), with or without an extension.
    ReservedName,
    /// A `name:stream` that opens an alternate data stream.
    AlternateStream,
    /// A name with a character Windows refuses in names (`<>"|?*`).
    InvalidChar,
    /// A name ending in a dot or a space, which Windows silently strips.
    TrailingDotOrSpace,
    /// A `..` or `.` inside a `\\?\` path, where Windows takes it literally.
    VerbatimDots,
    /// The path is not valid UTF-8.
    NotUtf8,
}

impl fmt::Display for PathFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "the path is empty",
            Self::Nul => "the path holds a NUL byte",
            Self::ControlChar => "the path holds a control character",
            Self::DeviceNamespace => "a device path is not a file path",
            Self::BadShare => "a network path needs a server and a share",
            Self::DriveRelative => "a drive-relative path (C:name) names no single place",
            Self::ReservedName => "a name Windows reserves for a device",
            Self::AlternateStream => "a name with a colon opens an alternate data stream",
            Self::InvalidChar => "a name holds a character Windows refuses",
            Self::TrailingDotOrSpace => "a name ends in a dot or a space",
            Self::VerbatimDots => "a dot component inside a verbatim path",
            Self::NotUtf8 => "the path is not valid UTF-8",
        })
    }
}

/// What the first component of a path text says of a home folder. Only the text as the call wrote it can say: `./~` and `~`
/// parse to the same components, and the first is a name in the work folder and the second is the home folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tilde<'a> {
    /// The first component is not a `~` form (an anchor, `.`, `..` or a name that does not start with `~`): the text is
    /// read as it is written.
    Absent,
    /// The first component is exactly `~`: the home folder. `below` is the text after the separator that follows it.
    Home { below: &'a str },
    /// The first component is `~` and more (`~name`, `~+`): another user's home folder, which is not expanded.
    Named,
}

/// Reads the first component of `text` under `style`. A leading separator roots the text, so its first component is empty
/// and it is [`Tilde::Absent`]; `./~` is [`Tilde::Absent`] too, which is how a name that is really `~` is written.
pub(crate) fn tilde(style: PathStyle, text: &str) -> Tilde<'_> {
    let separators: &[char] = match style {
        PathStyle::Posix => &['/'],
        PathStyle::Windows => &['/', '\\'],
    };
    let (first, below) = text.split_once(separators).unwrap_or((text, ""));
    if first == "~" {
        Tilde::Home { below }
    } else if first.starts_with('~') {
        Tilde::Named
    } else {
        Tilde::Absent
    }
}

/// Where a path starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Anchor {
    /// No anchor: relative to a base.
    Relative,
    /// A Posix `/`.
    Root,
    /// A Windows `\name`: the root of the base's drive or share.
    BaseRoot,
    /// `C:\`; the letter is upper case.
    Drive(char),
    /// `C:` and nothing rooting it: refused when it is joined to a base.
    DriveRelative(char),
    /// `\\server\share\`.
    Share { server: String, share: String },
}

/// One component of a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// A name.
    Name(String),
    /// `..`.
    Up,
}

/// A parsed path: an anchor and its components, with `.` and empty components dropped and `..` kept as it was
/// written, because collapsing it is only sound after the symlinks before it are resolved (`link/..`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lexical {
    style: PathStyle,
    anchor: Anchor,
    /// Written as `\\?\...`: rendered back that way, and equal to the plain form when compared.
    verbatim: bool,
    parts: Vec<Part>,
}

impl Lexical {
    /// Reads `text` under `style`.
    pub(crate) fn parse(style: PathStyle, text: &str) -> Result<Self, PathFault> {
        if text.is_empty() {
            return Err(PathFault::Empty);
        }
        if text.contains('\0') {
            return Err(PathFault::Nul);
        }
        match style {
            PathStyle::Posix => Ok(Self::parse_posix(text)),
            PathStyle::Windows => Self::parse_windows(text),
        }
    }

    fn parse_posix(text: &str) -> Self {
        let anchor = if text.starts_with('/') {
            Anchor::Root
        } else {
            Anchor::Relative
        };
        let parts = text
            .split('/')
            .filter_map(|piece| match piece {
                "" | "." => None,
                ".." => Some(Part::Up),
                name => Some(Part::Name(name.to_owned())),
            })
            .collect();
        Self {
            style: PathStyle::Posix,
            anchor,
            verbatim: false,
            parts,
        }
    }

    fn parse_windows(text: &str) -> Result<Self, PathFault> {
        if text.chars().any(char::is_control) {
            return Err(PathFault::ControlChar);
        }
        let unified = text.replace('/', "\\");
        let (anchor, verbatim, rest) = windows_anchor(&unified)?;
        let mut parts = Vec::new();
        for piece in rest.split('\\') {
            match piece {
                "." | ".." if verbatim => return Err(PathFault::VerbatimDots),
                "" | "." => {}
                ".." => parts.push(Part::Up),
                name => {
                    check_windows_name(name)?;
                    parts.push(Part::Name(name.to_owned()));
                }
            }
        }
        Ok(Self {
            style: PathStyle::Windows,
            anchor,
            verbatim,
            parts,
        })
    }

    /// The style this path was read under.
    pub(crate) const fn style(&self) -> PathStyle {
        self.style
    }

    /// Whether the anchor alone places the path (a root, a drive or a share).
    pub(crate) const fn is_absolute(&self) -> bool {
        matches!(
            self.anchor,
            Anchor::Root | Anchor::Drive(_) | Anchor::Share { .. }
        )
    }

    /// Whether the path has no anchor and so starts wherever it is joined.
    pub(crate) const fn is_relative(&self) -> bool {
        matches!(self.anchor, Anchor::Relative)
    }

    /// The components, in order.
    pub(crate) fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// This path's anchor with no components: the place a walk starts.
    pub(crate) fn anchor_only(&self) -> Self {
        Self {
            parts: Vec::new(),
            ..self.clone()
        }
    }

    /// This path with `name` added at the end.
    pub(crate) fn pushed(&self, name: &str) -> Self {
        let mut next = self.clone();
        next.parts.push(Part::Name(name.to_owned()));
        next
    }

    /// This path without its last component; an anchor alone has no parent, so it stays.
    pub(crate) fn pop(&mut self) {
        self.parts.pop();
    }

    /// This path's anchor followed by `names`.
    pub(crate) fn with_names(&self, names: Vec<String>) -> Self {
        let mut next = self.anchor_only();
        next.parts = self
            .parts
            .iter()
            .cloned()
            .chain(names.into_iter().map(Part::Name))
            .collect();
        next
    }

    /// The same path with `parts` as its components.
    pub(crate) fn with_parts(&self, parts: Vec<Part>) -> Self {
        Self {
            parts,
            ..self.clone()
        }
    }

    /// Places this path under `base`, an absolute path: a relative path is joined, a `\name` takes the base's drive or
    /// share, and an absolute one stays. `C:name` is refused.
    pub(crate) fn placed_under(&self, base: &Self) -> Result<Self, PathFault> {
        match &self.anchor {
            Anchor::Relative => {
                let mut parts = base.parts.clone();
                parts.extend(self.parts.iter().cloned());
                Ok(base.with_parts(parts))
            }
            Anchor::BaseRoot => Ok(Self {
                parts: self.parts.clone(),
                ..base.anchor_only()
            }),
            Anchor::DriveRelative(_) => Err(PathFault::DriveRelative),
            Anchor::Root | Anchor::Drive(_) | Anchor::Share { .. } => Ok(self.clone()),
        }
    }

    /// The text of this path as its style writes it.
    pub(crate) fn render(&self) -> String {
        let separator = match self.style {
            PathStyle::Posix => "/",
            PathStyle::Windows => "\\",
        };
        let mut out = match &self.anchor {
            Anchor::Relative => String::new(),
            Anchor::Root => "/".to_owned(),
            Anchor::BaseRoot => "\\".to_owned(),
            Anchor::Drive(letter) if self.verbatim => format!("\\\\?\\{letter}:\\"),
            Anchor::Drive(letter) => format!("{letter}:\\"),
            Anchor::DriveRelative(letter) => format!("{letter}:"),
            Anchor::Share { server, share } if self.verbatim => {
                format!("\\\\?\\UNC\\{server}\\{share}\\")
            }
            Anchor::Share { server, share } => format!("\\\\{server}\\{share}\\"),
        };
        let mut first = true;
        for part in &self.parts {
            if !first {
                out.push_str(separator);
            }
            first = false;
            match part {
                Part::Name(name) => out.push_str(name),
                Part::Up => out.push_str(".."),
            }
        }
        out
    }

    /// Whether this path lies at or under `root`, comparing the anchors and then component by component. Both are
    /// absolute and collapsed (no `..`); a path with a `..` is never within anything.
    pub(crate) fn is_within(&self, root: &Self, case: CaseRule) -> bool {
        if self.style != root.style || !same_anchor(&self.anchor, &root.anchor) {
            return false;
        }
        if self.parts.iter().any(|part| matches!(part, Part::Up))
            || self.parts.len() < root.parts.len()
        {
            return false;
        }
        root.parts
            .iter()
            .zip(&self.parts)
            .all(|(wanted, found)| match (wanted, found) {
                (Part::Name(wanted), Part::Name(found)) => same_name(wanted, found, case),
                (Part::Up, _) | (_, Part::Up) => false,
            })
    }

    /// The names below `root`, for a path [`is_within`](Self::is_within) it.
    pub(crate) fn below(&self, root: &Self) -> Vec<String> {
        self.parts
            .iter()
            .skip(root.parts.len())
            .filter_map(|part| match part {
                Part::Name(name) => Some(name.clone()),
                Part::Up => None,
            })
            .collect()
    }
}

/// Splits a Windows text (separators already `\`) into its anchor, whether it was verbatim, and the rest.
fn windows_anchor(text: &str) -> Result<(Anchor, bool, &str), PathFault> {
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        return verbatim_anchor(rest);
    }
    if text.starts_with("\\\\.\\") {
        return Err(PathFault::DeviceNamespace);
    }
    if let Some(rest) = text.strip_prefix("\\\\") {
        let (server, after) = rest.split_once('\\').ok_or(PathFault::BadShare)?;
        let (share, after) = after.split_once('\\').unwrap_or((after, ""));
        if server.is_empty() || share.is_empty() {
            return Err(PathFault::BadShare);
        }
        return Ok((share_anchor(server, share), false, after));
    }
    if let Some(letter) = drive_letter(text) {
        let rest = text.get(2..).unwrap_or("");
        return Ok(match rest.strip_prefix('\\') {
            Some(after) => (Anchor::Drive(letter), false, after),
            None => (Anchor::DriveRelative(letter), false, rest),
        });
    }
    Ok(match text.strip_prefix('\\') {
        Some(after) => (Anchor::BaseRoot, false, after),
        None => (Anchor::Relative, false, text),
    })
}

/// The anchor of a `\\?\` path whose prefix is already cut: `C:\...` or `UNC\server\share\...`.
fn verbatim_anchor(rest: &str) -> Result<(Anchor, bool, &str), PathFault> {
    if let Some(letter) = drive_letter(rest) {
        return match rest.get(2..).and_then(|after| after.strip_prefix('\\')) {
            Some(after) => Ok((Anchor::Drive(letter), true, after)),
            None => Err(PathFault::DeviceNamespace),
        };
    }
    let unc = rest
        .strip_prefix("UNC\\")
        .or_else(|| rest.strip_prefix("unc\\"));
    let Some(unc) = unc else {
        return Err(PathFault::DeviceNamespace);
    };
    let (server, after) = unc.split_once('\\').ok_or(PathFault::BadShare)?;
    let (share, after) = after.split_once('\\').unwrap_or((after, ""));
    if server.is_empty() || share.is_empty() {
        return Err(PathFault::BadShare);
    }
    Ok((share_anchor(server, share), true, after))
}

fn share_anchor(server: &str, share: &str) -> Anchor {
    Anchor::Share {
        server: server.to_owned(),
        share: share.to_owned(),
    }
}

/// The upper-cased letter of a leading `X:`.
fn drive_letter(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let letter = chars.next()?;
    (letter.is_ascii_alphabetic() && chars.next() == Some(':')).then(|| letter.to_ascii_uppercase())
}

/// Windows device names, checked on the part of a name before its first dot.
const RESERVED_STEMS: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

fn check_windows_name(name: &str) -> Result<(), PathFault> {
    if name.contains(':') {
        return Err(PathFault::AlternateStream);
    }
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(PathFault::InvalidChar);
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(PathFault::TrailingDotOrSpace);
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_uppercase();
    let numbered = |prefix: &str| {
        let mut digits = upper.strip_prefix(prefix).unwrap_or("").chars();
        matches!(
            (digits.next(), digits.next()),
            (Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
        )
    };
    if RESERVED_STEMS.contains(&upper.as_str()) || numbered("COM") || numbered("LPT") {
        return Err(PathFault::ReservedName);
    }
    Ok(())
}

fn same_anchor(left: &Anchor, right: &Anchor) -> bool {
    match (left, right) {
        (
            Anchor::Share {
                server: left_server,
                share: left_share,
            },
            Anchor::Share {
                server: right_server,
                share: right_share,
            },
        ) => {
            left_server.eq_ignore_ascii_case(right_server)
                && left_share.eq_ignore_ascii_case(right_share)
        }
        _ => left == right,
    }
}

/// Whether two names are one under `case`.
pub(crate) fn same_name(left: &str, right: &str, case: CaseRule) -> bool {
    match case {
        CaseRule::Sensitive => left == right,
        CaseRule::Insensitive => left == right || left.to_lowercase() == right.to_lowercase(),
    }
}
