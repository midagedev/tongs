//! Host-side Agent Skills discovery and formatting for `tongs chat`, `tongs run PROMPT` and
//! `tongs config --system`.
//!
//! Discovery order (first found wins on a name clash):
//! 1. `<work folder>/.tongs/skills/<name>/SKILL.md` (project)
//! 2. `<work folder>/.agents/skills/<name>/SKILL.md` (project)
//! 3. `<work folder>/.claude/skills/<name>/SKILL.md` (project)
//! 4. `$XDG_CONFIG_HOME/tongs/skills/` (or tongs's config folder), `~/.agents/skills/`,
//!    `~/.claude/skills/` (yours)
//!
//! `--no-project-file` drops project skills (roots 1–3) along with `AGENTS.md`/`CLAUDE.md`.
//! `--no-skills`, `skills: "off"` in config, and `--no-tools` load no skills at all.

use std::path::{Path, PathBuf};

use tongs_core::skills::{SkillCatalog, SkillOrigin, SkillRoot, SkippedSkillKind};
use tongs_tui::{
    ShadowedSkillRow, SkillCommand, SkillListing, SkillRow, SkippedSkillRow, UnlistedSkillRow,
    slash_words,
};

use crate::app::Env;
use crate::args::{ProjectFile, SkillsUse};
use crate::chat::under_home;
use crate::config::{self, Skills};
use crate::state_dir::{Os, first_absolute};

/// Resolves the ordered list of skills directories for `work_root`, `project`, `os` and `env`.
pub(crate) fn roots(
    work_root: &Path,
    project: ProjectFile,
    os: Os,
    env: Env<'_>,
) -> Vec<SkillRoot> {
    let mut out = Vec::with_capacity(6);
    if project == ProjectFile::Read {
        for (rel, label) in [
            (".tongs/skills", ".tongs/skills"),
            (".agents/skills", ".agents/skills"),
            (".claude/skills", ".claude/skills"),
        ] {
            out.push(SkillRoot {
                origin: SkillOrigin::Project,
                label: label.to_owned(),
                path: work_root.join(rel),
                boundary: Some(work_root.to_path_buf()),
            });
        }
    }
    let home = home_dir(os, env);
    let home_str = home.as_deref().and_then(Path::to_str);

    if let Some(config_dir) = config::dir(os, env) {
        let path = config_dir.join("skills");
        let label = path
            .to_str()
            .map_or_else(|| path.display().to_string(), |s| under_home(s, home_str));
        out.push(SkillRoot {
            origin: SkillOrigin::User,
            label,
            path,
            boundary: None,
        });
    }
    if let Some(home) = home {
        for (rel, label) in [
            (".agents/skills", "~/.agents/skills"),
            (".claude/skills", "~/.claude/skills"),
        ] {
            out.push(SkillRoot {
                origin: SkillOrigin::User,
                label: label.to_owned(),
                path: home.join(rel),
                boundary: None,
            });
        }
    }
    out
}

/// The person's home directory, if set to an absolute path in `env`.
fn home_dir(os: Os, env: Env<'_>) -> Option<PathBuf> {
    let vars: &[&str] = match os {
        Os::Unix | Os::Macos => &["HOME"],
        Os::Windows => &["USERPROFILE", "HOME"],
    };
    first_absolute(os, vars, env).map(|(_, path)| path)
}

/// Discovers skills according to `setting`, `no_tools` and `project`.
///
/// Returns an empty catalog without touching the filesystem when `setting == Skills::Off` or
/// `no_tools` is true.
pub(crate) fn discover(
    setting: Skills,
    no_tools: bool,
    work_root: &Path,
    project: ProjectFile,
    os: Os,
    env: Env<'_>,
) -> SkillCatalog {
    if setting == Skills::Off || no_tools {
        return SkillCatalog::default();
    }
    SkillCatalog::discover(&roots(work_root, project, os, env))
}

/// The first-screen dim start row naming how many skills are loaded (`skills: 5 (2 project, 3 yours)`),
/// or `None` when none are loaded.
pub(crate) fn start_count_row(catalog: &SkillCatalog) -> Option<String> {
    if catalog.listed.is_empty() {
        return None;
    }
    let total = catalog.listed.len();
    let (project, user) = catalog.origin_counts();
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if project > 0 {
        parts.push(format!("{project} project"));
    }
    if user > 0 {
        parts.push(format!("{user} yours"));
    }
    if !catalog.unlisted.is_empty() {
        parts.push(format!("{} not listed", catalog.unlisted.len()));
    }
    Some(format!("skills: {total} ({})", parts.join(", ")))
}

/// Why skills are off for this chat, or `None` when skills are enabled.
pub(crate) fn off_reason(flag: SkillsUse, setting: Skills, no_tools: bool) -> Option<String> {
    if no_tools {
        Some("--no-tools was given".to_owned())
    } else if flag == SkillsUse::Off {
        Some("--no-skills was given".to_owned())
    } else if setting == Skills::Off {
        Some("skills is set to off in the config file".to_owned())
    } else {
        None
    }
}

/// The loaded skills that can be invoked as `/<name> [text]` (excluding any whose name matches a
/// built-in slash command, which always wins).
pub(crate) fn commands(catalog: &SkillCatalog) -> Vec<SkillCommand> {
    let builtins = slash_words();
    catalog
        .listed
        .iter()
        .filter(|skill| !builtins.contains(&skill.name.as_str()))
        .map(|skill| SkillCommand {
            name: skill.name.as_str().to_owned(),
            description: skill.description.clone(),
        })
        .collect()
}

/// The `/skills` view model for `tongs-tui`.
pub(crate) fn listing(catalog: &SkillCatalog, off: Option<String>) -> SkillListing {
    let builtins = slash_words();
    SkillListing {
        off,
        loaded: catalog
            .listed
            .iter()
            .map(|skill| SkillRow {
                name: skill.name.as_str().to_owned(),
                source: skill.source.clone(),
                description: skill.description.clone(),
                shadows_builtin: builtins.contains(&skill.name.as_str()),
            })
            .collect(),
        unlisted: catalog
            .unlisted
            .iter()
            .map(|item| UnlistedSkillRow {
                name: item.name.as_str().to_owned(),
                source: item.source.clone(),
            })
            .collect(),
        skipped: catalog
            .skipped
            .iter()
            .map(|item| SkippedSkillRow {
                name: item.name.clone(),
                source: item.source.clone(),
                reason: item.reason.clone(),
            })
            .collect(),
        shadowed: catalog
            .shadowed
            .iter()
            .map(|item| ShadowedSkillRow {
                name: item.name.as_str().to_owned(),
                source: item.source.clone(),
                by: item.by.clone(),
            })
            .collect(),
    }
}

/// Named rows reporting malformed skills skipped during discovery, once at start. What to do about one is said by what is
/// wrong: a symlink whose target is gone has no `SKILL.md` to fix, so its row says to remove or mend the link.
pub(crate) fn skipped_rows(catalog: &SkillCatalog) -> Vec<String> {
    catalog
        .skipped
        .iter()
        .map(|skipped| {
            let fix = match skipped.kind {
                SkippedSkillKind::BrokenSymlink => "remove or fix the broken symlink",
                SkippedSkillKind::Invalid => "fix its SKILL.md or remove the folder",
            };
            format!(
                "skill_skipped: {}/{}: {} — {fix}",
                skipped.source, skipped.name, skipped.reason
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::*;

    fn fake_env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(*value))
        }
    }

    #[test]
    fn root_order_matches_spec_and_no_project_file_drops_project_roots() {
        let env = fake_env(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "/etc/xdg")]);
        let work = PathBuf::from("/work/repo");

        let all = roots(&work, ProjectFile::Read, Os::Unix, &env);
        let paths: Vec<PathBuf> = all.iter().map(|r| r.path.clone()).collect();
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/work/repo/.tongs/skills"),
                PathBuf::from("/work/repo/.agents/skills"),
                PathBuf::from("/work/repo/.claude/skills"),
                PathBuf::from("/etc/xdg/tongs/skills"),
                PathBuf::from("/home/u/.agents/skills"),
                PathBuf::from("/home/u/.claude/skills"),
            ],
            "six roots in exact precedence order"
        );

        let user_only = roots(&work, ProjectFile::Skip, Os::Unix, &env);
        let user_paths: Vec<PathBuf> = user_only.iter().map(|r| r.path.clone()).collect();
        assert_eq!(
            user_paths,
            vec![
                PathBuf::from("/etc/xdg/tongs/skills"),
                PathBuf::from("/home/u/.agents/skills"),
                PathBuf::from("/home/u/.claude/skills"),
            ],
            "--no-project-file drops the three project roots and keeps user roots"
        );
    }

    #[test]
    fn start_count_row_formats_project_and_user_counts() {
        assert_eq!(
            start_count_row(&SkillCatalog::default()),
            None,
            "zero skills shows nothing"
        );
        let make = |name: &str, origin: SkillOrigin| tongs_core::skills::Skill {
            name: tongs_core::skills::SkillName::new(name).expect("valid name"),
            description: "desc".to_owned(),
            dir: PathBuf::from("/tmp/x"),
            origin,
            source: "src".to_owned(),
        };
        let catalog = SkillCatalog {
            listed: vec![
                make("a", SkillOrigin::Project),
                make("b", SkillOrigin::Project),
                make("c", SkillOrigin::User),
                make("d", SkillOrigin::User),
                make("e", SkillOrigin::User),
            ],
            ..SkillCatalog::default()
        };
        assert_eq!(
            start_count_row(&catalog).as_deref(),
            Some("skills: 5 (2 project, 3 yours)"),
            "start count row matches spec format"
        );
    }

    // 2026-12-13: a skill folder that is a broken symlink has no `SKILL.md` to fix, so its row says what to do with the link;
    // every other skipped skill keeps the line that sends the person to its file.
    #[test]
    fn skipped_rows_say_what_to_do_about_a_broken_symlink_and_about_any_other_skipped_skill() {
        let skipped = |kind: SkippedSkillKind, reason: &str| tongs_core::skills::SkippedSkill {
            name: "dangling".to_owned(),
            path: PathBuf::from("/home/u/.agents/skills/dangling"),
            source: "~/.agents/skills".to_owned(),
            kind,
            reason: reason.to_owned(),
        };
        let catalog = SkillCatalog {
            skipped: vec![
                skipped(SkippedSkillKind::BrokenSymlink, "broken symlink"),
                skipped(SkippedSkillKind::Invalid, "missing SKILL.md"),
            ],
            ..SkillCatalog::default()
        };
        assert_eq!(
            skipped_rows(&catalog),
            vec![
                "skill_skipped: ~/.agents/skills/dangling: broken symlink — remove or fix the broken symlink",
                "skill_skipped: ~/.agents/skills/dangling: missing SKILL.md — fix its SKILL.md or remove the folder",
            ],
            "the prefix names the skill and why it was skipped the same way for each; what to do is the link's or the file's"
        );
    }
}
