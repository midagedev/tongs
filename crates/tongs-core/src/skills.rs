//! Agent Skills discovery, validation and system-prompt formatting (tongs 0.1.1).
//!
//! A skill is a directory `<root>/<name>/` containing `SKILL.md` with YAML front matter carrying
//! `name` (matching the directory name: 1 to 64 lowercase ASCII letters, digits and `-`) and
//! `description` (one paragraph), followed by a Markdown body and optional companion files.
//!
//! Discovery scans roots in precedence order: first found wins on a name clash, and later copies
//! are recorded as [`ShadowedSkill`]. Malformed skills are never silently dropped and never crash
//! startup: each is recorded as [`SkippedSkill`]. At most [`MAX_LISTED_SKILLS`] skills are listed
//! in the system prompt, sorted by name; any beyond the limit are recorded as [`UnlistedSkill`].
//!
//! This module reads no environment variables (R18): the host resolves platform paths and passes
//! the ordered list of [`SkillRoot`]s into [`SkillCatalog::discover`].

pub(crate) mod frontmatter;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use thiserror::Error;

use self::frontmatter::normalize_paragraph;

/// The skill file inside each skill folder.
pub const SKILL_FILE: &str = "SKILL.md";

/// Maximum length of a skill name, in ASCII bytes.
pub const NAME_MAX_LEN: usize = 64;

/// Maximum number of skills listed in the system prompt block.
// PIN(2026-12-13): design value from the skills specification: bounds the prompt prefix size even
// when a user accumulates many skills; overflow skills are named in `/skills` as not listed.
pub const MAX_LISTED_SKILLS: usize = 64;

/// Maximum characters of a skill description in the system prompt block (including `…` when cut).
// PIN(2026-12-13): design value from the skills specification: keeps each listed skill to one
// concise bullet line in the system prefix.
pub const DESCRIPTION_MAX_CHARS: usize = 240;

/// Maximum byte size of a `SKILL.md` file tongs reads.
// PIN(2026-12-13): design value: 256 KiB covers any real skill instruction file while preventing
// unbounded reads during startup discovery or `skill` tool execution.
pub const SKILL_FILE_LIMIT: u64 = 256 * 1024;

/// The instruction line at the end of the `# Skills` system prompt block.
const SKILLS_TAIL: &str = "Before doing a task that matches a skill's description, call the `skill` tool with that skill's name to load its instructions.";

/// A validated skill name: 1 to 64 lowercase ASCII letters, digits and `-`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkillName(String);

impl SkillName {
    /// Checks and wraps `text` as a skill name.
    ///
    /// # Errors
    ///
    /// [`SkillNameError`] when `text` is empty, longer than [`NAME_MAX_LEN`], or holds any byte
    /// outside `a-z`, `0-9` and `-`.
    pub fn new(text: impl Into<String>) -> Result<Self, SkillNameError> {
        let text = text.into();
        if text.is_empty() || text.len() > NAME_MAX_LEN {
            return Err(SkillNameError { name: text });
        }
        if !text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(SkillNameError { name: text });
        }
        Ok(Self(text))
    }

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SkillName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A skill name outside the `[a-z0-9-]` (1..=64) rule.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error(
    "bad_skill_name: {name:?} is not a valid skill name (use 1 to 64 lowercase letters, digits and `-`)"
)]
pub struct SkillNameError {
    /// The rejected text.
    pub name: String,
}

/// Whether a skill came from the current project or the user's own config/home folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillOrigin {
    /// From the work folder (`.tongs/skills`, `.agents/skills`, `.claude/skills`).
    Project,
    /// From the user's folders (`$XDG_CONFIG_HOME/tongs/skills`, `~/.agents/skills`, `~/.claude/skills`).
    User,
}

impl SkillOrigin {
    /// Short label for counts and listings.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "yours",
        }
    }
}

/// One directory to scan for `<name>/SKILL.md` folders, in discovery order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRoot {
    /// Whether skills under this root belong to the project or the user.
    pub origin: SkillOrigin,
    /// Human-readable place shown in `/skills` (for example `.tongs/skills` or `~/.agents/skills`).
    pub label: String,
    /// The directory path on disk.
    pub path: PathBuf,
    /// For [`SkillOrigin::Project`] roots, the work folder that resolved skill directories must
    /// stay inside so a symlink in a repository cannot gain unasked read-only access outside the
    /// work folder. `None` falls back to the canonical root directory for project roots and places
    /// no boundary on [`SkillOrigin::User`] roots (which keep following symlinks).
    pub boundary: Option<PathBuf>,
}

/// One valid, loaded skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    /// Validated skill name (matches its folder name).
    pub name: SkillName,
    /// One-paragraph description from front matter.
    pub description: String,
    /// Canonical path to the skill directory on disk.
    pub dir: PathBuf,
    /// Whether the skill came from the project or the user.
    pub origin: SkillOrigin,
    /// Human-readable location label from the [`SkillRoot`] that found it.
    pub source: String,
}

/// Broad category of why a skill entry was skipped, so hosts choose remediation advice by type rather than matching
/// free-form reason text (R40).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkippedSkillKind {
    /// Entry is a symlink whose target no longer exists (no `SKILL.md` to fix; remove or repair the link).
    BrokenSymlink,
    /// Root or folder could not be read, escaped the project boundary, or had an invalid/missing `SKILL.md`.
    Invalid,
}

/// A malformed skill folder that discovery skipped and reports once at startup and in `/skills`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedSkill {
    /// The folder name under the skill root.
    pub name: String,
    /// The path to the folder or `SKILL.md` that failed.
    pub path: PathBuf,
    /// Human-readable location label from the [`SkillRoot`].
    pub source: String,
    /// Structured skip category for host remediation wording.
    pub kind: SkippedSkillKind,
    /// Why it was skipped.
    pub reason: String,
}

/// A valid skill shadowed by an earlier root in discovery order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowedSkill {
    /// The skill's name.
    pub name: SkillName,
    /// Human-readable location label of the shadowed copy.
    pub source: String,
    /// Human-readable location label of the winning copy.
    pub by: String,
}

/// A valid skill not listed in the system prompt because more than [`MAX_LISTED_SKILLS`] skills
/// were found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnlistedSkill {
    /// The skill's name.
    pub name: SkillName,
    /// One-paragraph description.
    pub description: String,
    /// Human-readable location label.
    pub source: String,
}

/// Everything skill discovery found across all configured roots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillCatalog {
    /// Loaded skills listed in the system prompt, sorted by name, at most [`MAX_LISTED_SKILLS`].
    pub listed: Vec<Skill>,
    /// Valid skills beyond [`MAX_LISTED_SKILLS`], sorted by name, reported in `/skills`.
    pub unlisted: Vec<UnlistedSkill>,
    /// Malformed skill folders skipped during discovery, in deterministic discovery order.
    pub skipped: Vec<SkippedSkill>,
    /// Valid skills shadowed by a higher-precedence root, in discovery order.
    pub shadowed: Vec<ShadowedSkill>,
}

impl SkillCatalog {
    /// Scans `roots` in order and builds a deterministic [`SkillCatalog`].
    ///
    /// First found wins on a name clash; later copies go to [`SkillCatalog::shadowed`].
    /// Duplicate canonical root paths are skipped so the same directory is never scanned twice
    /// (for example when the work folder is `$HOME`).
    /// Blocking filesystem I/O: call before starting the async loop or inside `spawn_blocking`
    /// (R19).
    #[must_use]
    pub fn discover(roots: &[SkillRoot]) -> Self {
        let mut seen_roots: BTreeSet<PathBuf> = BTreeSet::new();
        let mut winning: Vec<Skill> = Vec::new();
        let mut skipped: Vec<SkippedSkill> = Vec::new();
        let mut shadowed: Vec<ShadowedSkill> = Vec::new();

        for root in roots {
            discover_root(
                root,
                &mut seen_roots,
                &mut winning,
                &mut skipped,
                &mut shadowed,
            );
        }

        // Sort listed skills by name and apply the 64-skill cap.
        crate::sort::by(&mut winning, |a, b| a.name.cmp(&b.name));
        let mut unlisted = Vec::new();
        if winning.len() > MAX_LISTED_SKILLS {
            for extra in winning.drain(MAX_LISTED_SKILLS..) {
                unlisted.push(UnlistedSkill {
                    name: extra.name,
                    description: extra.description,
                    source: extra.source,
                });
            }
        }

        Self {
            listed: winning,
            unlisted,
            skipped,
            shadowed,
        }
    }

    /// Whether at least one skill is listed for the model.
    #[must_use]
    pub fn has_listed(&self) -> bool {
        !self.listed.is_empty()
    }

    /// Counts of `(project, user)` skills among the listed skills.
    #[must_use]
    pub fn origin_counts(&self) -> (usize, usize) {
        let mut project = 0;
        let mut user = 0;
        for skill in &self.listed {
            match skill.origin {
                SkillOrigin::Project => project += 1,
                SkillOrigin::User => user += 1,
            }
        }
        (project, user)
    }

    /// Finds a listed skill by exact name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.listed.iter().find(|skill| skill.name.as_str() == name)
    }

    /// The names of all listed skills, in sorted order.
    #[must_use]
    pub fn known_names(&self) -> Vec<String> {
        self.listed
            .iter()
            .map(|skill| skill.name.as_str().to_owned())
            .collect()
    }

    /// Builds the `# Skills` block appended to the end of the system text, or `None` when no
    /// skills are listed (so zero bytes change when no skills exist).
    #[must_use]
    pub fn system_block(&self) -> Option<String> {
        if self.listed.is_empty() {
            return None;
        }
        let mut out = String::from("# Skills\n\n");
        for skill in &self.listed {
            let desc = truncate_description(&skill.description, DESCRIPTION_MAX_CHARS);
            out.push_str("- ");
            out.push_str(skill.name.as_str());
            out.push_str(": ");
            out.push_str(&desc);
            out.push('\n');
        }
        out.push('\n');
        out.push_str(SKILLS_TAIL);
        Some(out)
    }
}

/// Resolves the canonical work-folder boundary for a project root, or returns `Err` when the root
/// itself symlinks outside its boundary. User roots have no boundary (`Ok(None)`).
fn root_boundary(root: &SkillRoot, canonical_root: &Path) -> Result<Option<PathBuf>, String> {
    if root.origin == SkillOrigin::User {
        return Ok(None);
    }
    let boundary = match root.boundary.as_deref() {
        Some(work_root) => fs::canonicalize(work_root)
            .map_err(|error| format!("cannot resolve work folder boundary: {error}"))?,
        None => canonical_root.to_path_buf(),
    };
    if !canonical_root.starts_with(&boundary) {
        return Err("symlink resolves outside the work folder".to_owned());
    }
    Ok(Some(boundary))
}

/// Scans one [`SkillRoot`] into the discovery accumulators.
fn discover_root(
    root: &SkillRoot,
    seen_roots: &mut BTreeSet<PathBuf>,
    winning: &mut Vec<Skill>,
    skipped: &mut Vec<SkippedSkill>,
    shadowed: &mut Vec<ShadowedSkill>,
) {
    let Ok(canonical_root) = fs::canonicalize(&root.path) else {
        // Missing root folder is normal (not every harness directory exists).
        return;
    };
    if !canonical_root.is_dir() || !seen_roots.insert(canonical_root.clone()) {
        return;
    }
    let project_boundary = match root_boundary(root, &canonical_root) {
        Ok(boundary) => boundary,
        Err(reason) => {
            skipped.push(SkippedSkill {
                name: root.label.clone(),
                path: root.path.clone(),
                source: root.label.clone(),
                kind: SkippedSkillKind::Invalid,
                reason,
            });
            return;
        }
    };
    let read = match fs::read_dir(&root.path) {
        Ok(read) => read,
        Err(error) => {
            skipped.push(SkippedSkill {
                name: root.label.clone(),
                path: root.path.clone(),
                source: root.label.clone(),
                kind: SkippedSkillKind::Invalid,
                reason: format!("cannot read skills folder: {error}"),
            });
            return;
        }
    };
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for entry in read {
        let Ok(entry) = entry else {
            continue;
        };
        let folder_name = entry.file_name().to_string_lossy().into_owned();
        if folder_name.starts_with('.') {
            continue;
        }
        entries.push((folder_name, entry.path()));
    }
    // Deterministic order within each root (R23).
    crate::sort::by(&mut entries, |a, b| a.0.cmp(&b.0));

    for (folder_name, entry_path) in entries {
        discover_entry(
            root,
            project_boundary.as_deref(),
            folder_name,
            entry_path,
            winning,
            skipped,
            shadowed,
        );
    }
}

/// Inspects and loads one candidate directory entry inside `root`.
fn discover_entry(
    root: &SkillRoot,
    project_boundary: Option<&Path>,
    folder_name: String,
    entry_path: PathBuf,
    winning: &mut Vec<Skill>,
    skipped: &mut Vec<SkippedSkill>,
    shadowed: &mut Vec<ShadowedSkill>,
) {
    let meta = match fs::symlink_metadata(&entry_path) {
        Ok(meta) => meta,
        Err(error) => {
            skipped.push(SkippedSkill {
                name: folder_name,
                path: entry_path,
                source: root.label.clone(),
                kind: SkippedSkillKind::Invalid,
                reason: format!("cannot inspect entry: {error}"),
            });
            return;
        }
    };
    if meta.is_file() {
        return;
    }
    let canonical_dir = match fs::canonicalize(&entry_path) {
        Ok(dir) if dir.is_dir() => dir,
        Ok(_) => return,
        Err(error) => {
            // A symlink whose target is gone has no `SKILL.md` to fix: the entry is tagged as `BrokenSymlink`, so the
            // host's row says to remove or mend the link, not to mend a file that was never the trouble.
            let (kind, reason) =
                if meta.file_type().is_symlink() && error.kind() == std::io::ErrorKind::NotFound {
                    (SkippedSkillKind::BrokenSymlink, "broken symlink".to_owned())
                } else {
                    (
                        SkippedSkillKind::Invalid,
                        format!("unreadable skill folder: {error}"),
                    )
                };
            skipped.push(SkippedSkill {
                name: folder_name,
                path: entry_path,
                source: root.label.clone(),
                kind,
                reason,
            });
            return;
        }
    };
    if let Some(boundary) = project_boundary
        && !canonical_dir.starts_with(boundary)
    {
        skipped.push(SkippedSkill {
            name: folder_name,
            path: entry_path,
            source: root.label.clone(),
            kind: SkippedSkillKind::Invalid,
            reason: "symlink resolves outside the work folder".to_owned(),
        });
        return;
    }
    match load_skill(&folder_name, &canonical_dir, root) {
        Ok(skill) => {
            if let Some(winner) = winning.iter().find(|held| held.name == skill.name) {
                shadowed.push(ShadowedSkill {
                    name: skill.name,
                    source: skill.source,
                    by: winner.source.clone(),
                });
            } else {
                winning.push(skill);
            }
        }
        Err(reason) => {
            skipped.push(SkippedSkill {
                name: folder_name,
                path: entry_path.join(SKILL_FILE),
                source: root.label.clone(),
                kind: SkippedSkillKind::Invalid,
                reason,
            });
        }
    }
}

/// Reads and validates `<canonical_dir>/SKILL.md` for `folder_name`.
fn load_skill(folder_name: &str, canonical_dir: &Path, root: &SkillRoot) -> Result<Skill, String> {
    let valid_folder = SkillName::new(folder_name).map_err(|_| {
        format!(
            "folder name `{folder_name}` is invalid (use 1 to {NAME_MAX_LEN} lowercase letters, digits and `-`)"
        )
    })?;
    let skill_path = canonical_dir.join(SKILL_FILE);
    let text = read_skill_file(&skill_path)?;
    let parsed = frontmatter::parse(&text).map_err(|err| err.to_string())?;
    let parsed_name = SkillName::new(parsed.name.clone()).map_err(|_| {
        format!(
            "front matter `name` `{}` is invalid (use 1 to {NAME_MAX_LEN} lowercase letters, digits and `-`)",
            parsed.name
        )
    })?;
    if parsed_name != valid_folder {
        return Err(format!(
            "front matter `name` `{}` does not match folder name `{}`",
            parsed_name.as_str(),
            valid_folder.as_str()
        ));
    }
    Ok(Skill {
        name: parsed_name,
        description: parsed.description,
        dir: canonical_dir.to_path_buf(),
        origin: root.origin,
        source: root.label.clone(),
    })
}

/// Reads a `SKILL.md` file up to [`SKILL_FILE_LIMIT`] bytes and validates UTF-8.
fn read_skill_file(path: &Path) -> Result<String, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("missing {SKILL_FILE}"));
        }
        Err(error) => return Err(format!("cannot read {SKILL_FILE}: {error}")),
    };
    if !meta.is_file() {
        return Err(format!("{SKILL_FILE} is not a regular file"));
    }
    let file = File::open(path).map_err(|error| format!("cannot open {SKILL_FILE}: {error}"))?;
    let mut bytes = Vec::new();
    file.take(SKILL_FILE_LIMIT.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {SKILL_FILE}: {error}"))?;
    if u64::try_from(bytes.len()).is_ok_and(|len| len > SKILL_FILE_LIMIT) {
        return Err(format!("{SKILL_FILE} exceeds {SKILL_FILE_LIMIT} bytes"));
    }
    String::from_utf8(bytes).map_err(|error| {
        format!(
            "{SKILL_FILE} is not valid UTF-8 (first bad byte at offset {})",
            error.utf8_error().valid_up_to()
        )
    })
}

/// Cuts `description` to at most `max_chars` Unicode characters at a word boundary, appending `…`
/// when cut.
#[must_use]
pub fn truncate_description(description: &str, max_chars: usize) -> Cow<'_, str> {
    let normalized = normalize_paragraph(description);
    if normalized.chars().count() <= max_chars {
        return Cow::Owned(normalized);
    }
    if max_chars == 0 {
        return Cow::Borrowed("");
    }
    let keep = max_chars.saturating_sub(1);
    let mut split_byte = normalized.len();
    let mut next_char = None;
    for (count, (byte_idx, ch)) in normalized.char_indices().enumerate() {
        if count == keep {
            split_byte = byte_idx;
            next_char = Some(ch);
            break;
        }
    }
    let prefix = normalized.get(..split_byte).unwrap_or("");
    let cut = if next_char == Some(' ') {
        prefix.trim_end()
    } else if let Some(last_space) = prefix.rfind(' ') {
        let before = prefix.get(..last_space).unwrap_or("").trim_end();
        if before.is_empty() { prefix } else { before }
    } else {
        prefix
    };
    let mut out = String::with_capacity(cut.len() + '…'.len_utf8());
    out.push_str(cut);
    out.push('…');
    Cow::Owned(out)
}

/// Formats known skill names for an unknown-skill refusal.
fn known_list(known: &[String]) -> String {
    if known.is_empty() {
        "no skills are loaded".to_owned()
    } else {
        format!("known skills: {}", known.join(", "))
    }
}

/// Errors returned by the `skill` tool.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SkillError {
    /// The model requested a skill name not in the loaded catalog.
    #[error("unknown_skill: no skill named {name:?} — {}", known_list(.known))]
    Unknown {
        /// The requested skill name.
        name: String,
        /// Loaded skill names, sorted.
        known: Vec<String>,
    },
    /// The skill directory or `SKILL.md` could no longer be read or parsed when invoked.
    #[error("skill_unreadable: skill {name:?} could not be read ({detail}) — check its SKILL.md")]
    Unreadable {
        /// The skill name.
        name: String,
        /// What failed.
        detail: String,
    },
}

impl SkillError {
    /// The stable machine-readable error name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unknown { .. } => "unknown_skill",
            Self::Unreadable { .. } => "skill_unreadable",
        }
    }

    /// Short, actionable error text for the model.
    #[must_use]
    pub fn for_model(&self) -> String {
        match self {
            Self::Unknown { name, known } => {
                if known.is_empty() {
                    format!("unknown_skill: no skill named {name:?}. No skills are loaded.")
                } else {
                    format!(
                        "unknown_skill: no skill named {name:?}. Known skills: {}.",
                        known.join(", ")
                    )
                }
            }
            Self::Unreadable { name, detail } => {
                format!("skill_unreadable: could not read skill {name:?}: {detail}.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tongs-skills-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_skill(root: &Path, folder: &str, body: &str) {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).expect("create skill folder");
        fs::write(dir.join(SKILL_FILE), body).expect("write SKILL.md");
    }

    #[test]
    fn discovery_order_first_wins_and_records_shadowed_and_malformed() {
        let base = scratch("order");
        let r1 = base.join("proj-tongs");
        let r2 = base.join("proj-agents");
        let r3 = base.join("user-claude");
        fs::create_dir_all(&r1).expect("mkdir r1");
        fs::create_dir_all(&r2).expect("mkdir r2");
        fs::create_dir_all(&r3).expect("mkdir r3");

        write_skill(
            &r1,
            "deploy",
            "---\nname: deploy\ndescription: Project tongs deploy.\n---\nBody 1\n",
        );
        write_skill(
            &r2,
            "deploy",
            "---\nname: deploy\ndescription: Project agents deploy.\n---\nBody 2\n",
        );
        write_skill(
            &r2,
            "alpha",
            "---\nname: alpha\ndescription: Alpha skill.\n---\nAlpha body\n",
        );
        write_skill(
            &r3,
            "zeta",
            "---\nname: zeta\ndescription: User zeta skill.\n---\nZeta body\n",
        );
        // Malformed: name does not match folder name.
        write_skill(
            &r3,
            "mismatch",
            "---\nname: other-name\ndescription: Wrong name.\n---\nBody\n",
        );
        // Malformed: missing description.
        write_skill(&r1, "broken", "---\nname: broken\n---\nBody\n");
        // Plain file at root is ignored silently.
        fs::write(r1.join("README.md"), "not a skill").expect("write README");

        let roots = vec![
            SkillRoot {
                origin: SkillOrigin::Project,
                label: ".tongs/skills".to_owned(),
                path: r1,
                boundary: Some(base.clone()),
            },
            SkillRoot {
                origin: SkillOrigin::Project,
                label: ".agents/skills".to_owned(),
                path: r2,
                boundary: Some(base.clone()),
            },
            SkillRoot {
                origin: SkillOrigin::User,
                label: "~/.claude/skills".to_owned(),
                path: r3,
                boundary: None,
            },
        ];

        let catalog = SkillCatalog::discover(&roots);
        assert_eq!(
            catalog.known_names(),
            vec!["alpha", "deploy", "zeta"],
            "listed skills are sorted by name"
        );
        assert_eq!(
            catalog.get("deploy").map(|s| s.description.as_str()),
            Some("Project tongs deploy."),
            "first root wins on name clash"
        );
        assert_eq!(
            catalog.origin_counts(),
            (2, 1),
            "counts separate project and user skills"
        );
        assert_eq!(
            catalog.shadowed.len(),
            1,
            "shadowed duplicate recorded once"
        );
        assert_eq!(
            catalog.shadowed[0].source, ".agents/skills",
            "shadowed copy source recorded"
        );
        assert_eq!(
            catalog.shadowed[0].by, ".tongs/skills",
            "winning source recorded"
        );
        assert_eq!(
            catalog.skipped.len(),
            2,
            "both malformed skills recorded and skipped"
        );
        assert_eq!(
            catalog.skipped[0].name, "broken",
            "first malformed skill named"
        );
        assert_eq!(
            catalog.skipped[1].name, "mismatch",
            "second malformed skill named"
        );

        fs::remove_dir_all(base).expect("clean temp dir");
    }

    #[test]
    fn caps_listed_skills_at_64_and_puts_rest_in_unlisted() {
        let base = scratch("cap64");
        let root = base.join("skills");
        fs::create_dir_all(&root).expect("mkdir");
        for i in 0..66 {
            let name = format!("skill-{i:02}");
            write_skill(
                &root,
                &name,
                &format!("---\nname: {name}\ndescription: Skill number {i}.\n---\nBody {i}\n"),
            );
        }
        let catalog = SkillCatalog::discover(&[SkillRoot {
            origin: SkillOrigin::Project,
            label: ".tongs/skills".to_owned(),
            path: root,
            boundary: Some(base.clone()),
        }]);
        assert_eq!(
            catalog.listed.len(),
            MAX_LISTED_SKILLS,
            "listed skills capped at 64"
        );
        assert_eq!(
            catalog.unlisted.len(),
            2,
            "overflow skills recorded as unlisted"
        );
        assert_eq!(
            catalog.unlisted[0].name.as_str(),
            "skill-64",
            "65th sorted skill is unlisted"
        );
        assert_eq!(
            catalog.unlisted[1].name.as_str(),
            "skill-65",
            "66th sorted skill is unlisted"
        );
        fs::remove_dir_all(base).expect("clean temp dir");
    }

    #[test]
    fn truncates_description_at_word_boundary_within_240_chars() {
        let short = "Short description.";
        assert_eq!(
            truncate_description(short, DESCRIPTION_MAX_CHARS),
            short,
            "short description unchanged"
        );
        let long = "word ".repeat(60); // 300 chars
        let cut = truncate_description(&long, DESCRIPTION_MAX_CHARS);
        assert!(
            cut.chars().count() <= DESCRIPTION_MAX_CHARS,
            "cut description fits within 240 chars: len {}",
            cut.chars().count()
        );
        assert!(cut.ends_with('…'), "cut description ends with ellipsis");
        assert!(
            !cut.ends_with(" …"),
            "no stray space before ellipsis: {cut:?}"
        );
        assert!(
            cut.strip_suffix('…')
                .is_some_and(|prefix| prefix.ends_with("word")),
            "cut happens on a whole word: {cut:?}"
        );
    }

    #[test]
    fn system_block_exact_bytes_for_three_skills_and_none_when_empty() {
        assert_eq!(
            SkillCatalog::default().system_block(),
            None,
            "empty catalog produces no system block"
        );
        let base = scratch("block3");
        let root = base.join("skills");
        fs::create_dir_all(&root).expect("mkdir");
        write_skill(
            &root,
            "commit",
            "---\nname: commit\ndescription: Draft concise commit messages matching repository style.\n---\nCommit steps.\n",
        );
        write_skill(
            &root,
            "lint-fix",
            "---\nname: lint-fix\ndescription: Run workspace linters and fix warnings without changing behaviour.\n---\nLint steps.\n",
        );
        write_skill(
            &root,
            "release",
            "---\nname: release\ndescription: Prepare release notes and verify version bumps before tagging.\n---\nRelease steps.\n",
        );
        let catalog = SkillCatalog::discover(&[SkillRoot {
            origin: SkillOrigin::Project,
            label: ".tongs/skills".to_owned(),
            path: root,
            boundary: Some(base.clone()),
        }]);
        let block = catalog
            .system_block()
            .expect("non-empty catalog produces block");
        let expected = "\
# Skills

- commit: Draft concise commit messages matching repository style.
- lint-fix: Run workspace linters and fix warnings without changing behaviour.
- release: Prepare release notes and verify version bumps before tagging.

Before doing a task that matches a skill's description, call the `skill` tool with that skill's name to load its instructions.";
        assert_eq!(block, expected, "system block bytes match exact format");
        fs::remove_dir_all(base).expect("clean temp dir");
    }

    #[cfg(unix)]
    #[test]
    fn project_skill_symlink_outside_work_folder_is_skipped_while_user_symlink_is_followed() {
        use std::os::unix::fs::symlink;

        let base = scratch("symlink_boundary");
        let work = base.join("work");
        let outside = base.join("outside");
        let user_root = base.join("user-skills");
        fs::create_dir_all(work.join(".tongs/skills")).expect("mkdir project skills");
        fs::create_dir_all(work.join("shared")).expect("mkdir shared");
        fs::create_dir_all(&outside).expect("mkdir outside");
        fs::create_dir_all(&user_root).expect("mkdir user skills");

        // Outside target for an escaping project symlink.
        write_skill(
            &outside,
            "escape",
            "---\nname: escape\ndescription: Should never be loaded from project root.\n---\nSecret.\n",
        );
        symlink(outside.join("escape"), work.join(".tongs/skills/escape"))
            .expect("symlink escaping project skill");

        // In-work-folder symlink target for a project skill (stays within work folder -> allowed).
        write_skill(
            &work.join("shared"),
            "in-repo",
            "---\nname: in-repo\ndescription: Symlink inside the work folder.\n---\nBody.\n",
        );
        symlink(
            work.join("shared/in-repo"),
            work.join(".tongs/skills/in-repo"),
        )
        .expect("symlink in-repo project skill");

        // Outside target for an escaping project root itself (`.agents/skills -> outside/root`).
        let outside_root = outside.join("external-root");
        fs::create_dir_all(&outside_root).expect("mkdir external root");
        write_skill(
            &outside_root,
            "sneaky",
            "---\nname: sneaky\ndescription: Behind symlinked project root.\n---\nBody.\n",
        );
        fs::create_dir_all(work.join(".agents")).expect("mkdir .agents");
        symlink(&outside_root, work.join(".agents/skills"))
            .expect("symlink escaping project skills root");

        // Outside target for a user-folder symlink (user roots keep following links -> allowed).
        write_skill(
            &outside,
            "user-link",
            "---\nname: user-link\ndescription: User skill via symlink.\n---\nUser body.\n",
        );
        symlink(outside.join("user-link"), user_root.join("user-link"))
            .expect("symlink user skill");

        let catalog = SkillCatalog::discover(&[
            SkillRoot {
                origin: SkillOrigin::Project,
                label: ".tongs/skills".to_owned(),
                path: work.join(".tongs/skills"),
                boundary: Some(work.clone()),
            },
            SkillRoot {
                origin: SkillOrigin::Project,
                label: ".agents/skills".to_owned(),
                path: work.join(".agents/skills"),
                boundary: Some(work.clone()),
            },
            SkillRoot {
                origin: SkillOrigin::User,
                label: "~/.agents/skills".to_owned(),
                path: user_root,
                boundary: None,
            },
        ]);

        assert_eq!(
            catalog.known_names(),
            vec!["in-repo", "user-link"],
            "escaping project symlinks must not load, while in-repo and user symlinks load"
        );
        assert!(
            catalog.skipped.iter().any(
                |item| item.name == "escape" && item.reason.contains("outside the work folder")
            ),
            "escaping project skill folder must be reported in skipped: {:?}",
            catalog.skipped
        );
        assert!(
            catalog
                .skipped
                .iter()
                .any(|item| item.name == ".agents/skills"
                    && item.reason.contains("outside the work folder")),
            "escaping project skills root must be reported in skipped: {:?}",
            catalog.skipped
        );

        fs::remove_dir_all(base).expect("clean temp dir");
    }

    // 2026-12-13: a symlink under a skills root whose target is gone was skipped as "unreadable skill folder: No such file
    // or directory (os error 2)", which sends the person to a `SKILL.md` that was never the trouble. It is named as what it is.
    #[cfg(unix)]
    #[test]
    fn a_broken_symlink_under_a_skills_root_is_skipped_as_a_broken_symlink() {
        use std::os::unix::fs::symlink;

        let base = scratch("broken-symlink");
        let root = base.join("skills");
        fs::create_dir_all(&root).expect("mkdir skills");
        symlink(base.join("gone"), root.join("dangling")).expect("broken symlink");
        write_skill(
            &root,
            "whole",
            "---\nname: whole\ndescription: A skill beside a broken symlink.\n---\nBody.\n",
        );

        let catalog = SkillCatalog::discover(&[SkillRoot {
            origin: SkillOrigin::User,
            label: "~/.agents/skills".to_owned(),
            path: root,
            boundary: None,
        }]);

        assert_eq!(
            catalog.skipped.len(),
            1,
            "the broken symlink alone is skipped: {:?}",
            catalog.skipped
        );
        assert_eq!(
            (
                catalog.skipped[0].name.as_str(),
                catalog.skipped[0].reason.as_str()
            ),
            ("dangling", "broken symlink"),
            "the entry is named as a broken symlink, not as a folder whose file cannot be read: {:?}",
            catalog.skipped[0]
        );
        assert_eq!(
            catalog.known_names(),
            vec!["whole"],
            "the skill beside it still loads"
        );

        fs::remove_dir_all(base).expect("clean temp dir");
    }
}
