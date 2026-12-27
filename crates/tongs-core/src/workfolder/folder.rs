use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::beneath::{Dir, Opened};
use super::error::{RootFault, WorkFolderError};
use super::lexical::{CaseRule, Lexical, PathFault, PathStyle, Tilde, tilde};
use super::walk::{Kind, Probe, ProbeError, WalkError, walk};
use crate::entry::{Added, FolderPath};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    ReadWrite,
    ReadOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkPath {
    requested: String,
    resolved: Lexical,
    path: PathBuf,
    root: usize,
    below: Vec<String>,
    shown: String,
    root_path: String,
    case: CaseRule,
    access: Access,
    outside: bool,
    temp: Option<Temp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Temp {
    Session,
    Shared,
}

impl WorkPath {
    #[must_use]
    pub const fn is_outside(&self) -> bool {
        self.outside
    }

    #[must_use]
    pub const fn is_shared_temp(&self) -> bool {
        matches!(self.temp, Some(Temp::Shared))
    }

    #[must_use]
    pub const fn is_temp(&self) -> bool {
        self.temp.is_some()
    }

    #[must_use]
    pub fn is_writable(&self) -> bool {
        self.access == Access::ReadWrite
    }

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

    #[must_use]
    pub fn as_path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn requested(&self) -> &str {
        &self.requested
    }

    #[must_use]
    pub fn shown(&self) -> &str {
        &self.shown
    }

    #[must_use]
    pub fn root_path(&self) -> &str {
        &self.root_path
    }

    #[must_use]
    pub const fn root_index(&self) -> usize {
        self.root
    }

    #[must_use]
    pub fn is_root(&self) -> bool {
        self.below.is_empty()
    }

    #[must_use]
    pub fn below(&self) -> &[String] {
        &self.below
    }

    pub(crate) fn names(&self) -> Vec<&str> {
        self.below.iter().map(String::as_str).collect()
    }

    pub(crate) fn split(&self) -> Option<(Vec<&str>, &str)> {
        let (last, above) = self.below.split_last()?;
        Some((above.iter().map(String::as_str).collect(), last.as_str()))
    }

    pub(crate) fn root_dir(&self) -> io::Result<Dir> {
        Dir::root(&self.root_path)
    }

    pub(crate) fn open_dir(&self) -> io::Result<Dir> {
        self.root_dir()?.dir(&self.names())
    }

    pub fn open_file(&self) -> io::Result<Opened> {
        self.root_dir()?.open(&self.names())
    }

    #[must_use]
    pub fn file_name(&self) -> Option<&str> {
        self.below.last().map(String::as_str)
    }

    #[must_use]
    pub fn has_name(&self, wanted: &str) -> bool {
        self.below
            .iter()
            .any(|name| self.resolved.style().names(name, wanted, self.case))
    }

    #[must_use]
    pub fn is_at_or_under(&self, other: &Self) -> bool {
        self.resolved.is_within(&other.resolved, self.case)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Root {
    canonical: Lexical,
    case: CaseRule,
    access: Access,
    folder: FolderPath,
}

impl Root {
    fn new(canonical: Lexical, case: CaseRule, access: Access) -> Result<Self, RootFault> {
        let folder = FolderPath::new(canonical.render()).map_err(|_| RootFault::Unrecordable)?;
        Ok(Self {
            canonical,
            case,
            access,
            folder,
        })
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.canonical.is_within(&other.canonical, other.case)
            || other.canonical.is_within(&self.canonical, self.case)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantOutcome {
    AlreadyCovered,
    Granted { folder: WorkFolder, added: Added },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkFolder {
    roots: Vec<Root>,
    ephemeral: Option<Box<Root>>,
    shared_temp: Option<Box<Root>>,
    logs: Option<PathBuf>,
    home: Option<Lexical>,
    outside_reads: OutsideReads,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutsideReads {
    #[default]
    Refused,
    Judged,
}

impl WorkFolder {
    #[must_use]
    pub const fn none() -> Self {
        Self {
            roots: Vec::new(),
            ephemeral: None,
            shared_temp: None,
            logs: None,
            home: None,
            outside_reads: OutsideReads::Refused,
        }
    }

    #[must_use]
    pub fn with_home(self, home: &str) -> Self {
        let home = Lexical::parse(PathStyle::HOST, home)
            .ok()
            .filter(Lexical::is_absolute);
        Self { home, ..self }
    }

    pub fn new<I, P>(roots: I) -> Result<Self, WorkFolderError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        Self::granting(roots.into_iter().map(|root| (root, Access::ReadWrite)))
    }

    pub fn granting<I, P>(roots: I) -> Result<Self, WorkFolderError>
    where
        I: IntoIterator<Item = (P, Access)>,
        P: AsRef<Path>,
    {
        let mut granted: Vec<Root> = Vec::new();
        for (given, access) in roots {
            let root = grant_here(given.as_ref(), access)?;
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
            shared_temp: None,
            logs: None,
            home: None,
            outside_reads: OutsideReads::Refused,
        })
    }

    pub fn grant_read_only(&self, dir: &Path) -> Result<GrantOutcome, WorkFolderError> {
        let root = grant_here(dir, Access::ReadOnly)?;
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
                shared_temp: self.shared_temp.clone(),
                logs: self.logs.clone(),
                home: self.home.clone(),
                outside_reads: self.outside_reads,
            },
            added,
        })
    }

    #[must_use]
    pub fn with_session_temp(self, dir: &Path) -> Self {
        if self.roots.is_empty() {
            return self;
        }
        // WHY: the sandbox temp folder may not exist in unit tests with synthetic paths, or may already lie under
        // or overlap an existing root; leave `self` unchanged rather than failing context construction.
        let Ok(root) = grant_here(dir, Access::ReadWrite) else {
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

    #[must_use]
    pub fn with_shared_temp(self, dir: &Path) -> Self {
        Self {
            shared_temp: grant_here(dir, Access::ReadWrite).ok().map(Box::new),
            ..self
        }
    }

    #[must_use]
    pub fn with_logs(self, dir: PathBuf) -> Self {
        Self {
            logs: Some(dir),
            ..self
        }
    }

    #[must_use]
    pub fn logs(&self) -> Option<&Path> {
        self.logs.as_deref()
    }

    #[must_use]
    pub fn writable_roots(&self) -> Vec<String> {
        self.roots
            .iter()
            .filter(|root| root.access == Access::ReadWrite)
            .map(|root| root.folder.as_str().to_owned())
            .collect()
    }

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

    #[must_use]
    pub fn roots(&self) -> Vec<String> {
        self.roots
            .iter()
            .map(|root| root.folder.as_str().to_owned())
            .collect()
    }

    #[must_use]
    pub fn start(&self) -> Option<&FolderPath> {
        self.roots.first().map(|root| &root.folder)
    }

    pub fn resolve(&self, requested: &str) -> Result<WorkPath, WorkFolderError> {
        resolve_with_ephemeral(
            &StdProbe,
            &self.roots,
            Beside {
                temp: self.ephemeral.as_deref(),
                logs: self.logs.as_deref(),
            },
            self.home.as_ref(),
            requested,
        )
    }

    #[must_use]
    pub fn with_outside_reads(self, outside_reads: OutsideReads) -> Self {
        Self {
            outside_reads,
            ..self
        }
    }

    pub fn resolve_for_read(&self, requested: &str) -> Result<WorkPath, WorkFolderError> {
        let error = match self.resolve(requested) {
            Err(error) if self.outside_reads == OutsideReads::Judged => error,
            done => return done,
        };
        let WorkFolderError::Outside { resolved, .. } = &error else {
            return Err(error);
        };
        outside_file(&StdProbe, requested, resolved).ok_or(error)
    }

    pub fn resolve_for_write(&self, requested: &str) -> Result<WorkPath, WorkFolderError> {
        let path = match self.resolve(requested) {
            Err(WorkFolderError::Outside {
                requested: asked,
                resolved,
                roots,
                ..
            }) => {
                if let Some(path) = self.in_shared_temp(requested) {
                    return Ok(path);
                }
                let temp = self.ephemeral.as_ref().or(self.shared_temp.as_ref());
                return Err(WorkFolderError::Outside {
                    requested: asked,
                    resolved,
                    roots,
                    temp: temp.map(|root| root.canonical.render()),
                });
            }
            done => done?,
        };
        path.ensure_writable()?;
        Ok(path)
    }

    // WHY: only a write reaches the shared temp folder here; a read there is judged as any read outside is.
    fn in_shared_temp(&self, requested: &str) -> Option<WorkPath> {
        let temp = self.shared_temp.as_deref()?;
        if self.ephemeral.is_some() {
            return None;
        }
        let first = self.roots.first()?;
        let beside = Beside {
            temp: Some(temp),
            logs: None,
        };
        let path = resolve_with_ephemeral(
            &StdProbe,
            std::slice::from_ref(first),
            beside,
            self.home.as_ref(),
            requested,
        )
        .ok()?;
        Some(WorkPath {
            temp: Some(Temp::Shared),
            ..path
        })
    }

    pub fn recheck(&self, planned: &WorkPath) -> Result<WorkPath, WorkFolderError> {
        let now = if planned.outside {
            self.resolve_for_read(&planned.requested)?
        } else if planned.is_shared_temp() {
            self.resolve_for_write(&planned.requested)?
        } else {
            self.resolve(&planned.requested)?
        };
        if now.resolved == planned.resolved
            && now.outside == planned.outside
            && now.temp == planned.temp
        {
            Ok(now)
        } else {
            Err(WorkFolderError::Changed {
                requested: planned.requested.clone(),
            })
        }
    }
}

// WHY: not generic and never inlined, so the generic `granting` a caller builds in its own crate reaches one copy of `grant`.
#[inline(never)]
fn grant_here(given: &Path, access: Access) -> Result<Root, WorkFolderError> {
    grant(&StdProbe, given, access)
}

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

#[derive(Clone, Copy, Default)]
struct Beside<'a> {
    temp: Option<&'a Root>,
    logs: Option<&'a Path>,
}

fn resolve_with_ephemeral<P: Probe>(
    probe: &P,
    roots: &[Root],
    beside: Beside<'_>,
    home: Option<&Lexical>,
    requested: &str,
) -> Result<WorkPath, WorkFolderError> {
    let first = roots.first().ok_or(WorkFolderError::NotGranted)?;
    match tilde(first.canonical.style(), requested) {
        Tilde::Absent => place(probe, roots, beside, requested, requested),
        Tilde::Named => Err(WorkFolderError::OtherHome {
            requested: requested.to_owned(),
        }),
        Tilde::Home { below } => {
            let home = home.ok_or_else(|| WorkFolderError::NoHome {
                requested: requested.to_owned(),
            })?;
            place(probe, roots, beside, requested, &under_home(home, below))
        }
    }
}

fn under_home(home: &Lexical, below: &str) -> String {
    let separator = match home.style() {
        PathStyle::Posix => '/',
        PathStyle::Windows => '\\',
    };
    format!("{}{separator}{below}", home.render())
}

fn place<P: Probe>(
    probe: &P,
    roots: &[Root],
    beside: Beside<'_>,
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
    let logs;
    let (root, held, temp, beside_roots) = if let Some((idx, held)) = roots
        .iter()
        .enumerate()
        .find(|(_, held)| resolved.is_within(&held.canonical, held.case))
    {
        (idx, held, None, false)
    } else if let Some(temp) = beside
        .temp
        .filter(|held| resolved.is_within(&held.canonical, held.case))
    {
        (roots.len(), temp, Some(Temp::Session), true)
    } else if let Some(found) = beside
        .logs
        .and_then(|dir| logs_root(probe, dir))
        .filter(|held| resolved.is_within(&held.canonical, held.case))
        .filter(|_| {
            matches!(
                probe.kind(&absolute),
                Ok(Kind::Dir | Kind::File | Kind::Missing)
            )
        })
    {
        logs = found;
        (roots.len().saturating_add(1), &logs, None, true)
    } else {
        return Err(WorkFolderError::Outside {
            requested: requested.to_owned(),
            resolved: resolved.render(),
            roots: roots.iter().map(|held| held.canonical.render()).collect(),
            temp: None,
        });
    };
    let below = resolved.below(&held.canonical);
    let shown = if !beside_roots && roots.len() == 1 {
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
        outside: false,
        temp,
    })
}

// WHY: the file tools run inside tongs, so a path here names what tongs itself holds open, which a command cannot reach.
const OWN_PROCESS: [&str; 2] = ["proc", "dev"];

fn outside_file<P: Probe>(probe: &P, requested: &str, resolved: &str) -> Option<WorkPath> {
    let resolved = Lexical::parse(PathStyle::HOST, resolved).ok()?;
    if !matches!(probe.kind(&resolved), Ok(Kind::File)) {
        return None;
    }
    let top = resolved.with_parts(Vec::new());
    let below = resolved.below(&top);
    if below
        .first()
        .is_some_and(|first| OWN_PROCESS.contains(&first.as_str()))
    {
        return None;
    }
    let shown = resolved.render();
    Some(WorkPath {
        requested: requested.to_owned(),
        path: PathBuf::from(&shown),
        root: usize::MAX,
        below,
        shown,
        root_path: top.render(),
        case: detect_case(&resolved),
        access: Access::ReadOnly,
        outside: true,
        temp: None,
        resolved,
    })
}

fn logs_root<P: Probe>(probe: &P, dir: &Path) -> Option<Root> {
    let base = dir.parent()?.parent()?;
    let below = dir.strip_prefix(base).ok()?;
    let lexical = Lexical::parse(PathStyle::HOST, dir.to_str()?).ok()?;
    // WHY: a logs folder not made yet holds nothing to read, so a path there is outside like any other.
    if !matches!(probe.kind(&lexical), Ok(Kind::Dir)) {
        return None;
    }
    let logs = grant(probe, dir, Access::ReadOnly).ok()?;
    let held = grant(probe, base, Access::ReadOnly).ok()?;
    let real = Path::new(&held.canonical.render()).join(below);
    (Path::new(&logs.canonical.render()) == real).then_some(logs)
}

fn relative_shown(below: &[String]) -> String {
    let joined = below.join("/");
    match below.first() {
        None => ".".to_owned(),
        Some(first) if first.starts_with('~') => format!("./{joined}"),
        Some(_) => joined,
    }
}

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
        resolve_with_ephemeral(probe, roots, Beside::default(), home, requested)
    }

    fn resolve_in<P: Probe>(
        probe: &P,
        roots: &[Root],
        requested: &str,
    ) -> Result<WorkPath, WorkFolderError> {
        place(probe, roots, Beside::default(), requested, requested)
    }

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

    #[cfg(unix)]
    #[test]
    fn the_case_rule_of_a_real_root_is_what_the_volume_says() {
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
                    temp: None,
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
                    temp: None,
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

    fn written_and_read(folder: &FolderPath) -> FolderPath {
        let text = serde_json::to_string(folder).expect("a folder path serializes");
        serde_json::from_str(&text).expect("what was written reads back")
    }

    #[test]
    fn every_absolute_path_either_grammar_reads_renders_as_a_folder_path_that_reads_back() {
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
        assert_eq!(
            absolute, 82,
            "the table reaches both grammars' absolute forms, not a handful"
        );
    }

    #[test]
    fn a_root_whose_rendered_text_would_not_read_back_is_refused_by_name() {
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

    #[cfg(unix)]
    struct Logged {
        _scratch: Scratch,
        work: WorkFolder,
        session: PathBuf,
    }

    #[cfg(unix)]
    fn logged(name: &str) -> Logged {
        let scratch = Scratch::new(name);
        let base = fs::canonicalize(&scratch.0).expect("resolve the scratch directory");
        let (project, session) = (base.join("project"), base.join("state/sessions/one"));
        fs::create_dir_all(&project).expect("the work folder");
        fs::create_dir_all(session.join("logs")).expect("the session's logs folder");
        fs::write(session.join("journal.jsonl"), "{}\n").expect("a journal beside the logs");
        fs::write(session.join("logs/shell-1.log"), "all of it\n").expect("a log");
        let work = WorkFolder::new([&project])
            .expect("grant the work folder")
            .with_logs(session.join("logs"));
        Logged {
            _scratch: scratch,
            work,
            session,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_in_the_session_logs_folder_resolves_read_only_and_is_shown_whole() {
        let logged = logged("tongs-logs-read");
        let log = logged.session.join("logs/shell-1.log");
        let path = logged
            .work
            .resolve(log.to_str().expect("utf-8"))
            .expect("a log of the session is readable");
        assert_eq!(
            path.shown(),
            log.to_str().expect("utf-8"),
            "a log is shown by its whole path, which the tools take back"
        );
        assert!(
            matches!(
                path.ensure_writable(),
                Err(WorkFolderError::ReadOnly { .. })
            ),
            "a log is never writable through a tool: {path:?}"
        );
        let folder = logged
            .work
            .resolve(logged.session.join("logs").to_str().expect("utf-8"))
            .expect("the logs folder itself can be listed");
        assert!(folder.is_root(), "the logs folder is the place's root");
    }

    #[cfg(unix)]
    #[test]
    fn the_rest_of_the_state_folder_stays_outside_beside_the_logs() {
        let logged = logged("tongs-logs-beside");
        std::os::unix::fs::symlink(
            logged.session.join("journal.jsonl"),
            logged.session.join("logs/journal-link"),
        )
        .expect("a link out of the logs folder");
        assert!(
            logged
                .work
                .resolve(
                    logged
                        .session
                        .join("logs/shell-1.log")
                        .to_str()
                        .expect("utf-8")
                )
                .is_ok(),
            "the log itself is readable, beside the paths that are not"
        );
        for refused in [
            logged.session.join("journal.jsonl"),
            logged.session.join("logs/../journal.jsonl"),
            logged.session.join("logs/journal-link"),
            logged.session.clone(),
        ] {
            let text = refused.to_str().expect("utf-8");
            assert!(
                matches!(
                    logged.work.resolve(text),
                    Err(WorkFolderError::Outside { .. })
                ),
                "{text} is not in the logs folder and stays outside"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_logs_folder_or_session_folder_that_is_a_link_grants_nothing() {
        let logged = logged("tongs-logs-linked");
        let sessions = logged
            .session
            .parent()
            .expect("the sessions folder")
            .to_path_buf();
        let two = sessions.join("two");
        fs::create_dir_all(&two).expect("another session");
        fs::write(two.join("secret"), "not this session's\n").expect("its file");
        let log = logged.session.join("logs/shell-1.log");
        assert!(
            logged.work.resolve(log.to_str().expect("utf-8")).is_ok(),
            "a real logs folder is readable"
        );
        fs::remove_dir_all(logged.session.join("logs")).expect("the real folder goes");
        std::os::unix::fs::symlink("../two", logged.session.join("logs"))
            .expect("a link in its place");
        for refused in [logged.session.join("logs/secret"), two.join("secret")] {
            let text = refused.to_str().expect("utf-8");
            assert!(
                matches!(
                    logged.work.resolve(text),
                    Err(WorkFolderError::Outside { .. })
                ),
                "{text}: a logs folder that is a link grants nothing"
            );
        }
        let moved = sessions.join("one-moved");
        fs::rename(&logged.session, &moved).expect("the session folder moves");
        fs::remove_file(moved.join("logs")).expect("the link goes");
        fs::create_dir(moved.join("logs")).expect("a real logs folder");
        fs::write(moved.join("logs/shell-1.log"), "x\n").expect("a log");
        std::os::unix::fs::symlink(&moved, &logged.session).expect("a link for the session folder");
        assert!(
            matches!(
                logged.work.resolve(log.to_str().expect("utf-8")),
                Err(WorkFolderError::Outside { .. })
            ),
            "a session folder that is a link grants nothing either"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_in_the_logs_folder_that_is_a_link_is_refused_even_to_a_log_beside_it() {
        let logged = logged("tongs-logs-file-link");
        let (log, alias) = (
            logged.session.join("logs/shell-1.log"),
            logged.session.join("logs/shell-2.log"),
        );
        std::os::unix::fs::symlink(&log, &alias).expect("a link among the logs");
        assert!(
            logged.work.resolve(log.to_str().expect("utf-8")).is_ok(),
            "the log it points to is readable"
        );
        assert!(
            matches!(
                logged.work.resolve(alias.to_str().expect("utf-8")),
                Err(WorkFolderError::Outside { .. })
            ),
            "a log that is a link is not followed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_logs_folder_not_made_yet_grants_nothing_and_a_later_one_is_seen() {
        let logged = logged("tongs-logs-later");
        let logs = logged.session.join("logs");
        fs::remove_dir_all(&logs).expect("no logs folder yet");
        let log = logs.join("shell-1.log");
        assert!(
            matches!(
                logged.work.resolve(log.to_str().expect("utf-8")),
                Err(WorkFolderError::Outside { .. })
            ),
            "no folder, nothing to read"
        );
        fs::create_dir(&logs).expect("the folder is made later");
        fs::write(&log, "late\n").expect("a log");
        assert!(
            logged.work.resolve(log.to_str().expect("utf-8")).is_ok(),
            "the same work folder sees a logs folder made after it"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_grant_keeps_the_logs_place() {
        let logged = logged("tongs-logs-grant");
        let added = logged.session.join("../../../added");
        fs::create_dir_all(&added).expect("a folder to add");
        let GrantOutcome::Granted { folder, .. } = logged
            .work
            .grant_read_only(&fs::canonicalize(&added).expect("resolve it"))
            .expect("the grant")
        else {
            panic!("the added folder was not covered before");
        };
        assert_eq!(
            folder.logs(),
            logged.work.logs(),
            "a grant keeps the session's logs place"
        );
        assert!(
            !folder.roots().iter().any(|root| root.ends_with("/logs")),
            "the logs place is never a root: {:?}",
            folder.roots()
        );
    }
}
