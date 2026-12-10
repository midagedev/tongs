//! The granted roots, the resolver that places a path under one of them, and the proof it was placed: `WorkPath`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::error::{RootFault, WorkFolderError};
use super::lexical::{CaseRule, Lexical, PathFault, PathStyle};
use super::walk::{Kind, Probe, ProbeError, WalkError, walk};
use crate::entry::FolderPath;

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
}

impl WorkPath {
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

    /// The last name, or `None` for a root.
    #[must_use]
    pub fn file_name(&self) -> Option<&str> {
        self.below.last().map(String::as_str)
    }
}

/// One granted root, resolved when the folder was made.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Root {
    canonical: Lexical,
    case: CaseRule,
}

/// The folders a session may touch, each resolved once: symlinks followed, so a root that is itself a link is the
/// place it leads to. A limit, not a sandbox (design §7.4): it binds the file tools' paths, no process a command
/// starts, and a change between a check and its use can slip through.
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

    /// Grants `roots`, each an existing directory named by an absolute path. The first is where a relative path and
    /// a command start.
    ///
    /// # Errors
    ///
    /// [`WorkFolderError::BadRoot`] for a root that is relative, not UTF-8, missing, not a directory or unreadable.
    pub fn new<I, P>(roots: I) -> Result<Self, WorkFolderError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut granted: Vec<Root> = Vec::new();
        for given in roots {
            let root = grant(&StdProbe, given.as_ref())?;
            if !granted.contains(&root) {
                granted.push(root);
            }
        }
        Ok(Self { roots: granted })
    }

    /// The granted roots as text, in the order granted.
    #[must_use]
    pub fn roots(&self) -> Vec<String> {
        self.roots
            .iter()
            .map(|root| root.canonical.render())
            .collect()
    }

    /// The folder a session made with this work folder is started in: the first granted root, where a relative path
    /// and a command start; `None` when no root is granted. It is what a journal's first header records
    /// ([`crate::entry::Folder`]).
    #[must_use]
    pub fn start(&self) -> Option<FolderPath> {
        self.roots
            .first()
            .map(|root| FolderPath::granted(root.canonical.render()))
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
fn grant<P: Probe>(probe: &P, given: &Path) -> Result<Root, WorkFolderError> {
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
    Ok(Root { canonical, case })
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

    fn root_of(text: &str, style: PathStyle, case: CaseRule) -> Root {
        Root {
            canonical: Lexical::parse(style, text).expect("root text parses"),
            case,
        }
    }

    fn posix_roots() -> Vec<Root> {
        vec![root_of("/work/proj", PathStyle::Posix, CaseRule::Sensitive)]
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
        let root = std::env::temp_dir().join(format!("tongs-case-probe-{}", std::process::id()));
        fs::create_dir_all(&root).expect("create the probe directory");
        let real = fs::canonicalize(&root).expect("resolve it");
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
        fs::remove_dir(&root).expect("remove the probe directory");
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
}
