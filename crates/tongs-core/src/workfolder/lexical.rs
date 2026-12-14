use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathStyle {
    Posix,
    Windows,
}

impl PathStyle {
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

    pub(crate) const HOST: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Posix
    };
}

// PIN(2026-12-11): design value; the number is any digits, not only 1 (Microsoft's 8.3 name generation) [u]
fn is_short_form(name: &str, stem: &str) -> bool {
    name.rsplit_once('~').is_some_and(|(base, number)| {
        base.eq_ignore_ascii_case(stem)
            && !number.is_empty()
            && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaseRule {
    #[cfg_attr(
        all(windows, not(test)),
        expect(
            dead_code,
            reason = "Windows volumes are taken as ignoring case; only the pure tests build this"
        )
    )]
    Sensitive,
    Insensitive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathFault {
    Empty,
    Nul,
    ControlChar,
    DeviceNamespace,
    BadShare,
    DriveRelative,
    ReservedName,
    AlternateStream,
    InvalidChar,
    TrailingDotOrSpace,
    VerbatimDots,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tilde<'a> {
    Absent,
    Home { below: &'a str },
    Named,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Anchor {
    Relative,
    Root,
    BaseRoot,
    Drive(char),
    DriveRelative(char),
    Share { server: String, share: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Name(String),
    Up,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lexical {
    style: PathStyle,
    anchor: Anchor,
    verbatim: bool,
    parts: Vec<Part>,
}

impl Lexical {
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

    pub(crate) const fn style(&self) -> PathStyle {
        self.style
    }

    pub(crate) const fn is_absolute(&self) -> bool {
        matches!(
            self.anchor,
            Anchor::Root | Anchor::Drive(_) | Anchor::Share { .. }
        )
    }

    pub(crate) const fn is_relative(&self) -> bool {
        matches!(self.anchor, Anchor::Relative)
    }

    pub(crate) fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub(crate) fn anchor_only(&self) -> Self {
        Self {
            parts: Vec::new(),
            ..self.clone()
        }
    }

    pub(crate) fn pushed(&self, name: &str) -> Self {
        let mut next = self.clone();
        next.parts.push(Part::Name(name.to_owned()));
        next
    }

    pub(crate) fn pop(&mut self) {
        self.parts.pop();
    }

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

    pub(crate) fn with_parts(&self, parts: Vec<Part>) -> Self {
        Self {
            parts,
            ..self.clone()
        }
    }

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

fn drive_letter(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let letter = chars.next()?;
    (letter.is_ascii_alphabetic() && chars.next() == Some(':')).then(|| letter.to_ascii_uppercase())
}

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

pub(crate) fn same_name(left: &str, right: &str, case: CaseRule) -> bool {
    match case {
        CaseRule::Sensitive => left == right,
        CaseRule::Insensitive => left == right || left.to_lowercase() == right.to_lowercase(),
    }
}
