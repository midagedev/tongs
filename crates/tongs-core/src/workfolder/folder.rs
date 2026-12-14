//! The granted roots, the resolver that places a path under one of them, and the proof it was placed: `WorkPath`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::beneath::{Dir, Opened};
use super::error::{RootFault, WorkFolderError};
use super::lexical::{CaseRule, Lexical, PathFault, PathStyle, Tilde, tilde};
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
    /// absolute path when several are (`.` is the root itself). A relative one whose first name starts with `~` is written
    /// from `./` (`./~/x`), because `~/x` as a path is the home folder's: what is shown, sent back, leads to the same place.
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

/// Result of dynamically granting a directory read-only to an existing [`WorkFolder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantOutcome {
    /// The directory is already covered by an existing granted root (for example, inside the work
    /// folder or already granted earlier in the session).
    AlreadyCovered,
    /// A new read-only root was added; `folder` holds the updated roots and `added` is the journal
    /// record matching `--add-dir PATH:ro`.
    Granted {
        /// The updated work folder.
        folder: WorkFolder,
        /// The recorded added root.
        added: Added,
    },
}

/// The folders a session may touch, each resolved once: symlinks followed, so a root that is itself a link is the
/// place it leads to. A limit, not a sandbox (design §7.4): it binds the file tools' paths, no process a command
/// starts. The tools open a path below a root through `beneath::Dir`, so a change between the check and the
/// use is a refusal and not a place outside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkFolder {
    roots: Vec<Root>,
    /// Optional ephemeral read-only root (such as the session's sandbox `$TMPDIR`): file tools can resolve and read
    /// below it through [`beneath::Dir`], while [`WorkFolder::roots`] and [`WorkFolder::added`] stay limited to the
    /// granted roots and single-root paths under `roots[0]` keep rendering as relative names.
    ephemeral: Option<Box<Root>>,
    /// The home folder of the person who runs the host, which a path that starts with `~` means; none when the host gave
    /// none ([`WorkFolder::with_home`]), and then such a path is `no_home`.
    home: Option<Lexical>,
}

impl WorkFolder {
    /// A folder with no granted root: every path is `not_granted`.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            roots: Vec::new(),
            ephemeral: None,
            home: None,
        }
    }

    /// This folder with `home` as the home folder a path means when its first component is exactly `~` (`~` and `~/x`; a
    /// name that is really `~` is `./~`). The path is placed under `home` and judged as any absolute path is: it is
    /// refused as outside every root unless `home` is inside one. A `~name` (another user's home) is never expanded.
    ///
    /// `home` is the host's one answer, read where the host reads its environment (this crate reads none, R18). One that
    /// is not an absolute path is no home: a `~` path is then `no_home`, never a place made up from it.
    #[must_use]
    pub fn with_home(self, home: &str) -> Self {
        let home = Lexical::parse(PathStyle::HOST, home)
            .ok()
            .filter(Lexical::is_absolute);
        Self { home, ..self }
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
        Ok(Self {
            roots: granted,
            ephemeral: None,
            home: None,
        })
    }

    /// Grants `dir` for reading only on top of this folder's roots, preserving `home`.
    ///
    /// Returns [`GrantOutcome::AlreadyCovered`] when the canonical directory already lies inside
    /// an existing granted root (for example a project skill inside the work folder, or a skill
    /// already loaded earlier in the session). Returns [`WorkFolderError::BadRoot`] with
    /// [`RootFault::Overlaps`] when an existing root lies inside `dir`.
    ///
    /// # Errors
    ///
    /// What [`WorkFolder::granting`] refuses for an unreadable, missing, non-directory, or
    /// overlapping root.
    pub fn grant_read_only(&self, dir: &Path) -> Result<GrantOutcome, WorkFolderError> {
        let root = grant(&StdProbe, dir, Access::ReadOnly)?;
        if self
            .roots
            .iter()
            .any(|held| root.canonical.is_within(&held.canonical, held.case))
        {
            return Ok(GrantOutcome::AlreadyCovered);
        }
        if let Some(held) = self
            .roots
            .iter()
            .find(|held| held.canonical.is_within(&root.canonical, root.case))
        {
            return Err(WorkFolderError::BadRoot {
                root: dir.to_string_lossy().into_owned(),
                why: RootFault::Overlaps {
                    with: held.folder.as_str().to_owned(),
                },
            });
        }
        let added = Added {
            path: root.folder.clone(),
            access: Access::ReadOnly,
        };
        let mut roots = self.roots.clone();
        roots.push(root);
        Ok(GrantOutcome::Granted {
            folder: Self {
                roots,
                ephemeral: self.ephemeral.clone(),
                home: self.home.clone(),
            },
            added,
        })
    }

    /// Attaches `dir` as an ephemeral read-only root (for example the session's sandbox temp folder `$TMPDIR`).
    ///
    /// Unlike [`grant_read_only`](Self::grant_read_only), an ephemeral root is not listed in [`roots`](Self::roots) or
    /// [`added`](Self::added) and does not switch single-root relative display of paths under [`start`](Self::start) to
    /// absolute paths. Returns `self` unchanged when `self` has no granted root, when `dir` is already covered by a
    /// granted root, or when `dir` cannot be granted.
    #[must_use]
    pub fn with_ephemeral_read_only(self, dir: &Path) -> Self {
        if self.roots.is_empty() {
            return self;
        }
        // R4 reason: the sandbox temp folder may not exist in unit tests with synthetic paths, or may already lie under
        // or overlap an existing root; leave `self` unchanged rather than failing context construction.
        let Ok(root) = grant(&StdProbe, dir, Access::ReadOnly) else {
            return self;
        };
        if self.roots.iter().any(|held| root.overlaps(held)) {
            return self;
        }
        Self {
            ephemeral: Some(Box::new(root)),
            ..self
        }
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
    /// A relative path starts at the first root; one whose first component is `~` starts at the home folder
    /// ([`with_home`](Self::with_home)). Symbolic links are followed, a `..` leaves from the place the links
    /// led to, and a name that does not exist yet (a file about to be written) is kept as written below the nearest
    /// directory that does. This reads the file system and so blocks for a few `lstat` calls.
    ///
    /// # Errors
    ///
    /// [`WorkFolderError::NotGranted`] with no root; [`WorkFolderError::BadPath`] and
    /// [`WorkFolderError::BadLink`] for a form the limit refuses; [`WorkFolderError::NoHome`] for a `~` path when no home
    /// folder is known and [`WorkFolderError::OtherHome`] for a `~name`; [`WorkFolderError::SymlinkLoop`],
    /// [`WorkFolderError::NotADirectory`] and [`WorkFolderError::Unreadable`] from the walk; and
    /// [`WorkFolderError::Outside`] when the place it leads to is under no root.
    pub fn resolve(&self, requested: &str) -> Result<WorkPath, WorkFolderError> {
        resolve_with_ephemeral(
            &StdProbe,
            &self.roots,
            self.ephemeral.as_deref(),
            self.home.as_ref(),
            requested,
        )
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

    /// Places a `/`-separated relative path directly beneath the primary root without probing the filesystem (no
    /// symlinks followed). Used by snapshot scanning and restore planning where every workspace access goes through
    /// `beneath::Dir` (which never follows symlinks) and an ancestor on disk may currently be a regular file awaiting
    /// replacement during a file-to-directory transition.
    pub(crate) fn place_below_primary_lexical(
        &self,
        rel: &str,
    ) -> Result<WorkPath, WorkFolderError> {
        let Some(first) = self.roots.first() else {
            return Err(WorkFolderError::NotGranted);
        };
        let requested = format!("./{rel}");
        let bad_path = |fault| WorkFolderError::BadPath {
            requested: requested.clone(),
            fault,
        };
        let lexical = Lexical::parse(first.canonical.style(), &requested).map_err(bad_path)?;
        let resolved = lexical.placed_under(&first.canonical).map_err(bad_path)?;
        if !resolved.is_within(&first.canonical, first.case) {
            return Err(WorkFolderError::Outside {
                requested,
                resolved: resolved.render(),
                roots: self
                    .roots
                    .iter()
                    .map(|held| held.canonical.render())
                    .collect(),
            });
        }
        let below = resolved.below(&first.canonical);
        let shown = if self.roots.len() == 1 {
            relative_shown(&below)
        } else {
            resolved.render()
        };
        Ok(WorkPath {
            requested,
            path: PathBuf::from(resolved.render()),
            resolved,
            root: 0,
            below,
            shown,
            root_path: first.canonical.render(),
            case: first.case,
            access: first.access,
        })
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

/// The resolver itself, over any `Probe`: the real disk in `WorkFolder::resolve`, a map of names in tests. It reads the
/// first component `~` of a path as the folder `home` is, and refuses `~name` and a `~` with no `home`, by name; every other
/// text is read as written. The one place a `~` is read, so no tool reads it for itself.
fn resolve_with_ephemeral<P: Probe>(
    probe: &P,
    roots: &[Root],
    ephemeral: Option<&Root>,
    home: Option<&Lexical>,
    requested: &str,
) -> Result<WorkPath, WorkFolderError> {
    let first = roots.first().ok_or(WorkFolderError::NotGranted)?;
    match tilde(first.canonical.style(), requested) {
        Tilde::Absent => place(probe, roots, ephemeral, requested, requested),
        Tilde::Named => Err(WorkFolderError::OtherHome {
            requested: requested.to_owned(),
        }),
        Tilde::Home { below } => {
            let home = home.ok_or_else(|| WorkFolderError::NoHome {
                requested: requested.to_owned(),
            })?;
            place(probe, roots, ephemeral, requested, &under_home(home, below))
        }
    }
}

/// The text of `below` placed under `home`, whatever `below` holds: joined as text, so a `below` that is itself rooted
/// (`~//etc`, `~/C:/x`) stays below `home` and is never read as a path of its own.
fn under_home(home: &Lexical, below: &str) -> String {
    let separator = match home.style() {
        PathStyle::Posix => '/',
        PathStyle::Windows => '\\',
    };
    format!("{}{separator}{below}", home.render())
}

/// Places the path that `requested` says, read from the text `read` (the same text, or `requested` with its `~` written
/// out), under a granted root (or, read-only, under the optional ephemeral root). `requested` is what errors and the
/// [`WorkPath`] keep, so the run resolves the same words.
fn place<P: Probe>(
    probe: &P,
    roots: &[Root],
    ephemeral: Option<&Root>,
    requested: &str,
    read: &str,
) -> Result<WorkPath, WorkFolderError> {
    let first = roots.first().ok_or(WorkFolderError::NotGranted)?;
    let bad_path = |fault| WorkFolderError::BadPath {
        requested: requested.to_owned(),
        fault,
    };
    let lexical = Lexical::parse(first.canonical.style(), read).map_err(bad_path)?;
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
    let (root, held, in_ephemeral) = if let Some((idx, held)) = roots
        .iter()
        .enumerate()
        .find(|(_, held)| resolved.is_within(&held.canonical, held.case))
    {
        (idx, held, false)
    } else if let Some(temp) =
        ephemeral.filter(|held| resolved.is_within(&held.canonical, held.case))
    {
        (roots.len(), temp, true)
    } else {
        return Err(WorkFolderError::Outside {
            requested: requested.to_owned(),
            resolved: resolved.render(),
            roots: roots.iter().map(|held| held.canonical.render()).collect(),
        });
    };
    let below = resolved.below(&held.canonical);
    let shown = if !in_ephemeral && roots.len() == 1 {
        relative_shown(&below)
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

/// The names below the only root as the model is shown them: `/`-separated, `.` for the root. A first name that starts with
/// `~` gets a `./` before it, because `~/x` as a path means the home folder: what is shown is a path that, sent back, leads
/// to the place shown.
fn relative_shown(below: &[String]) -> String {
    let joined = below.join("/");
    match below.first() {
        None => ".".to_owned(),
        Some(first) if first.starts_with('~') => format!("./{joined}"),
        Some(_) => joined,
    }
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

    fn resolve_homed<P: Probe>(
        probe: &P,
        roots: &[Root],
        home: Option<&Lexical>,
        requested: &str,
    ) -> Result<WorkPath, WorkFolderError> {
        resolve_with_ephemeral(probe, roots, None, home, requested)
    }

    fn resolve_in<P: Probe>(
        probe: &P,
        roots: &[Root],
        requested: &str,
    ) -> Result<WorkPath, WorkFolderError> {
        place(probe, roots, None, requested, requested)
    }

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

    #[test]
    fn only_a_first_component_of_exactly_tilde_names_the_home_folder() {
        use PathStyle::{Posix, Windows};
        let home = |below| Tilde::Home { below };
        for (style, text, want) in [
            (Posix, "~", home("")),
            (Posix, "~/", home("")),
            (Posix, "~/a/b", home("a/b")),
            (Posix, "~//a", home("/a")),
            (Posix, "~/../a", home("../a")),
            (Posix, "~bob", Tilde::Named),
            (Posix, "~bob/x", Tilde::Named),
            (Posix, "~+", Tilde::Named),
            (Posix, "~-/x", Tilde::Named),
            (Posix, "~\\x", Tilde::Named),
            (Posix, "./~", Tilde::Absent),
            (Posix, "./~/x", Tilde::Absent),
            (Posix, "a/~/x", Tilde::Absent),
            (Posix, "/~/x", Tilde::Absent),
            (Posix, "x~", Tilde::Absent),
            (Posix, "..", Tilde::Absent),
            (Posix, "", Tilde::Absent),
            (Windows, "~\\x", home("x")),
            (Windows, "~/x", home("x")),
            (Windows, "~", home("")),
            (Windows, "~bob\\x", Tilde::Named),
            (Windows, ".\\~\\x", Tilde::Absent),
            (Windows, "C:\\~", Tilde::Absent),
            (Windows, "\\~", Tilde::Absent),
        ] {
            assert_eq!(tilde(style, text), want, "{text:?} under {style:?}");
        }
    }

    /// The fake volume of the `~` tests: a work folder `/work/proj` with a folder `h` and a folder named `~` in it, a home
    /// folder `/home/u` outside it, and `/home/link`, a home folder that is a link into the work folder.
    fn tilde_volume() -> Fake {
        Fake::sensitive(&[
            ("/work", Entry::Dir),
            ("/work/proj", Entry::Dir),
            ("/work/proj/h", Entry::Dir),
            ("/work/proj/~", Entry::Dir),
            ("/work/proj/~bob", Entry::Dir),
            ("/home", Entry::Dir),
            ("/home/u", Entry::Dir),
            ("/home/link", Entry::Link("/work/proj/h")),
        ])
    }

    fn posix_home(text: &str) -> Lexical {
        Lexical::parse(PathStyle::Posix, text).expect("home text parses")
    }

    fn at_home(fake: &Fake, home: &str, text: &str) -> Result<WorkPath, WorkFolderError> {
        resolve_homed(fake, &posix_roots(), Some(&posix_home(home)), text)
    }

    #[test]
    fn a_tilde_path_is_placed_under_the_home_folder_and_judged_like_any_absolute_path() {
        let fake = tilde_volume();
        for (text, resolved) in [
            ("~/x", "/home/u/x"),
            ("~", "/home/u"),
            ("~/", "/home/u"),
            ("~//etc/passwd", "/home/u/etc/passwd"),
            ("~/../..", "/"),
        ] {
            assert_eq!(
                at_home(&fake, "/home/u", text),
                Err(WorkFolderError::Outside {
                    requested: text.to_owned(),
                    resolved: resolved.to_owned(),
                    roots: vec!["/work/proj".to_owned()],
                }),
                "{text:?} with a home outside the work folder is outside_work_folder, and means the home folder's {resolved}"
            );
        }
        let inside = at_home(&fake, "/work/proj/h", "~/a/b.txt").expect("a home inside the root");
        assert_eq!(
            (inside.requested(), inside.shown(), inside.below().join("/")),
            ("~/a/b.txt", "h/a/b.txt", "h/a/b.txt".to_owned()),
            "placed below the home folder, shown relative to the root, with the words the call wrote kept"
        );
        assert_eq!(
            at_home(&fake, "/work/proj/h", "~")
                .expect("home itself")
                .shown(),
            "h",
            "`~` is the home folder"
        );
        assert!(
            at_home(&fake, "/work/proj/h", "~/..")
                .expect("the parent of home is the root")
                .is_root(),
            "a `..` leaves the home folder like any other"
        );
        assert!(
            matches!(
                at_home(&fake, "/work/proj/h", "~/../.."),
                Err(WorkFolderError::Outside { .. })
            ),
            "and leaves the root the same way"
        );
        let equal = at_home(&fake, "/work/proj", "~/x").expect("home is the work folder");
        assert_eq!(equal.shown(), "x", "a home that is the root: below it");
        assert!(
            at_home(&fake, "/work/proj", "~")
                .expect("the root")
                .is_root(),
            "and `~` is the root"
        );
        assert_eq!(
            at_home(&fake, "/home/link", "~/n.txt")
                .expect("a home that is a link is the place it leads to")
                .shown(),
            "h/n.txt",
            "its links are followed like every path's"
        );
    }

    #[test]
    fn a_tilde_with_a_name_or_with_no_home_is_refused_by_name_and_a_dot_slash_tilde_is_a_name() {
        let fake = tilde_volume();
        for (home, text, want) in [
            (
                Some("/work/proj"),
                "~bob/x",
                WorkFolderError::OtherHome {
                    requested: "~bob/x".to_owned(),
                },
            ),
            (
                None,
                "~bob",
                WorkFolderError::OtherHome {
                    requested: "~bob".to_owned(),
                },
            ),
            (
                None,
                "~/x",
                WorkFolderError::NoHome {
                    requested: "~/x".to_owned(),
                },
            ),
            (
                None,
                "~",
                WorkFolderError::NoHome {
                    requested: "~".to_owned(),
                },
            ),
        ] {
            let home = home.map(posix_home);
            assert_eq!(
                resolve_homed(&fake, &posix_roots(), home.as_ref(), text),
                Err(want.clone()),
                "{text:?} with home {home:?}"
            );
        }
        assert_eq!(
            resolve_homed(&fake, &[], None, "~/x"),
            Err(WorkFolderError::NotGranted),
            "with nothing granted that is what is said first"
        );
        for (text, below, shown) in [
            ("./~/x", "~/x", "./~/x"),
            ("./~", "~", "./~"),
            ("./~bob/y", "~bob/y", "./~bob/y"),
            ("h/~/z", "h/~/z", "h/~/z"),
        ] {
            let placed = at_home(&fake, "/home/u", text).expect("a name in the work folder");
            assert_eq!(
                (placed.below().join("/"), placed.shown()),
                (below.to_owned(), shown),
                "{text:?} is the folder named `~`, and is shown so that sent back it is that folder"
            );
            let back = at_home(&fake, "/home/u", placed.shown()).expect("shown reads back");
            assert_eq!(
                back.as_path(),
                placed.as_path(),
                "what is shown for {text:?} leads to the place it was shown for"
            );
        }
    }

    #[test]
    fn a_windows_tilde_path_reads_both_separators_and_never_lets_the_rest_leave_the_home_folder() {
        let roots = vec![root_of(
            "C:\\Work\\proj",
            PathStyle::Windows,
            CaseRule::Insensitive,
        )];
        let fake = Fake::insensitive(&[
            ("C:\\", Entry::Dir),
            ("C:\\Work", Entry::Dir),
            ("C:\\Work\\proj", Entry::Dir),
            ("C:\\Work\\proj\\h", Entry::Dir),
            ("C:\\Users", Entry::Dir),
            ("C:\\Users\\u", Entry::Dir),
        ]);
        let home = |text| Lexical::parse(PathStyle::Windows, text).expect("parses");
        let outside = home("C:\\Users\\u");
        for text in ["~\\x", "~/x"] {
            assert_eq!(
                resolve_homed(&fake, &roots, Some(&outside), text),
                Err(WorkFolderError::Outside {
                    requested: text.to_owned(),
                    resolved: "C:\\Users\\u\\x".to_owned(),
                    roots: vec!["C:\\Work\\proj".to_owned()],
                }),
                "{text:?}"
            );
        }
        let inside = home("c:\\work\\PROJ\\h");
        assert_eq!(
            resolve_homed(&fake, &roots, Some(&inside), "~\\a.txt")
                .expect("a home inside the root")
                .shown(),
            "h/a.txt",
            "placed below it, compared without case"
        );
        assert_eq!(
            resolve_homed(&fake, &roots, Some(&outside), "~/C:/Windows/x"),
            Err(WorkFolderError::BadPath {
                requested: "~/C:/Windows/x".to_owned(),
                fault: PathFault::AlternateStream,
            }),
            "a drive written after `~` is a name below the home folder, and that name is refused"
        );
        assert_eq!(
            resolve_homed(&fake, &roots, Some(&outside), "~bob\\x"),
            Err(WorkFolderError::OtherHome {
                requested: "~bob\\x".to_owned()
            }),
            "`~name` is not expanded on this grammar either"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_home_that_is_not_an_absolute_path_is_no_home() {
        let home = |text: &str| WorkFolder::none().with_home(text).home;
        assert_eq!(
            home("/home/u").map(|home| home.render()),
            Some("/home/u".to_owned()),
            "an absolute path is a home"
        );
        for text in ["", "u", "./u", "~", "~/u"] {
            assert_eq!(home(text), None, "{text:?} is no home");
        }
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
