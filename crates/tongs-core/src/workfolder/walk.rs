//! The physical walk: a path's symlinks followed one component at a time against a file system that a `Probe` answers
//! for, so the same code runs on the real disk and, in tests, on a small map of names (design §7.4).

use std::collections::VecDeque;
use std::io;

use super::lexical::{Lexical, Part, PathFault};

/// Links followed before a walk gives up and calls the path a loop.
// PIN(2026-12-09): design value; Linux follows at most 40 links in one lookup (`MAXSYMLINKS`) [u].
pub(crate) const MAX_LINKS: usize = 40;

/// What a name is, read without following it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Nothing is there (a dangling symlink is a `Link`, not this).
    Missing,
    /// A directory.
    Dir,
    /// Anything that is neither a directory nor a link.
    File,
    /// A symbolic link or, on Windows, a junction.
    Link,
}

/// A failure the file system reported while a path was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProbeError {
    /// The kind the operating system reported.
    pub(crate) kind: io::ErrorKind,
    /// The path the failing call was made on.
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

/// The file system a walk reads.
pub(crate) trait Probe {
    /// What `at` is, without following it (`lstat`).
    fn kind(&self, at: &Lexical) -> Result<Kind, ProbeError>;
    /// Where the link at `at` points, as text.
    fn read_link(&self, at: &Lexical) -> Result<String, ProbeError>;
    /// The existing directory `at` as the system itself spells it: real letter case, no links left.
    fn canonical(&self, at: &Lexical) -> Result<Lexical, ProbeError>;
}

/// Why a walk stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WalkError {
    /// More than [`MAX_LINKS`] links in one path.
    Loop,
    /// A name that is not a directory was used as one; the text is the path up to it.
    NotADirectory(String),
    /// A symlink's target is a form the limit refuses.
    BadTarget { link: String, fault: PathFault },
    /// The file system failed.
    Probe(ProbeError),
}

impl From<ProbeError> for WalkError {
    fn from(error: ProbeError) -> Self {
        Self::Probe(error)
    }
}

/// Resolves `start`, an absolute path, to the place it names: every link before and inside it followed, `..` taken
/// from the place the links led to, and the part that does not exist yet appended as the names it was written with.
/// The result has no `..` and no existing link in it.
///
/// A name is looked at with `Probe::kind`, never with an "exists" test: a dangling link counts as there and is
/// followed to wherever it points, which is how a link to a file outside a folder is caught before the file exists.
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
                // A relative target starts in the link's own directory, where the walk already stands; any other
                // starts at its anchor.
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
