//! The granted roots, the resolver that places a path under one of them, and the proof it was placed: `WorkPath`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::beneath::{Dir, Opened};
use super::error::{RootFault, WorkFolderError};
use super::lexical::{CaseRule, Lexical, PathFault, PathStyle};
use super::walk::{Kind, Probe, ProbeError, WalkError, walk};
use crate::entry::{Added, FolderPath};

/// What a granted root lets the file tools do below it. A root is granted for reading and writing, or for reading only;
/// the shell's sandbox is handed the same decision ([`WorkFolder::writable_roots`]), so the file tools and a confined
/// command agree on which folders take a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Read, list, search, write, edit and move.
    ReadWrite,
    /// Read, list and search only: a write, an edit or a move into or out of it is refused by name.
    ReadOnly,
}

/// A path that was resolved, symlinks followed, and found under a granted root (R8). Only a [`WorkFolder`] makes one,
/// so holding one is the proof; nothing downstream checks it again, except that a run re-resolves it
/// ([`WorkFolder::recheck`]) because the disk may have changed since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkPath {
    /// The text the call wrote, kept so a later re-resolve starts from the same words.
    requested: String,
    /// Where it led: absolute, no `..`, no link.
    resolved: Lexical,
    /// The path as the operating system takes it.
    path: PathBuf,
    /// Which granted root holds it, in the order the host granted them.
    root: usize,
    /// The names below that root.
    below: Vec<String>,
    /// How the model is shown it.
    shown: String,
    /// The root that holds it, as text: what an "always" grant names.
    root_path: String,
    /// Whether the volume of that root takes two names that differ in letter case as one.
    case: CaseRule,
    /// What the root that holds it allows.
    access: Access,
}

impl WorkPath {
    /// Whether the root that holds this path was granted for writing.
    #[must_use]
    pub fn is_writable(&self) -> bool {
        self.access == Access::ReadWrite
    }

    /// Proof that a write below this path's root is allowed: the one check every tool that changes a file makes, at its
    /// plan and again where it writes.
    ///
    /// # Errors
    ///
    /// [`WorkFolderError::ReadOnly`] when the root that holds it was granted for reading only.
    pub fn ensure_writable(&self) -> Result<(), WorkFolderError> {
        if self.is_writable() {
            Ok(())
        } else {
            Err(WorkFolderError::ReadOnly {
                requested: self.requested.clone(),
                root: self.root_path.clone(),
            })
        }
    }

    /// The resolved absolute path, to hand to the file system.
    #[must_use]
    pub fn as_path(&self) -> &Path {
        &self.path
    }

    /// The text the call wrote.
    #[must_use]
    pub fn requested(&self) -> &str {
        &self.requested
    }

    /// The path as the model is shown it: `/`-separated and relative to the root when one folder is granted, the
    /// absolute path when several are (`.` is the root itself).
    #[must_use]
    pub fn shown(&self) -> &str {
        &self.shown
    }

    /// The granted root that holds this path, as an absolute path.
    #[must_use]
    pub fn root_path(&self) -> &str {
        &self.root_path
    }

    /// Which granted root holds this path (its position in the order granted).
    #[must_use]
    pub const fn root_index(&self) -> usize {
        self.root
    }

    /// Whether this is a granted root itself.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.below.is_empty()
    }

    /// The names below the root, outermost first.
    #[must_use]
    pub fn below(&self) -> &[String] {
        &self.below
    }

    /// The names below the root as text slices: what a [`Dir`] walk takes.
    pub(crate) fn names(&self) -> Vec<&str> {
        self.below.iter().map(String::as_str).collect()
    }

    /// The names above the last one, and the last one; `None` for a root.
    pub(crate) fn split(&self) -> Option<(Vec<&str>, &str)> {
        let (last, above) = self.below.split_last()?;
        Some((above.iter().map(String::as_str).collect(), last.as_str()))
    }

    /// The granted root that holds this path, held open: opened from `/` by its canonical path with no link followed.
    /// Every use of this path starts here and walks [`names`](Self::names) below it, so none looks a string up again.
    ///
    /// # Errors
    ///
    /// The `open` that failed, and a link where the root's path had none ([`beneath::link_in_the_way`]).
    pub(crate) fn root_dir(&self) -> io::Result<Dir> {
        Dir::root(&self.root_path)
    }

    /// The directory this path names, opened below its root with no link followed.
    ///
    /// # Errors
    ///
    /// The `open` that failed, [`io::ErrorKind::NotADirectory`] for a file.
    pub(crate) fn open_dir(&self) -> io::Result<Dir> {
        self.root_dir()?.dir(&self.names())
    }

    /// What this path names, open read-only, opened below its root with no link followed: what is read through it is the
    /// file that was opened, not a name looked up again. The answer says what came open ([`Opened`]): a regular file with
    /// its length, a directory, or a named pipe, socket or device that was closed again unread (opening a pipe that has no
    /// writer would wait for one, so it is opened without waiting and never read). This is how a host reads a file of a work
    /// folder that a tool named (the card of an approval shows the file a call would change).
    ///
    /// # Errors
    ///
    /// The `open` that failed, and a link where the resolver found none (the path changed since it was resolved).
    pub fn open_file(&self) -> io::Result<Opened> {
        self.root_dir()?.open(&self.names())
    }

    /// The last name, or `None` for a root.
    #[must_use]
    pub fn file_name(&self) -> Option<&str> {
        self.below.last().map(String::as_str)
    }

    /// Whether a name below the root is `wanted`, by the letter-case rule of the volume that holds the root: on a volume
    /// that ignores case `.GIT` is `.git`. On Windows volumes the short form NTFS gives a name that starts with a dot
    /// (`GIT~1` for `.git`) is the same name too. The names are the ones the resolver left, symlinks followed, so a link
    /// to a directory with that name is read as that name.
    #[must_use]
    pub fn has_name(&self, wanted: &str) -> bool {
        self.below
            .iter()
            .any(|name| self.resolved.style().names(name, wanted, self.case))
    }

    /// Whether this path is `other` or lies under it, compared by component after both were resolved (symlinks followed,
    /// no `..`) and by the letter-case rule of this path's volume.
    #[must_use]
    pub fn is_at_or_under(&self, other: &Self) -> bool {
        self.resolved.is_within(&other.resolved, self.case)
    }
}

/// One granted root, resolved when the folder was made.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Root {
    canonical: Lexical,
    case: CaseRule,
    access: Access,
    /// `canonical` as a journal records a session's folder: made once, by the checking constructor, so a folder that
    /// is written reads back.
    folder: FolderPath,
}

impl Root {
    /// A root at `canonical`, which is absolute with its links followed.
    ///
    /// # Errors
    ///
    /// [`RootFault::Unrecordable`] when the text `canonical` renders as is not a [`FolderPath`].
    fn new(canonical: Lexical, case: CaseRule, access: Access) -> Result<Self, RootFault> {
        let folder = FolderPath::new(canonical.render()).map_err(|_| RootFault::Unrecordable)?;
        Ok(Self {
            canonical,
            case,
            access,
            folder,
        })
    }

    /// Whether the two roots are the same place or one lies inside the other.
    fn overlaps(&self, other: &Self) -> bool {
        self.canonical.is_within(&other.canonical, other.case)
            || other.canonical.is_within(&self.canonical, self.case)
    }
}

/// The folders a session may touch, each resolved once: symlinks followed, so a root that is itself a link is the
/// place it leads to. A limit, not a sandbox (design §7.4): it binds the file tools' paths, no process a command
/// starts. The tools open a path below a root through `beneath::Dir`, so a change between the check and the
/// use is a refusal and not a place outside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkFolder {
    roots: Vec<Root>,
}

impl WorkFolder {
    /// A folder with no granted root: every path is `not_granted`.
    #[must_use]
    pub const fn none() -> Self {
        Self { roots: Vec::new() }
    }

    /// Grants `roots`, each an existing directory named by an absolute path, all for reading and writing. The first is
    /// where a relative path and a command start.
    ///
    /// # Errors
    ///
    /// [`WorkFolderError::BadRoot`] for a root that is relative, not UTF-8, missing, not a directory or unreadable, or
    /// whose folder a journal could not record ([`RootFault::Unrecordable`]).
    pub fn new<I, P>(roots: I) -> Result<Self, WorkFolderError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        Self::granting(roots.into_iter().map(|root| (root, Access::ReadWrite)))
    }

    /// Grants `roots`, each an existing directory named by an absolute path with what it allows. The first is where a
    /// relative path and a command start. A read-only root may not overlap another root, the same place or one inside the
    /// other: a path would have two accesses, and the shell's sandbox, which is handed the writable roots, could not
    /// tell them apart.
    ///
    /// # Errors
    ///
    /// What [`WorkFolder::new`] refuses, and [`WorkFolderError::BadRoot`] with [`RootFault::Overlaps`] for a read-only
    /// root that overlaps another.
    pub fn granting<I, P>(roots: I) -> Result<Self, WorkFolderError>
    where
        I: IntoIterator<Item = (P, Access)>,
        P: AsRef<Path>,
    {
        let mut granted: Vec<Root> = Vec::new();
        for (given, access) in roots {
            let root = grant(&StdProbe, given.as_ref(), access)?;
            if granted.contains(&root) {
                continue;
            }
            let clash = granted.iter().find(|held| {
                root.overlaps(held)
                    && (root.access == Access::ReadOnly || held.access == Access::ReadOnly)
            });
            if let Some(held) = clash {
                return Err(WorkFolderError::BadRoot {
                    root: given.as_ref().to_string_lossy().into_owned(),
                    why: RootFault::Overlaps {
                        with: held.folder.as_str().to_owned(),
                    },
                });
            }
            granted.push(root);
        }
        Ok(Self { roots: granted })
    }

    /// The roots the file tools and a confined command may write below, as text, in the order granted: the one answer
    /// to which folders take a write, which the file tools ([`WorkPath::ensure_writable`]) and the shell's sandbox
    /// ([`crate::tools::SandboxState::confine`]) both read.
    #[must_use]
    pub fn writable_roots(&self) -> Vec<String> {
        self.roots
            .iter()
            .filter(|root| root.access == Access::ReadWrite)
            .map(|root| root.folder.as_str().to_owned())
            .collect()
    }

    /// The roots after the first, with their access: what a session's journal records of the folders beyond the one it
    /// started in, so a reopened session is granted the same ones ([`crate::entry::Folder`]).
    #[must_use]
    pub fn added(&self) -> Vec<Added> {
        self.roots
            .iter()
            .skip(1)
            .map(|root| Added {
                path: root.folder.clone(),
                access: root.access,
            })
            .collect()
    }

    /// The granted roots as text, in the order granted.
    #[must_use]
    pub fn roots(&self) -> Vec<String> {
        self.roots
            .iter()
            .map(|root| root.folder.as_str().to_owned())
            .collect()
    }

    /// The folder a session made with this work folder is started in: the first granted root, where a relative path
    /// and a command start; `None` when no root is granted. It is what a journal's first header records
    /// ([`crate::entry::Folder`]).
    #[must_use]
    pub fn start(&self) -> Option<&FolderPath> {
        self.roots.first().map(|root| &root.folder)
    }

    /// Places `requested` under a granted root.
    ///
    /// A relative path starts at the first root. Symbolic links are followed, a `..` leaves from the place the links
    /// led to, and a name that does not exist yet (a file about to be written) is kept as written below the nearest
    /// directory that does. This reads the file system and so blocks for a few `lstat` calls.
    ///
    /// # Errors
    ///
    /// [`WorkFolderError::NotGranted`] with no root; [`WorkFolderError::BadPath`] and
    /// [`WorkFolderError::BadLink`] for a form the limit refuses; [`WorkFolderError::SymlinkLoop`],
    /// [`WorkFolderError::NotADirectory`] and [`WorkFolderError::Unreadable`] from the walk; and
    /// [`WorkFolderError::Outside`] when the place it leads to is under no root.
    pub fn resolve(&self, requested: &str) -> Result<WorkPath, WorkFolderError> {
        resolve_in(&StdProbe, &self.roots, requested)
    }

    /// [`resolve`](Self::resolve) for a path a tool is about to change.
    ///
    /// # Errors
    ///
    /// Everything [`resolve`](Self::resolve) returns, and [`WorkFolderError::ReadOnly`] for a path under a root that was
    /// granted for reading only.
    pub fn resolve_for_write(&self, requested: &str) -> Result<WorkPath, WorkFolderError> {
        let path = self.resolve(requested)?;
        path.ensure_writable()?;
        Ok(path)
    }

    /// Resolves `planned`'s words again and finds it where it was: the run's second check.
    ///
    /// # Errors
    ///
    /// Everything [`resolve`](Self::resolve) returns, and [`WorkFolderError::Changed`] when the path now leads to
    /// another place inside the folder than it did when planned.
    pub fn recheck(&self, planned: &WorkPath) -> Result<WorkPath, WorkFolderError> {
        let now = self.resolve(&planned.requested)?;
        if now.resolved == planned.resolved {
            Ok(now)
        } else {
            Err(WorkFolderError::Changed {
                requested: planned.requested.clone(),
            })
        }
    }
}

/// Resolves a granted root: it must exist and be a directory; the place it leads to is what is kept.
fn grant<P: Probe>(probe: &P, given: &Path, access: Access) -> Result<Root, WorkFolderError> {
    let bad = |why| WorkFolderError::BadRoot {
        root: given.to_string_lossy().into_owned(),
        why,
    };
    let text = given.to_str().ok_or_else(|| bad(RootFault::NotUtf8))?;
    let lexical =
        Lexical::parse(PathStyle::HOST, text).map_err(|fault| bad(RootFault::Form(fault)))?;
    if !lexical.is_absolute() {
        return Err(bad(RootFault::NotAbsolute));
    }
    let canonical = walk(probe, &lexical).map_err(|error| match error {
        WalkError::Loop => bad(RootFault::Loop),
        WalkError::NotADirectory(_) => bad(RootFault::NotADirectory),
        WalkError::BadTarget { fault, .. } => bad(RootFault::Form(fault)),
        WalkError::Probe(probe) => bad(RootFault::Unreadable(probe.kind)),
    })?;
    match probe.kind(&canonical) {
        Ok(Kind::Dir) => {}
        Ok(Kind::Missing) => return Err(bad(RootFault::Missing)),
        Ok(Kind::File | Kind::Link) => return Err(bad(RootFault::NotADirectory)),
        Err(error) => return Err(bad(RootFault::Unreadable(error.kind))),
    }
    let case = detect_case(&canonical);
    Root::new(canonical, case, access).map_err(bad)
}

/// The resolver itself, over any `Probe`: the real disk in `WorkFolder::resolve`, a map of names in tests.
fn resolve_in<P: Probe>(
    probe: &P,
    roots: &[Root],
    requested: &str,
) -> Result<WorkPath, WorkFolderError> {
    let first = roots.first().ok_or(WorkFolderError::NotGranted)?;
    let bad_path = |fault| WorkFolderError::BadPath {
        requested: requested.to_owned(),
        fault,
    };
    let lexical = Lexical::parse(first.canonical.style(), requested).map_err(bad_path)?;
    let absolute = lexical.placed_under(&first.canonical).map_err(bad_path)?;
    let resolved = walk(probe, &absolute).map_err(|error| match error {
        WalkError::Loop => WorkFolderError::SymlinkLoop {
            requested: requested.to_owned(),
        },
        WalkError::NotADirectory(at) => WorkFolderError::NotADirectory {
            requested: requested.to_owned(),
            at,
        },
        WalkError::BadTarget { link, fault } => WorkFolderError::BadLink { link, fault },
        WalkError::Probe(ProbeError { kind, at }) => WorkFolderError::Unreadable { at, kind },
    })?;
    let Some((root, held)) = roots
        .iter()
        .enumerate()
        .find(|(_, held)| resolved.is_within(&held.canonical, held.case))
    else {
        return Err(WorkFolderError::Outside {
            requested: requested.to_owned(),
            resolved: resolved.render(),
            roots: roots.iter().map(|held| held.canonical.render()).collect(),
        });
    };
    let below = resolved.below(&held.canonical);
    let shown = if roots.len() == 1 {
        if below.is_empty() {
            ".".to_owned()
        } else {
            below.join("/")
        }
    } else {
        resolved.render()
    };
    Ok(WorkPath {
        requested: requested.to_owned(),
        path: PathBuf::from(resolved.render()),
        resolved,
        root,
        below,
        shown,
        root_path: held.canonical.render(),
        case: held.case,
        access: held.access,
    })
}

/// The real disk, read with `lstat`, `readlink` and `realpath`.
struct StdProbe;

impl Probe for StdProbe {
    fn kind(&self, at: &Lexical) -> Result<Kind, ProbeError> {
        match fs::symlink_metadata(at.render()) {
            Ok(meta) if meta.file_type().is_symlink() => Ok(Kind::Link),
            Ok(meta) if meta.is_dir() => Ok(Kind::Dir),
            Ok(_) => Ok(Kind::File),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Kind::Missing),
            Err(error) => Err(ProbeError::new(&error, at)),
        }
    }

    fn read_link(&self, at: &Lexical) -> Result<String, ProbeError> {
        let target = fs::read_link(at.render()).map_err(|error| ProbeError::new(&error, at))?;
        target.to_str().map(str::to_owned).ok_or(ProbeError {
            kind: io::ErrorKind::InvalidData,
            at: at.render(),
        })
    }

    fn canonical(&self, at: &Lexical) -> Result<Lexical, ProbeError> {
        let real = fs::canonicalize(at.render()).map_err(|error| ProbeError::new(&error, at))?;
        let text = real.to_str().ok_or(ProbeError {
            kind: io::ErrorKind::InvalidData,
            at: at.render(),
        })?;
        Lexical::parse(at.style(), text).map_err(|_: PathFault| ProbeError {
            kind: io::ErrorKind::InvalidData,
            at: at.render(),
        })
    }
}

/// Whether the volume holding `root` ignores letter case, found by asking: the same directory under the same name
/// with its last cased name's letters swapped is the same file or it is not. Windows volumes are taken as ignoring
/// case; a root with no letter in its names cannot be asked and is taken as sensitive.
#[cfg(windows)]
fn detect_case(_root: &Lexical) -> CaseRule {
    CaseRule::Insensitive
}

#[cfg(unix)]
fn detect_case(root: &Lexical) -> CaseRule {
    use std::os::unix::fs::MetadataExt;

    use super::lexical::Part;

    let swapped = |name: &str| -> String {
        name.chars()
            .map(|c| {
                if c.is_lowercase() {
                    c.to_uppercase().next().unwrap_or(c)
                } else {
                    c.to_lowercase().next().unwrap_or(c)
                }
            })
            .collect()
    };
    let Some(position) = root
        .parts()
        .iter()
        .rposition(|part| matches!(part, Part::Name(name) if swapped(name) != *name))
    else {
        return CaseRule::Sensitive;
    };
    let other: Vec<Part> = root
        .parts()
        .iter()
        .enumerate()
        .map(|(index, part)| match part {
            Part::Name(name) if index == position => Part::Name(swapped(name)),
            Part::Name(_) | Part::Up => part.clone(),
        })
        .collect();
    let (Ok(own), Ok(twin)) = (
        fs::symlink_metadata(root.render()),
        fs::symlink_metadata(root.with_parts(other).render()),
    ) else {
        return CaseRule::Sensitive;
    };
    if own.dev() == twin.dev() && own.ino() == twin.ino() {
        CaseRule::Insensitive
    } else {
        CaseRule::Sensitive
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workfolder::fake::{Entry, Fake};

    /// A directory of its own under the system's temporary one, removed when dropped, so a test that fails halfway
    /// leaves none behind.
    #[cfg(unix)]
    struct Scratch(PathBuf);

    #[cfg(unix)]
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("create the scratch directory");
            Self(dir)
        }
    }

    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            // A leftover directory under the temporary root is harmless; the test's verdict does not depend on it.
            if fs::remove_dir_all(&self.0).is_err() {}
        }
    }

    fn root_of(text: &str, style: PathStyle, case: CaseRule) -> Root {
        Root::new(
            Lexical::parse(style, text).expect("root text parses"),
            case,
            Access::ReadWrite,
        )
        .expect("root text is a folder path")
    }

    fn posix_roots() -> Vec<Root> {
        vec![root_of("/work/proj", PathStyle::Posix, CaseRule::Sensitive)]
    }

    #[test]
    fn a_name_is_matched_by_the_volumes_letter_case_rule_and_a_path_is_under_another_by_component()
    {
        let entries = [
            ("/work", Entry::Dir),
            ("/work/proj", Entry::Dir),
            ("/work/proj/.git", Entry::Dir),
            ("/work/proj/sub", Entry::Dir),
        ];
        let sensitive = Fake::sensitive(&entries);
        let folded = Fake::insensitive(&entries);
        let place = |fake: &Fake, case, text: &str| {
            let roots = vec![root_of("/work/proj", PathStyle::Posix, case)];
            resolve_in(fake, &roots, text).expect("inside")
        };
        for (fake, case, shouts, quiet) in [
            (
                &sensitive,
                CaseRule::Sensitive,
                false,
                "a case-sensitive volume keeps `.GIT` apart",
            ),
            (
                &folded,
                CaseRule::Insensitive,
                true,
                "a volume that ignores case reads `.GIT` as `.git`",
            ),
        ] {
            assert!(
                place(fake, case, ".git/config").has_name(".git"),
                "`.git` is `.git` on either volume"
            );
            assert_eq!(
                place(fake, case, ".GIT/config").has_name(".git"),
                shouts,
                "{quiet}"
            );
            assert_eq!(
                place(fake, case, "sub/.Git/x").has_name(".git"),
                shouts,
                "{quiet}: at depth"
            );
            assert!(
                !place(fake, case, "sub/git/x").has_name(".git"),
                "a name without the dot is another"
            );
            assert!(
                !place(fake, case, "sub/a.git").has_name(".git"),
                "a longer name is another"
            );
        }
        let at = |text: &str| place(&sensitive, CaseRule::Sensitive, text);
        assert!(at("sub/a/b").is_at_or_under(&at("sub")), "below");
        assert!(at("sub").is_at_or_under(&at("sub")), "itself");
        assert!(
            !at("sub-more/a").is_at_or_under(&at("sub")),
            "a sibling that shares the prefix"
        );
        assert!(
            !at("sub").is_at_or_under(&at("sub/a")),
            "above is not under"
        );
        let cased = place(&folded, CaseRule::Insensitive, "SUB/a");
        assert!(
            cased.is_at_or_under(&place(&folded, CaseRule::Insensitive, "sub")),
            "under another spelling of the same name on a volume that ignores case"
        );
    }

    #[test]
    fn on_a_windows_style_root_the_short_name_of_dot_git_is_dot_git() {
        let name = |names: &str| PathStyle::Windows.names(names, ".git", CaseRule::Insensitive);
        assert!(name(".git"), "the name itself");
        assert!(
            name("GIT~1"),
            "NTFS's short name reaches the same directory"
        );
        assert!(name("git~1"), "in any letter case");
        // PIN(2026-12-11): this asserted `!name("GIT~2")` ("another short name"). Re-pinned by review F6 of the modes port: NTFS
        // numbers a short name from the smallest `N` the directory does not hold, so `.git` created after another name took
        // `GIT~1` is `GIT~2`, which reaches the same directory. Derived from Microsoft's 8.3 name generation [u: never run on
        // Windows here]; the guard asks more (a file the person named `GIT~2` asks too), never less.
        assert!(name("GIT~2"), "the short name where `GIT~1` was held");
        assert!(name("git~10"), "and a longer number");
        for other in [
            "GIT~",
            "GIT~x",
            "GIT~1x",
            "GIT~1.txt",
            "GITX~1",
            "~1",
            "GIT",
            "GI~1",
        ] {
            assert!(!name(other), "{other} is another name");
        }
        assert!(
            !PathStyle::Posix.names("GIT~1", ".git", CaseRule::Sensitive),
            "a POSIX name is just a name"
        );
    }

    #[test]
    fn a_relative_path_starts_at_the_first_root_and_shows_relative() {
        let fake = Fake::sensitive(&[("/work", Entry::Dir), ("/work/proj", Entry::Dir)]);
        let path = resolve_in(&fake, &posix_roots(), "src/new.rs").expect("inside");
        assert_eq!(
            path.shown(),
            "src/new.rs",
            "one root shows root-relative names"
        );
        assert_eq!(
            path.as_path(),
            Path::new("/work/proj/src/new.rs"),
            "the absolute place"
        );
        assert_eq!(path.below(), ["src", "new.rs"], "the names below the root");
        assert!(!path.is_root(), "a file is not the root");
        assert!(
            resolve_in(&fake, &posix_roots(), ".")
                .expect("the root")
                .is_root(),
            "`.` is the root"
        );
    }

    #[test]
    fn dot_dot_and_absolute_paths_that_leave_are_outside() {
        let fake = Fake::sensitive(&[("/work", Entry::Dir), ("/work/proj", Entry::Dir)]);
        for text in [
            "../other",
            "/etc/passwd",
            "a/../../x",
            "/work/proj/../other",
        ] {
            assert!(
                matches!(
                    resolve_in(&fake, &posix_roots(), text),
                    Err(WorkFolderError::Outside { .. })
                ),
                "{text} leaves the root"
            );
        }
        assert!(
            resolve_in(&fake, &posix_roots(), "a/../b").is_ok(),
            "a `..` that stays inside is fine"
        );
    }

    #[test]
    fn a_sibling_that_shares_the_roots_prefix_is_outside() {
        let fake = Fake::sensitive(&[
            ("/work", Entry::Dir),
            ("/work/proj", Entry::Dir),
            ("/work/proj-evil", Entry::Dir),
        ]);
        assert!(
            matches!(
                resolve_in(&fake, &posix_roots(), "/work/proj-evil/x"),
                Err(WorkFolderError::Outside { .. })
            ),
            "containment is by component, not by string prefix"
        );
    }

    #[test]
    fn a_link_inside_the_folder_that_points_out_is_outside_even_when_dangling() {
        let fake = Fake::sensitive(&[
            ("/work", Entry::Dir),
            ("/work/proj", Entry::Dir),
            ("/work/proj/out", Entry::Link("/etc")),
            ("/work/proj/gone", Entry::Link("/etc/not-there")),
            ("/work/proj/in", Entry::Link("sub")),
            ("/work/proj/sub", Entry::Dir),
        ]);
        for text in ["out/passwd", "out", "gone", "out/../x"] {
            assert!(
                matches!(
                    resolve_in(&fake, &posix_roots(), text),
                    Err(WorkFolderError::Outside { .. })
                ),
                "{text} leads out through a link"
            );
        }
        let inside = resolve_in(&fake, &posix_roots(), "in/f").expect("a link that stays inside");
        assert_eq!(
            inside.shown(),
            "sub/f",
            "the link is followed to the place it leads"
        );
    }

    #[test]
    fn two_roots_show_absolute_paths_and_name_the_holding_root() {
        let roots = vec![
            root_of("/a", PathStyle::Posix, CaseRule::Sensitive),
            root_of("/b", PathStyle::Posix, CaseRule::Sensitive),
        ];
        let fake = Fake::sensitive(&[("/a", Entry::Dir), ("/b", Entry::Dir)]);
        let path = resolve_in(&fake, &roots, "/b/x.txt").expect("second root");
        assert_eq!(path.root_index(), 1, "held by the second root");
        assert_eq!(
            path.shown(),
            "/b/x.txt",
            "several roots show absolute paths"
        );
    }

    #[test]
    fn windows_forms_resolve_or_are_refused_by_name() {
        let roots = vec![root_of(
            "C:\\Work",
            PathStyle::Windows,
            CaseRule::Insensitive,
        )];
        let fake = Fake::insensitive(&[("C:\\", Entry::Dir), ("C:\\Work", Entry::Dir)]);
        assert_eq!(
            resolve_in(&fake, &roots, "c:/WORK/Src\\main.rs")
                .expect("mixed separators and case")
                .shown(),
            "Src/main.rs",
            "drive letter, root and separators are read without case or slash style"
        );
        assert_eq!(
            resolve_in(&fake, &roots, "\\work\\a.txt")
                .expect("rooted on the base's drive")
                .shown(),
            "a.txt",
            "a leading backslash takes the base's drive"
        );
        assert!(
            matches!(
                resolve_in(&fake, &roots, "D:\\elsewhere"),
                Err(WorkFolderError::Outside { .. })
            ),
            "another drive is outside"
        );
        for (text, fault) in [
            ("C:rel", PathFault::DriveRelative),
            ("\\\\.\\COM1", PathFault::DeviceNamespace),
            ("\\\\?\\GLOBALROOT\\x", PathFault::DeviceNamespace),
            ("a.txt:stream", PathFault::AlternateStream),
            ("NUL.txt", PathFault::ReservedName),
            ("dir\\com1", PathFault::ReservedName),
            ("name.", PathFault::TrailingDotOrSpace),
            // Review F6, 2026-12-11: the forms Windows reads as `.git` are refused here, before any `.git` comparison.
            (".git.", PathFault::TrailingDotOrSpace),
            (".git ", PathFault::TrailingDotOrSpace),
            (".git::$INDEX_ALLOCATION", PathFault::AlternateStream),
            ("a<b", PathFault::InvalidChar),
            ("\\\\server", PathFault::BadShare),
            ("\\\\?\\C:\\a\\..\\b", PathFault::VerbatimDots),
            ("", PathFault::Empty),
            ("a\0b", PathFault::Nul),
        ] {
            assert_eq!(
                resolve_in(&fake, &roots, text),
                Err(WorkFolderError::BadPath {
                    requested: text.to_owned(),
                    fault
                }),
                "{text:?} is refused as {fault:?}"
            );
        }
    }

    #[test]
    fn a_verbatim_root_and_a_share_root_compare_with_their_plain_forms() {
        let verbatim = root_of("\\\\?\\C:\\Work", PathStyle::Windows, CaseRule::Insensitive);
        let plain = Lexical::parse(PathStyle::Windows, "c:\\work\\x").expect("parses");
        assert!(
            plain.is_within(&verbatim.canonical, verbatim.case),
            "`\\\\?\\C:\\Work` and `c:\\work` are one place"
        );
        let share = root_of(
            "\\\\Srv\\Data\\p",
            PathStyle::Windows,
            CaseRule::Insensitive,
        );
        let under = Lexical::parse(PathStyle::Windows, "\\\\srv\\data\\P\\f").expect("parses");
        assert!(
            under.is_within(&share.canonical, share.case),
            "server and share ignore case"
        );
    }

    #[test]
    fn case_matters_only_when_the_volume_says_so() {
        let sensitive = root_of("/Work", PathStyle::Posix, CaseRule::Sensitive);
        let insensitive = root_of("/Work", PathStyle::Posix, CaseRule::Insensitive);
        let candidate = Lexical::parse(PathStyle::Posix, "/work/x").expect("parses");
        assert!(
            !candidate.is_within(&sensitive.canonical, sensitive.case),
            "/work is not /Work on a case-sensitive volume"
        );
        assert!(
            candidate.is_within(&insensitive.canonical, insensitive.case),
            "/work is /Work on a volume that ignores case"
        );
    }

    /// Asks the real volume whether it ignores case, by looking for the same directory under a swapped spelling, and
    /// checks that the rule `grant` records for a root there says the same.
    #[cfg(unix)]
    #[test]
    fn the_case_rule_of_a_real_root_is_what_the_volume_says() {
        // The directory name has letters of both cases once swapped; the system's temporary folder is a real volume.
        let probe = Scratch::new("tongs-case-probe");
        let real = fs::canonicalize(&probe.0).expect("resolve it");
        let swapped = real.with_file_name(
            real.file_name()
                .expect("a name")
                .to_string_lossy()
                .to_uppercase(),
        );
        let volume_ignores_case = fs::symlink_metadata(&swapped).is_ok();
        let lexical =
            Lexical::parse(PathStyle::HOST, real.to_str().expect("utf-8")).expect("parses");
        let rule = detect_case(&lexical);
        let want = if volume_ignores_case {
            CaseRule::Insensitive
        } else {
            CaseRule::Sensitive
        };
        assert_eq!(
            rule, want,
            "the rule found for a root follows what the volume does with a swapped spelling"
        );
    }

    #[test]
    fn no_roots_is_not_granted() {
        let fake = Fake::sensitive(&[]);
        assert_eq!(
            resolve_in(&fake, &[], "a"),
            Err(WorkFolderError::NotGranted),
            "nothing granted, nothing usable"
        );
    }

    /// A folder as a journal records it, written and read once: the text a header holds.
    fn written_and_read(folder: &FolderPath) -> FolderPath {
        let text = serde_json::to_string(folder).expect("a folder path serializes");
        serde_json::from_str(&text).expect("what was written reads back")
    }

    #[test]
    fn every_absolute_path_either_grammar_reads_renders_as_a_folder_path_that_reads_back() {
        // The anchors of both grammars, with and without a drive, a share or a verbatim prefix, over tails of names,
        // dots, parents, spaces and non-ASCII; the pure parser reads the Windows forms on any host, so they are held
        // here whatever the host is. A tail the grammar refuses is not a root and is skipped by `parse`.
        let anchors = [
            "/",
            "//",
            "\\",
            "\\\\",
            "C:\\",
            "c:/",
            "C:",
            "\\\\server\\share\\",
            "\\\\server\\share",
            "\\\\?\\C:\\",
            "\\\\?\\UNC\\server\\share\\",
            "",
        ];
        let tails = [
            "", "a", "a/b", "a\\b", ".", "..", "a/..", "x y", "é", "a\nb", "-x",
        ];
        let mut absolute = 0_usize;
        for style in [PathStyle::Posix, PathStyle::Windows] {
            for anchor in anchors {
                for tail in tails {
                    let text = format!("{anchor}{tail}");
                    let Ok(lexical) = Lexical::parse(style, &text) else {
                        continue;
                    };
                    if !lexical.is_absolute() {
                        continue;
                    }
                    absolute += 1;
                    let root = Root::new(lexical, CaseRule::Sensitive, Access::ReadWrite)
                        .unwrap_or_else(|fault| {
                            panic!("{style:?} {text:?} is absolute and must be recordable: {fault}")
                        });
                    assert_eq!(
                        written_and_read(&root.folder),
                        root.folder,
                        "{style:?} {text:?}: the folder a header writes is the one it reads"
                    );
                    assert_eq!(
                        root.folder.as_str(),
                        root.canonical.render(),
                        "{style:?} {text:?}: the recorded text is the root's own"
                    );
                }
            }
        }
        // Measured on 2026-12-10 (a run of this test with the count in the failure): 82 of the 264 texts are absolute
        // under their grammar. A new anchor or tail changes it on purpose: the count is how a table that silently
        // stopped reaching the forms (a parser that refuses them all) is seen.
        assert_eq!(
            absolute, 82,
            "the table reaches both grammars' absolute forms, not a handful"
        );
    }

    #[test]
    fn a_root_whose_rendered_text_would_not_read_back_is_refused_by_name() {
        // A NUL in a component is the one way a parsed absolute path renders as no folder path; `parse` refuses a NUL
        // in a whole text, so the component is put in by hand.
        let base = Lexical::parse(PathStyle::Posix, "/a").expect("parses");
        let broken = base.with_names(vec!["b\0c".to_owned()]);
        assert_eq!(
            Root::new(broken, CaseRule::Sensitive, Access::ReadWrite),
            Err(RootFault::Unrecordable),
            "no folder is made that a journal could not read"
        );
        assert_eq!(
            RootFault::Unrecordable.to_string(),
            "the folder it leads to would not read back from a journal as a folder path",
            "the refusal says why a root that exists and is a directory is refused"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_a_real_work_folder_records_reads_back_whatever_its_name_holds() {
        let scratch = Scratch::new("tongs-folder-names");
        let base = &scratch.0;
        let names = [
            "plain",
            "with space",
            "-leading dash",
            "quo\"te'and`tick",
            "new\nline",
            "esc\x1b[2Jseq",
            "tab\there",
            "\u{c9}t\u{e9} \u{d55c}\u{ae00}",
            "back\\slash",
        ];
        for name in names {
            let dir = base.join(name);
            fs::create_dir_all(&dir).expect("create a directory of that name");
            let work = WorkFolder::new([&dir]).unwrap_or_else(|error| {
                panic!("{name:?} is a directory and must be granted: {error}")
            });
            let folder = work.start().expect("one root is granted");
            assert_eq!(
                &written_and_read(folder),
                folder,
                "{name:?}: the folder a session of it writes is the one its journal reads"
            );
            assert_eq!(
                work.roots(),
                [folder.as_str().to_owned()],
                "{name:?}: the roots and the recorded folder are one text"
            );
        }
    }
}
