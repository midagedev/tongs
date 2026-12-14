use std::collections::VecDeque;
use std::io;

use super::lexical::{Lexical, Part, PathFault};

// PIN(2026-12-09): design value; Linux follows at most 40 links in one lookup (`MAXSYMLINKS`) [u].
pub(crate) const MAX_LINKS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Missing,
    Dir,
    File,
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProbeError {
    pub(crate) kind: io::ErrorKind,
    pub(crate) at: String,
}

impl ProbeError {
    pub(crate) fn new(error: &io::Error, at: &Lexical) -> Self {
        Self {
            kind: error.kind(),
            at: at.render(),
        }
    }
}

pub(crate) trait Probe {
    fn kind(&self, at: &Lexical) -> Result<Kind, ProbeError>;
    fn read_link(&self, at: &Lexical) -> Result<String, ProbeError>;
    fn canonical(&self, at: &Lexical) -> Result<Lexical, ProbeError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WalkError {
    Loop,
    NotADirectory(String),
    BadTarget { link: String, fault: PathFault },
    Probe(ProbeError),
}

impl From<ProbeError> for WalkError {
    fn from(error: ProbeError) -> Self {
        Self::Probe(error)
    }
}

pub(crate) fn walk<P: Probe>(probe: &P, start: &Lexical) -> Result<Lexical, WalkError> {
    let mut verified = start.anchor_only();
    let mut verified_is_dir = true;
    let mut tail: Vec<String> = Vec::new();
    let mut pending: VecDeque<Part> = start.parts().iter().cloned().collect();
    let mut links = 0_usize;
    while let Some(part) = pending.pop_front() {
        let name = match part {
            Part::Up => {
                if tail.pop().is_none() {
                    verified.pop();
                    verified_is_dir = true;
                }
                continue;
            }
            Part::Name(name) => name,
        };
        if !tail.is_empty() {
            tail.push(name);
            continue;
        }
        if !verified_is_dir {
            return Err(WalkError::NotADirectory(verified.render()));
        }
        let next = verified.pushed(&name);
        match probe.kind(&next)? {
            Kind::Missing => tail.push(name),
            Kind::Dir => verified = next,
            Kind::File => {
                verified = next;
                verified_is_dir = false;
            }
            Kind::Link => {
                links += 1;
                if links > MAX_LINKS {
                    return Err(WalkError::Loop);
                }
                let text = probe.read_link(&next)?;
                let target =
                    Lexical::parse(start.style(), &text).map_err(|fault| WalkError::BadTarget {
                        link: next.render(),
                        fault,
                    })?;
                let landing =
                    target
                        .placed_under(&verified)
                        .map_err(|fault| WalkError::BadTarget {
                            link: next.render(),
                            fault,
                        })?;
                let parts = if target.is_relative() {
                    target.parts()
                } else {
                    verified = landing.anchor_only();
                    landing.parts()
                };
                for part in parts.iter().rev() {
                    pending.push_front(part.clone());
                }
            }
        }
    }
    let canonical = probe.canonical(&verified)?;
    Ok(canonical.with_names(tail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workfolder::fake::{Entry, Fake};
    use crate::workfolder::lexical::{CaseRule, PathStyle};

    fn parsed(style: PathStyle, text: &str) -> Lexical {
        Lexical::parse(style, text).expect("the text parses")
    }

    fn resolved(fake: &Fake, style: PathStyle, text: &str) -> Result<String, WalkError> {
        walk(fake, &parsed(style, text)).map(|path| path.render())
    }

    #[test]
    fn dot_dot_after_a_link_goes_to_the_links_target_parent() {
        let fake = Fake::sensitive(&[
            ("/work", Entry::Dir),
            ("/elsewhere", Entry::Dir),
            ("/elsewhere/deep", Entry::Dir),
            ("/work/link", Entry::Link("/elsewhere/deep")),
        ]);
        assert_eq!(
            resolved(&fake, PathStyle::Posix, "/work/link/../x").as_deref(),
            Ok("/elsewhere/x"),
            "`link/..` leaves through the link's target, not back into /work"
        );
        assert_eq!(
            resolved(&fake, PathStyle::Posix, "/work/missing/../x").as_deref(),
            Ok("/work/x"),
            "`..` after a name that does not exist cancels it"
        );
    }

    #[test]
    fn a_dangling_link_is_followed_not_called_missing() {
        let fake = Fake::sensitive(&[
            ("/work", Entry::Dir),
            ("/work/dangling", Entry::Link("/etc/not-there")),
        ]);
        assert_eq!(
            resolved(&fake, PathStyle::Posix, "/work/dangling").as_deref(),
            Ok("/etc/not-there"),
            "a link whose target does not exist still resolves to its target's place"
        );
    }

    #[test]
    fn a_relative_link_target_starts_in_the_links_directory() {
        let fake = Fake::sensitive(&[
            ("/work", Entry::Dir),
            ("/work/a", Entry::Dir),
            ("/work/a/b", Entry::Link("../c")),
            ("/work/c", Entry::Dir),
        ]);
        assert_eq!(
            resolved(&fake, PathStyle::Posix, "/work/a/b/f").as_deref(),
            Ok("/work/c/f"),
            "`../c` is read from /work/a"
        );
    }

    #[test]
    fn a_loop_and_a_file_used_as_a_directory_are_named() {
        let fake = Fake::sensitive(&[
            ("/work", Entry::Dir),
            ("/work/a", Entry::Link("/work/b")),
            ("/work/b", Entry::Link("/work/a")),
            ("/work/file", Entry::File),
        ]);
        assert_eq!(
            resolved(&fake, PathStyle::Posix, "/work/a/x"),
            Err(WalkError::Loop),
            "two links that point at each other end the walk"
        );
        assert_eq!(
            resolved(&fake, PathStyle::Posix, "/work/file/x"),
            Err(WalkError::NotADirectory("/work/file".to_owned())),
            "a file is not a directory"
        );
    }

    #[test]
    fn windows_links_and_forms_walk_the_same_way() {
        let fake = Fake::insensitive(&[
            ("C:\\", Entry::Dir),
            ("C:\\work", Entry::Dir),
            ("C:\\work\\link", Entry::Link("D:\\data")),
            ("D:\\", Entry::Dir),
            ("D:\\data", Entry::Dir),
        ]);
        assert_eq!(
            resolved(&fake, PathStyle::Windows, "C:/Work/LINK/f.txt").as_deref(),
            Ok("D:\\data\\f.txt"),
            "a drive-qualified link target replaces the drive"
        );
        assert!(
            Lexical::parse(PathStyle::Windows, "D:\\data\\f.txt")
                .expect("parses")
                .is_within(
                    &Lexical::parse(PathStyle::Windows, "d:\\DATA").expect("parses"),
                    CaseRule::Insensitive
                ),
            "windows compares letters without case"
        );
    }
}
