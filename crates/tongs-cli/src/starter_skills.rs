use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use tongs_core::skills::SkillName;

pub(crate) struct StarterSkill {
    pub(crate) name: &'static str,
    files: &'static [(&'static str, &'static str)],
}

pub(crate) const STARTER_SKILLS: [StarterSkill; 1] = [StarterSkill {
    name: "browser-check",
    files: &[
        (
            "SKILL.md",
            include_str!("../../../skills/browser-check/SKILL.md"),
        ),
        (
            "check.mjs",
            include_str!("../../../skills/browser-check/check.mjs"),
        ),
    ],
}];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wrote {
    Created,
    Kept,
    Off,
}

impl Wrote {
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Kept => "kept",
            Self::Off => "off (`skills_off` names it)",
        }
    }
}

pub(crate) struct NotWritten {
    pub(crate) path: PathBuf,
    pub(crate) error: io::Error,
}

pub(crate) fn write(
    root: &Path,
    off: &[SkillName],
) -> Result<Vec<(&'static str, Wrote)>, NotWritten> {
    let mut wrote = Vec::with_capacity(STARTER_SKILLS.len());
    for skill in &STARTER_SKILLS {
        if off.iter().any(|name| name.as_str() == skill.name) {
            wrote.push((skill.name, Wrote::Off));
            continue;
        }
        let folder = root.join(skill.name);
        if folder.exists() {
            wrote.push((skill.name, Wrote::Kept));
            continue;
        }
        let failed = |path: &Path, error| NotWritten {
            path: path.to_path_buf(),
            error,
        };
        fs::create_dir_all(&folder).map_err(|error| failed(&folder, error))?;
        for (name, text) in skill.files {
            let path = folder.join(name);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|error| failed(&path, error))?;
            file.write_all(text.as_bytes())
                .map_err(|error| failed(&path, error))?;
        }
        wrote.push((skill.name, Wrote::Created));
    }
    Ok(wrote)
}

#[cfg(test)]
mod tests {
    use tongs_core::skills::SkillName;

    use super::{STARTER_SKILLS, Wrote, write};
    use crate::app::tests::dir::TempDir;

    #[test]
    fn each_starter_skill_is_written_once_and_a_folder_that_is_there_is_left_as_it_is() {
        let dir = TempDir::new("starter-skills");
        let root = dir.path().join("skills");
        let first = write(&root, &[]).ok().expect("written");
        assert!(first.iter().all(|(_, wrote)| *wrote == Wrote::Created));
        assert_eq!(first.len(), STARTER_SKILLS.len());
        let skill = root.join("browser-check").join("SKILL.md");
        let text = std::fs::read_to_string(&skill).expect("the skill file");
        assert!(
            text.starts_with("---\nname: browser-check\n"),
            "the file opens with its front matter: {text}"
        );
        assert!(root.join("browser-check").join("check.mjs").is_file());
        std::fs::write(&skill, "mine").expect("a person's edit");
        let second = write(&root, &[]).ok().expect("nothing to write");
        assert!(second.iter().all(|(_, wrote)| *wrote == Wrote::Kept));
        assert_eq!(
            std::fs::read_to_string(&skill).expect("the skill file"),
            "mine",
            "a skill folder that is there is never written over"
        );
    }

    #[test]
    fn a_starter_skill_the_config_turned_off_is_not_written() {
        let dir = TempDir::new("starter-skills-off");
        let root = dir.path().join("skills");
        let off = [SkillName::new("browser-check").expect("a skill name")];
        let wrote = write(&root, &off).ok().expect("nothing to write");
        assert_eq!(wrote, [("browser-check", Wrote::Off)]);
        assert!(
            !root.join("browser-check").exists(),
            "no folder for a skill that is off"
        );
    }
}
