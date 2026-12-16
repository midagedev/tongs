pub(crate) mod frontmatter;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use thiserror::Error;

use self::frontmatter::normalize_paragraph;

pub const SKILL_FILE: &str = "SKILL.md";

pub const NAME_MAX_LEN: usize = 64;

// PIN(2026-12-13): design value from the skills specification: bounds the prompt prefix size even
// when a user accumulates many skills; overflow skills are named in `/skills` as not listed.
pub const MAX_LISTED_SKILLS: usize = 64;

// PIN(2026-12-13): design value from the skills specification: keeps each listed skill to one
// concise bullet line in the system prefix.
pub const DESCRIPTION_MAX_CHARS: usize = 240;

// PIN(2026-12-13): design value: 256 KiB covers any real skill instruction file while preventing
// unbounded reads during startup discovery or `skill` tool execution.
pub const SKILL_FILE_LIMIT: u64 = 256 * 1024;

pub const OFF_REASON: &str = "off: `skills_off` in the config file names it";
const SKILLS_TAIL: &str = "Before doing a task that matches a skill's description, call the `skill` tool with that skill's name to load its instructions.";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkillName(String);

impl SkillName {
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

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error(
    "bad_skill_name: {name:?} is not a valid skill name (use 1 to 64 lowercase letters, digits and `-`)"
)]
pub struct SkillNameError {
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillOrigin {
    Project,
    User,
}

impl SkillOrigin {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "yours",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRoot {
    pub origin: SkillOrigin,
    pub label: String,
    pub path: PathBuf,
    pub boundary: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub name: SkillName,
    pub description: String,
    pub dir: PathBuf,
    pub origin: SkillOrigin,
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkippedSkillKind {
    BrokenSymlink,
    Invalid,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedSkill {
    pub name: String,
    pub path: PathBuf,
    pub source: String,
    pub kind: SkippedSkillKind,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowedSkill {
    pub name: SkillName,
    pub source: String,
    pub by: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnlistedSkill {
    pub name: SkillName,
    pub description: String,
    pub source: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillCatalog {
    pub listed: Vec<Skill>,
    pub unlisted: Vec<UnlistedSkill>,
    pub skipped: Vec<SkippedSkill>,
    pub shadowed: Vec<ShadowedSkill>,
}

impl SkillCatalog {
    #[must_use]
    pub fn discover(roots: &[SkillRoot]) -> Self {
        Self::discover_without(roots, &[])
    }

    #[must_use]
    pub fn discover_without(roots: &[SkillRoot], off: &[SkillName]) -> Self {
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

        let (turned_off, mut winning): (Vec<Skill>, Vec<Skill>) = winning
            .into_iter()
            .partition(|skill| off.contains(&skill.name));
        skipped.extend(turned_off.into_iter().map(|skill| SkippedSkill {
            name: skill.name.as_str().to_owned(),
            path: skill.dir,
            source: skill.source,
            kind: SkippedSkillKind::Off,
            reason: OFF_REASON.to_owned(),
        }));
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

    #[must_use]
    pub fn has_listed(&self) -> bool {
        !self.listed.is_empty()
    }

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

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.listed.iter().find(|skill| skill.name.as_str() == name)
    }

    #[must_use]
    pub fn known_names(&self) -> Vec<String> {
        self.listed
            .iter()
            .map(|skill| skill.name.as_str().to_owned())
            .collect()
    }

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

fn discover_root(
    root: &SkillRoot,
    seen_roots: &mut BTreeSet<PathBuf>,
    winning: &mut Vec<Skill>,
    skipped: &mut Vec<SkippedSkill>,
    shadowed: &mut Vec<ShadowedSkill>,
) {
    let Ok(canonical_root) = fs::canonicalize(&root.path) else {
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

fn known_list(known: &[String]) -> String {
    if known.is_empty() {
        "no skills are loaded".to_owned()
    } else {
        format!("known skills: {}", known.join(", "))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SkillError {
    #[error("unknown_skill: no skill named {name:?} — {}", known_list(.known))]
    Unknown { name: String, known: Vec<String> },
    #[error("skill_unreadable: skill {name:?} could not be read ({detail}) — check its SKILL.md")]
    Unreadable { name: String, detail: String },
}

impl SkillError {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unknown { .. } => "unknown_skill",
            Self::Unreadable { .. } => "skill_unreadable",
        }
    }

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

const COMMAND_PROMPT_LEAD: &str = "Use the skill ";

// WHY: the session's title, its tree label and the replay of its first row say what was typed (`/commit fix typo`),
// read back from the sentence the chat sent (`Use the skill commit. fix typo`); any other text is `None`.
#[must_use]
pub fn typed_form(prompt: &str) -> Option<String> {
    let rest = prompt.strip_prefix(COMMAND_PROMPT_LEAD)?;
    let (name, tail) = rest.split_once('.')?;
    SkillName::new(name).ok()?;
    if tail.is_empty() {
        Some(format!("/{name}"))
    } else {
        tail.strip_prefix(' ')
            .filter(|after| !after.trim().is_empty())
            .map(|after| format!("/{name} {after}"))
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
        write_skill(
            &r3,
            "mismatch",
            "---\nname: other-name\ndescription: Wrong name.\n---\nBody\n",
        );
        write_skill(&r1, "broken", "---\nname: broken\n---\nBody\n");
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
        let long = "word ".repeat(60);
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

        write_skill(
            &outside,
            "escape",
            "---\nname: escape\ndescription: Should never be loaded from project root.\n---\nSecret.\n",
        );
        symlink(outside.join("escape"), work.join(".tongs/skills/escape"))
            .expect("symlink escaping project skill");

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

    #[test]
    fn a_skill_named_off_is_not_listed_is_said_as_off_and_frees_its_place_under_the_cap() {
        let base = scratch("off");
        let root = base.join("skills");
        fs::create_dir_all(&root).expect("mkdir");
        for i in 0..=MAX_LISTED_SKILLS {
            let name = format!("skill-{i:02}");
            write_skill(
                &root,
                &name,
                &format!("---\nname: {name}\ndescription: Skill number {i}.\n---\nBody {i}\n"),
            );
        }
        let off = [SkillName::new("skill-03").expect("a skill name")];
        let catalog = SkillCatalog::discover_without(
            &[SkillRoot {
                origin: SkillOrigin::User,
                label: "~/skills".to_owned(),
                path: root,
                boundary: Some(base.clone()),
            }],
            &off,
        );
        assert!(
            catalog.get("skill-03").is_none(),
            "an off skill is not loaded"
        );
        assert_eq!(catalog.listed.len(), MAX_LISTED_SKILLS);
        assert!(
            catalog.unlisted.is_empty(),
            "the off skill's place went to the last one"
        );
        let said: Vec<(&str, SkippedSkillKind, &str)> = catalog
            .skipped
            .iter()
            .map(|skipped| (skipped.name.as_str(), skipped.kind, skipped.reason.as_str()))
            .collect();
        assert_eq!(said, [("skill-03", SkippedSkillKind::Off, OFF_REASON)]);
        assert!(
            !catalog
                .system_block()
                .expect("a block for the listed skills")
                .contains("skill-03"),
            "the model is not told of it"
        );

        fs::remove_dir_all(base).expect("clean temp dir");
    }

    #[test]
    fn typed_form_restores_typed_slash_form_without_touching_plain_prompts() {
        assert_eq!(
            typed_form("Use the skill explain.").as_deref(),
            Some("/explain"),
            "bare skill prompt restores as /explain"
        );
        assert_eq!(
            typed_form("Use the skill commit. fix typo").as_deref(),
            Some("/commit fix typo"),
            "skill prompt with arguments restores as /commit <args>"
        );
        assert_eq!(
            typed_form("Use the skill Bad_Name."),
            None,
            "invalid skill name stays verbatim"
        );
        assert_eq!(
            typed_form("Use the skill commit. "),
            None,
            "trailing blank argument is not rewritten to /commit with trailing space"
        );
        assert_eq!(
            typed_form(&format!("Use the skill {}.", "a".repeat(65))),
            None,
            "overlong skill name past SkillName limit stays verbatim"
        );
        assert_eq!(
            typed_form("plain question"),
            None,
            "ordinary prompts stay verbatim"
        );
    }
}
