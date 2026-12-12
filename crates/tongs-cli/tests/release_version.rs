#![cfg(test)]
//! Where the version `tongs --version` prints comes from, and that a release cannot carry the placeholder 0.0.0.
//!
//! The one source is `[workspace.package]`'s `version` in the root `Cargo.toml`: the binary reads it through
//! `CARGO_PKG_VERSION`, and the release scripts read the same line. These tests read the manifest as text, so a version
//! written into the binary by hand, or a script that reads another line, is a different number from the one here.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{DEADLINE, Res, tongs};

/// The root manifest, as the release scripts read it.
const MANIFEST: &str = include_str!("../../../Cargo.toml");
const PLAN: &str = include_str!("../../../tools/release/plan.sh");
const PACKAGE: &str = include_str!("../../../tools/release/package.sh");
const CHANGELOG_SECTION: &str = include_str!("../../../tools/release/changelog-section.sh");

/// The first `version = "..."` line of the manifest: `[workspace.package]`'s, which every crate inherits.
fn workspace_version() -> Res<&'static str> {
    MANIFEST
        .lines()
        .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
        .ok_or_else(|| "the root Cargo.toml has no `version = \"...\"` line".into())
}

#[tokio::test]
async fn the_version_line_is_the_workspace_manifest_s_and_is_not_the_placeholder() -> Res<()> {
    let version = workspace_version()?;
    assert_ne!(
        version, "0.0.0",
        "0.0.0 is the version of an unreleased tree; a binary that prints it was built from one"
    );
    assert_eq!(
        version,
        env!("CARGO_PKG_VERSION"),
        "the crate inherits the workspace's version, so the binary's constant is the manifest's line"
    );
    let ran = tongs(DEADLINE, &[OsStr::new("--version")], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        ran.stdout == format!("tongs {version}\n")
            || ran.stdout.starts_with(&format!("tongs {version} (")),
        "the line is `tongs {version}`, with the commit and target after it when the build names them: {:?}",
        ran.stdout
    );
    Ok(())
}

/// A tree of its own with `scripts` copied to `tools/release/`, a manifest of `version` and a changelog, in a
/// directory of the temporary one; removed when it drops.
struct Tree(PathBuf);

impl Tree {
    fn new(what: &str, version: &str, scripts: &[(&str, &str)]) -> Res<Self> {
        let root = std::env::temp_dir().join(format!(
            "tongs-release-version-{what}-{}",
            std::process::id()
        ));
        fs::remove_dir_all(&root).ok();
        fs::create_dir_all(root.join("tools/release"))?;
        fs::write(
            root.join("Cargo.toml"),
            format!("[workspace.package]\nversion = \"{version}\"\n"),
        )?;
        fs::write(
            root.join("CHANGELOG.md"),
            format!("## {version}\n\nA change.\n"),
        )?;
        for (name, text) in scripts {
            fs::write(root.join("tools/release").join(name), text)?;
        }
        Ok(Self(root))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// `bash tools/release/<script> <args>` in the tree: the exit code and the standard error.
    fn run(&self, script: &str, args: &[&str]) -> Res<(Option<i32>, String, String)> {
        let out = Command::new("bash")
            .arg(format!("tools/release/{script}"))
            .args(args)
            .current_dir(self.path())
            .env_remove("GITHUB_REF_TYPE")
            .env_remove("GITHUB_REF_NAME")
            .env_remove("GITHUB_OUTPUT")
            .output()?;
        Ok((
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ))
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn the_release_plan_refuses_the_placeholder_version_by_name_and_prints_a_real_one() -> Res<()> {
    let scripts = [
        ("plan.sh", PLAN),
        ("changelog-section.sh", CHANGELOG_SECTION),
    ];
    let real = Tree::new("plan-real", "0.1.0", &scripts)?;
    let (code, out, err) = real.run("plan.sh", &[])?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (Some(0), "version=0.1.0\n", ""),
        "control: the script prints the version of the manifest it is run in"
    );

    let placeholder = Tree::new("plan-zero", "0.0.0", &scripts)?;
    let (code, out, err) = placeholder.run("plan.sh", &[])?;
    assert_eq!(code, Some(65), "a manifest at 0.0.0 stops the plan: {err}");
    assert_eq!(out, "", "nothing is planned for the placeholder");
    assert!(
        err.starts_with("plan: Cargo.toml says 0.0.0"),
        "the refusal names the file and the version: {err}"
    );
    Ok(())
}

#[test]
fn the_package_script_refuses_the_placeholder_version_before_it_builds_anything() -> Res<()> {
    let scripts = [("package.sh", PACKAGE)];
    // Control: a real version gets past the version check and stops at the first file the tree lacks, so a refusal
    // below is the version's and not a script that cannot run here.
    let real = Tree::new("package-real", "0.1.0", &scripts)?;
    let (code, _, err) = real.run("package.sh", &["x86_64-unknown-linux-gnu"])?;
    assert_eq!(
        code,
        Some(66),
        "control: the script goes on to the files: {err}"
    );
    assert!(
        err.starts_with("package: LICENSE is not in the tree"),
        "control: it stops at the first file the tree lacks: {err}"
    );

    let placeholder = Tree::new("package-zero", "0.0.0", &scripts)?;
    let (code, out, err) = placeholder.run("package.sh", &["x86_64-unknown-linux-gnu"])?;
    assert_eq!(
        code,
        Some(65),
        "a manifest at 0.0.0 stops the package: {err}"
    );
    assert_eq!(out, "", "nothing is built for the placeholder");
    assert!(
        err.starts_with("package: Cargo.toml says 0.0.0"),
        "the refusal names the file and the version: {err}"
    );
    Ok(())
}
