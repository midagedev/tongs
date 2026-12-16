use std::path::{Path, PathBuf};

use tongs_core::skills::{SkillCatalog, SkillName, SkillOrigin, SkillRoot, SkippedSkillKind};
use tongs_tui::{
    ShadowedSkillRow, SkillCommand, SkillListing, SkillRow, SkippedSkillRow, UnlistedSkillRow,
    slash_words,
};

use crate::app::Env;
use crate::args::{ProjectFile, SkillsUse};
use crate::chat::under_home;
use crate::config::{self, Skills};
use crate::state_dir::{Os, first_absolute};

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

fn home_dir(os: Os, env: Env<'_>) -> Option<PathBuf> {
    let vars: &[&str] = match os {
        Os::Unix | Os::Macos => &["HOME"],
        Os::Windows => &["USERPROFILE", "HOME"],
    };
    first_absolute(os, vars, env).map(|(_, path)| path)
}

pub(crate) fn discover(
    setting: Skills,
    off: &[SkillName],
    no_tools: bool,
    work_root: &Path,
    project: ProjectFile,
    os: Os,
    env: Env<'_>,
) -> SkillCatalog {
    if setting == Skills::Off || no_tools {
        return SkillCatalog::default();
    }
    SkillCatalog::discover_without(&roots(work_root, project, os, env), off)
}

pub(crate) fn start_count_row(catalog: &SkillCatalog) -> Option<String> {
    let skipped = catalog
        .skipped
        .iter()
        .filter(|skipped| skipped.kind != SkippedSkillKind::Off)
        .count();
    if catalog.listed.is_empty() && skipped == 0 {
        return None;
    }
    let total = catalog.listed.len();
    let (project, _user) = catalog.origin_counts();
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if project > 0 {
        parts.push(format!("{project} project"));
    }
    if !catalog.unlisted.is_empty() {
        parts.push(format!("{} not listed", catalog.unlisted.len()));
    }
    if skipped > 0 {
        parts.push(format!("{skipped} skipped: /skills"));
    }
    if parts.is_empty() {
        return Some(format!("skills: {total}"));
    }
    Some(format!("skills: {total} ({})", parts.join(", ")))
}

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

pub(crate) fn skipped_rows(catalog: &SkillCatalog) -> Vec<String> {
    catalog
        .skipped
        .iter()
        .filter_map(|skipped| {
            let fix = match skipped.kind {
                SkippedSkillKind::BrokenSymlink => "remove or fix the broken symlink",
                SkippedSkillKind::Invalid => "fix its SKILL.md or remove the folder",
                SkippedSkillKind::Off => return None,
            };
            Some(format!(
                "skill_skipped: {}/{}: {} — {fix}",
                skipped.source, skipped.name, skipped.reason
            ))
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

    fn listed(name: &str, origin: SkillOrigin) -> tongs_core::skills::Skill {
        tongs_core::skills::Skill {
            name: tongs_core::skills::SkillName::new(name).expect("valid name"),
            description: "desc".to_owned(),
            dir: PathBuf::from("/tmp/x"),
            origin,
            source: "src".to_owned(),
        }
    }

    fn skipped(kind: SkippedSkillKind) -> tongs_core::skills::SkippedSkill {
        tongs_core::skills::SkippedSkill {
            name: "dangling".to_owned(),
            path: PathBuf::from("/home/u/.agents/skills/dangling"),
            source: "~/.agents/skills".to_owned(),
            kind,
            reason: "broken symlink".to_owned(),
        }
    }

    // RE-PIN(2026-12-16): the row was `skills: 5 (2 project, 3 yours)` and each skipped skill was a row of its own
    // (`refused: skill_skipped: …`, three rows and three spacers on a start where 3 of 18 were skipped). Derivation:
    // the audit counted 17 of 30 start rows as notes; `/skills` already lists every skipped skill with its reason, so
    // the start says how many and where. `yours` is dropped (it is every skill that is not the project's, so it says
    // nothing the count does not), `project` stays because a skill the folder brings is the one a person should know of.
    // FAIL-first: on the old code the three-skill case below was `skills: 5 (2 project, 3 yours)` and no skipped skill
    // reached the row.
    #[test]
    fn start_count_row_names_the_project_skills_and_how_many_were_skipped() {
        assert_eq!(
            start_count_row(&SkillCatalog::default()),
            None,
            "zero skills, none skipped: shows nothing"
        );
        let mut catalog = SkillCatalog {
            listed: vec![
                listed("a", SkillOrigin::Project),
                listed("b", SkillOrigin::Project),
                listed("c", SkillOrigin::User),
                listed("d", SkillOrigin::User),
                listed("e", SkillOrigin::User),
            ],
            ..SkillCatalog::default()
        };
        assert_eq!(
            start_count_row(&catalog).as_deref(),
            Some("skills: 5 (2 project)")
        );
        catalog.skipped = vec![
            skipped(SkippedSkillKind::BrokenSymlink),
            skipped(SkippedSkillKind::Invalid),
            skipped(SkippedSkillKind::Invalid),
        ];
        assert_eq!(
            start_count_row(&catalog).as_deref(),
            Some("skills: 5 (2 project, 3 skipped: /skills)"),
            "one row for all three, not a row each"
        );
        catalog
            .listed
            .retain(|skill| skill.origin == SkillOrigin::User);
        catalog.skipped.truncate(1);
        assert_eq!(
            start_count_row(&catalog).as_deref(),
            Some("skills: 3 (1 skipped: /skills)"),
            "the user's skills are the plain count"
        );
    }

    #[test]
    fn a_skill_the_person_turned_off_is_not_a_skipped_one_and_a_row_can_be_all_skipped() {
        let catalog = SkillCatalog {
            skipped: vec![skipped(SkippedSkillKind::Off)],
            ..SkillCatalog::default()
        };
        assert_eq!(start_count_row(&catalog), None, "off by name says nothing");
        let catalog = SkillCatalog {
            skipped: vec![skipped(SkippedSkillKind::Invalid)],
            ..SkillCatalog::default()
        };
        assert_eq!(
            start_count_row(&catalog).as_deref(),
            Some("skills: 0 (1 skipped: /skills)"),
            "no skill loaded and one skipped: the row is how the person learns why"
        );
    }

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
