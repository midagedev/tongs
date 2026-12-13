//! The `skill` tool: loads a named skill's `SKILL.md` instructions (with YAML front matter
//! stripped), lists any companion files in the skill's folder, and requests a read-only grant of
//! that folder for the rest of the session.

use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::cx::ToolCx;
use super::error::ToolError;
use super::output::ToolOutput;
use super::plan::{Effect, Plan};
use super::registry::Tool;
use super::seam::BoxFuture;
use super::spec::ToolSpec;
use super::support::{Stop, blocking, parse_args};
use crate::skills::frontmatter;
use crate::skills::{SKILL_FILE, SKILL_FILE_LIMIT, SkillCatalog, SkillError};
use crate::workfolder::beneath::{Dir, Kind, Opened};

/// The registered tool name.
pub const SKILL_TOOL_NAME: &str = "skill";

/// Tool description sent to the model (under 60 words).
// PIN(2026-12-13): design value from the skills specification: must stay under 60 words so tool
// definitions stay compact in the prompt prefix.
pub const SKILL_TOOL_DESCRIPTION: &str = "Load the full instructions for a named skill from the Skills list and grant read-only access to companion files in its folder. Call this before starting a task that matches a skill's description.";

const SKILL_SCHEMA: &str = r#"{
  "type": "object",
  "properties": {
    "name": {
      "type": "string",
      "description": "The skill name from the Skills list."
    }
  },
  "required": ["name"],
  "additionalProperties": false
}"#;

/// Maximum companion files listed when a skill folder holds extra files.
// PIN(2026-12-13): design value: keeps tool output bounded on large skill directories.
const MAX_COMPANION_FILES: usize = 200;

/// Maximum directory depth walked for companion files inside a skill folder.
// PIN(2026-12-13): design value: covers typical scripts/references trees while bounding recursion.
const MAX_COMPANION_DEPTH: usize = 16;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillArgs {
    name: String,
}

/// Loads a skill's `SKILL.md` body and lists companion files in its directory.
pub struct SkillTool {
    spec: ToolSpec,
    catalog: Arc<SkillCatalog>,
}

impl SkillTool {
    /// Builds the `skill` tool backed by `catalog`.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadToolName`] or [`ToolError::BadSchema`] if the built-in spec is invalid.
    pub fn new(catalog: Arc<SkillCatalog>) -> Result<Self, ToolError> {
        let spec = ToolSpec::new(SKILL_TOOL_NAME, SKILL_TOOL_DESCRIPTION, SKILL_SCHEMA)?;
        Ok(Self { spec, catalog })
    }
}

impl Tool for SkillTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: SkillArgs = parse_args(self.spec.name(), arguments)?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Skill { name: args.name }],
        ))
    }

    /// Reads the named skill's `SKILL.md` body and companion file list on a blocking thread.
    ///
    /// # Cancel safety
    ///
    /// Read-only. When `cancel` fires or the future is dropped, the blocking walk stops at its
    /// next check and no folder grant is applied.
    fn run<'a>(
        &'a self,
        plan: Plan,
        _cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let name = match plan.effects() {
                [Effect::Skill { name }] => name.clone(),
                _ => {
                    return Err(ToolError::BadArguments {
                        tool: SKILL_TOOL_NAME.to_owned(),
                        detail: "missing skill name in plan".to_owned(),
                    });
                }
            };
            let Some(skill) = self.catalog.get(&name).cloned() else {
                return Err(ToolError::Skill(SkillError::Unknown {
                    name,
                    known: self.catalog.known_names(),
                }));
            };
            let dir = skill.dir.clone();
            let skill_name = skill.name.as_str().to_owned();
            let text = blocking(cancel, move |stop| read_skill(&skill_name, &dir, stop)).await?;
            Ok(ToolOutput::new(text).with_grant_dir(skill.dir))
        })
    }
}

/// Reads `SKILL.md` (stripping front matter) and walks companion files through `beneath::Dir`.
fn read_skill(name: &str, dir: &Path, stop: &Stop) -> Result<String, ToolError> {
    stop.check()?;
    let unreadable = |detail: String| {
        ToolError::Skill(SkillError::Unreadable {
            name: name.to_owned(),
            detail,
        })
    };
    let root_text = dir
        .to_str()
        .ok_or_else(|| unreadable("skill path is not UTF-8".to_owned()))?;
    let held = Dir::root(root_text).map_err(|error| unreadable(error.to_string()))?;

    let opened = held
        .open(&[SKILL_FILE])
        .map_err(|error| unreadable(format!("cannot open {SKILL_FILE}: {error}")))?;
    let file = match opened {
        Opened::File { file, .. } => file,
        Opened::Dir => return Err(unreadable(format!("{SKILL_FILE} is a directory"))),
        Opened::Special(what) => return Err(unreadable(format!("{SKILL_FILE} is a {what}"))),
    };
    let mut bytes = Vec::new();
    file.take(SKILL_FILE_LIMIT.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| unreadable(format!("cannot read {SKILL_FILE}: {error}")))?;
    if u64::try_from(bytes.len()).is_ok_and(|len| len > SKILL_FILE_LIMIT) {
        return Err(unreadable(format!(
            "{SKILL_FILE} exceeds {SKILL_FILE_LIMIT} bytes"
        )));
    }
    let raw = String::from_utf8(bytes)
        .map_err(|error| unreadable(format!("{SKILL_FILE} is not UTF-8: {error}")))?;
    let parsed = frontmatter::parse(&raw).map_err(|error| unreadable(error.to_string()))?;

    let mut companions = Vec::new();
    let mut truncated = false;
    walk_companions(&held, dir, 0, stop, &mut companions, &mut truncated)?;
    crate::sort::ord(&mut companions);

    let mut out = parsed.body.trim_end_matches(['\r', '\n']).to_owned();
    if !companions.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str("Skill files (read-only):\n");
        for path in &companions {
            out.push_str("- ");
            out.push_str(path);
            out.push('\n');
        }
        if truncated {
            writeln!(
                out,
                "(more than {MAX_COMPANION_FILES} files; use `list` on {} to see the rest)",
                dir.display()
            )
            .map_err(|error| unreadable(error.to_string()))?;
        }
    }
    Ok(out)
}

/// Recursively collects regular companion files inside a skill folder without following symlinks.
fn walk_companions(
    dir: &Dir,
    prefix: &Path,
    depth: usize,
    stop: &Stop,
    out: &mut Vec<String>,
    truncated: &mut bool,
) -> Result<(), ToolError> {
    if depth > MAX_COMPANION_DEPTH {
        return Ok(());
    }
    stop.check()?;
    let Ok(entries) = dir.entries() else {
        return Ok(());
    };
    let mut items: Vec<(String, Kind)> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let Some(name) = entry.name.to_str() else {
            continue;
        };
        if name == ".git" || (depth == 0 && name == SKILL_FILE) {
            continue;
        }
        items.push((name.to_owned(), entry.kind));
    }
    crate::sort::by(&mut items, |a, b| a.0.cmp(&b.0));

    for (name, kind) in items {
        stop.check()?;
        let child_path: PathBuf = prefix.join(&name);
        match kind {
            Kind::File => {
                if out.len() >= MAX_COMPANION_FILES {
                    *truncated = true;
                    return Ok(());
                }
                if let Some(text) = child_path.to_str() {
                    out.push(text.to_owned());
                }
            }
            Kind::Dir => {
                if let Ok(sub) = dir.dir(&[name.as_str()]) {
                    walk_companions(&sub, &child_path, depth + 1, stop, out, truncated)?;
                    if *truncated {
                        return Ok(());
                    }
                }
            }
            Kind::Link | Kind::Special(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::skills::{SkillOrigin, SkillRoot};
    use crate::tools::shell::LocalExecutor;
    use crate::tools::{ApprovalGate, ApprovalMode, ApprovalPolicy, DenyAll, ModeSeat, Toolbox};
    use crate::workfolder::WorkFolder;

    fn scratch(tag: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tongs-skill-tool-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn tool_description_is_under_60_words() {
        let words = SKILL_TOOL_DESCRIPTION.split_whitespace().count();
        assert!(
            words < 60,
            "skill tool description must be under 60 words; got {words} words ({} bytes)",
            SKILL_TOOL_DESCRIPTION.len()
        );
    }

    #[tokio::test]
    async fn returns_body_and_companions_refuses_unknown_and_needs_no_approval_in_any_mode() {
        let base = scratch("exec");
        let work_dir = base.join("work");
        let skills_root = base.join("user-skills");
        let skill_dir = skills_root.join("audit");
        fs::create_dir_all(&work_dir).expect("mkdir work");
        fs::create_dir_all(skill_dir.join("refs")).expect("mkdir refs");
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: audit\ndescription: Audit code.\n---\n# Audit\n\nCheck error handling.\n",
        )
        .expect("write SKILL.md");
        fs::write(skill_dir.join("refs/rules.md"), "no unwrap\n").expect("write rules");

        let catalog = Arc::new(SkillCatalog::discover(&[SkillRoot {
            origin: SkillOrigin::User,
            label: "~/.agents/skills".to_owned(),
            path: skills_root,
            boundary: None,
        }]));
        let tool = Arc::new(SkillTool::new(Arc::clone(&catalog)).expect("build skill tool"));

        let work = WorkFolder::new([&work_dir]).expect("work folder");
        let mut registry =
            Toolbox::builtin_registry(crate::tools::SchemaSubset::BLOOMERY).expect("builtin");
        registry.register(tool).expect("register skill");

        // DenyAll approver guarantees the test fails if `skill` ever asks for approval.
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::Edits,
            ApprovalMode::Plan,
            ApprovalMode::All,
        ] {
            let seat = Arc::new(ModeSeat::new(crate::tools::AllPermit::Granted));
            seat.set(mode).expect("set mode");
            let gate = ApprovalGate::new(
                Arc::new(DenyAll::new("skill must not ask")),
                ApprovalPolicy::default(),
            )
            .with_mode(seat);
            let cx = ToolCx::new(work.clone(), Arc::new(LocalExecutor::default()));
            let toolbox = Toolbox::new(registry.clone(), cx, gate);
            let cancel = CancellationToken::new();

            let executed = toolbox
                .execute("skill", r#"{"name":"audit"}"#, &cancel)
                .await
                .unwrap_or_else(|err| panic!("skill must run without approval in {mode:?}: {err}"));
            assert!(
                executed
                    .output
                    .text()
                    .starts_with("# Audit\n\nCheck error handling."),
                "body returned without front matter: {:?}",
                executed.output.text()
            );
            assert!(
                !executed.output.text().contains("---"),
                "front matter stripped from output"
            );
            assert!(
                executed.output.text().contains("refs/rules.md"),
                "companion file listed: {:?}",
                executed.output.text()
            );
            assert_eq!(
                executed.output.grant_dir(),
                Some(catalog.listed[0].dir.as_path()),
                "output requests read-only grant of skill directory"
            );
        }

        // Unknown skill name returns a refusal listing the known names.
        let gate = ApprovalGate::new(
            Arc::new(DenyAll::new("skill must not ask")),
            ApprovalPolicy::default(),
        );
        let cx = ToolCx::new(work, Arc::new(LocalExecutor::default()));
        let toolbox = Toolbox::new(registry, cx, gate);
        let cancel = CancellationToken::new();
        let err = toolbox
            .execute("skill", r#"{"name":"nope"}"#, &cancel)
            .await
            .expect_err("unknown skill must fail");
        assert_eq!(err.name(), "unknown_skill", "error name is unknown_skill");
        assert!(
            err.for_model().contains("audit"),
            "unknown skill refusal lists known skill names: {}",
            err.for_model()
        );

        fs::remove_dir_all(base).expect("clean temp dir");
    }
}
