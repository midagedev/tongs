use std::io;
use std::path::Path;

use super::{Kept, SandboxError};

// PIN(2026-12-11): measured on macOS 26 with `sandbox-exec`: each line is one the probe battery needed
// or one the design's appendix B names; the Mach names are the two that user lookups and TLS trust evaluation asked for
// (`curl` over https fails with exit 60 without `com.apple.TrustEvaluationAgent`).
const HEAD: &str = "(version 1)
(deny default)
(allow process-exec)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow file-read*)
(allow sysctl-read)
(allow ipc-posix-sem)
(allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\") (global-name \"com.apple.TrustEvaluationAgent\"))
(allow network*)
";

const DEVICES: &str =
    "(allow file-write-data (require-all (path \"/dev/null\") (vnode-type CHARACTER-DEVICE)))
(allow file-write-data (regex #\"^/dev/fd/[0-9]+$\"))
";

#[derive(Clone, Copy, Debug)]
pub(super) struct Root<'a> {
    pub(super) path: &'a Path,
    pub(super) has_git: bool,
}

pub(super) fn profile(
    roots: &[Root<'_>],
    temp: Option<&Path>,
    kept: &[Kept],
) -> Result<String, SandboxError> {
    let mut text = String::from(HEAD);
    for folder in roots.iter().map(|root| root.path).chain(temp) {
        text.push_str("(allow file-write* (subpath ");
        text.push_str(&quote(folder)?);
        text.push_str("))\n");
    }
    text.push_str(DEVICES);
    for root in roots.iter().filter(|root| root.has_git) {
        let git = root.path.join(".git");
        text.push_str("(deny file-write* (subpath ");
        text.push_str(&quote(&git.join("hooks"))?);
        text.push_str("))\n(deny file-write* (literal ");
        text.push_str(&quote(&git.join("config"))?);
        text.push_str("))\n");
    }
    for place in kept {
        let (by, path) = match place {
            Kept::Config(path) => ("literal", path),
            Kept::State(path) => ("subpath", path),
        };
        text.push_str("(deny file-write* (");
        text.push_str(by);
        text.push(' ');
        text.push_str(&quote(path)?);
        text.push_str("))\n");
    }
    Ok(text)
}

pub(super) fn quote(path: &Path) -> Result<String, SandboxError> {
    let refused = |op| SandboxError::Apply {
        op,
        kind: io::ErrorKind::InvalidData,
    };
    let text = path
        .to_str()
        .ok_or_else(|| refused("write a path that is not UTF-8 into the profile"))?;
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if other.is_control() => {
                return Err(refused(
                    "write a path with a control character into the profile",
                ));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn a_plain_path_is_quoted_as_it_is() {
        assert_eq!(
            quote(Path::new("/work/a b")).as_deref(),
            Ok("\"/work/a b\"")
        );
    }

    #[test]
    fn a_double_quote_is_escaped() {
        assert_eq!(
            quote(Path::new("/work/a\"b")).as_deref(),
            Ok("\"/work/a\\\"b\"")
        );
    }

    #[test]
    fn a_backslash_is_escaped() {
        assert_eq!(
            quote(Path::new("/work/a\\b")).as_deref(),
            Ok("\"/work/a\\\\b\"")
        );
    }

    #[test]
    fn a_newline_is_escaped() {
        assert_eq!(
            quote(Path::new("/work/a\nb")).as_deref(),
            Ok("\"/work/a\\nb\"")
        );
    }

    #[test]
    fn a_return_and_a_tab_are_escaped() {
        assert_eq!(
            quote(Path::new("/work/a\rb\tc")).as_deref(),
            Ok("\"/work/a\\rb\\tc\"")
        );
    }

    #[test]
    fn a_backslash_before_a_quote_is_two_escapes_not_one() {
        assert_eq!(quote(Path::new("a\\\"b")).as_deref(), Ok("\"a\\\\\\\"b\""));
    }

    fn plain(path: &str) -> Root<'_> {
        Root {
            path: Path::new(path),
            has_git: false,
        }
    }

    #[test]
    fn a_path_that_ends_its_literal_stays_inside_it() {
        let evil = "/w\")) (allow file-write* (subpath \"/private/tmp";
        let text = profile(&[plain(evil)], None, &[]).unwrap_or_default();
        let rules = text
            .lines()
            .filter(|line| line.starts_with("(allow file-write* "))
            .count();
        assert_eq!(rules, 1, "the folder name stayed one literal:\n{text}");
        assert!(
            text.contains("(subpath \"/w\\\")) (allow file-write* (subpath \\\"/private/tmp\"))"),
            "{text}"
        );
    }

    #[test]
    fn other_control_characters_and_non_utf8_are_refused_by_name() {
        let control = quote(Path::new("/work/a\u{1b}b")).err().map(|e| e.name());
        assert_eq!(control, Some("sandbox_apply_failed"));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bytes = PathBuf::from(std::ffi::OsStr::from_bytes(b"/work/\xff"));
            let non_utf8 = quote(&bytes).err().map(|e| e.name());
            assert_eq!(non_utf8, Some("sandbox_apply_failed"));
        }
    }

    #[test]
    fn the_profile_denies_by_default_and_writes_only_in_the_folders_and_devices() {
        let text =
            profile(&[plain("/a"), plain("/b")], Some(Path::new("/t")), &[]).unwrap_or_default();
        assert!(text.starts_with("(version 1)\n(deny default)\n"), "{text}");
        let writes: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("file-write"))
            .collect();
        assert_eq!(
            writes,
            [
                "(allow file-write* (subpath \"/a\"))",
                "(allow file-write* (subpath \"/b\"))",
                "(allow file-write* (subpath \"/t\"))",
                "(allow file-write-data (require-all (path \"/dev/null\") (vnode-type CHARACTER-DEVICE)))",
                "(allow file-write-data (regex #\"^/dev/fd/[0-9]+$\"))",
            ]
        );
        assert!(
            !text.contains("(deny network"),
            "the network is not confined in R1:\n{text}"
        );
        assert!(text.contains("(allow network*)"), "{text}");
    }

    #[test]
    fn the_hooks_and_the_config_of_a_repository_at_a_root_are_denied_after_every_allow() {
        let with_git = Root {
            path: Path::new("/a b"),
            has_git: true,
        };
        let text =
            profile(&[with_git, plain("/c")], Some(Path::new("/t")), &[]).unwrap_or_default();
        let writes: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("file-write"))
            .collect();
        let denials: Vec<&str> = writes
            .iter()
            .copied()
            .filter(|line| line.starts_with("(deny "))
            .collect();
        assert_eq!(
            denials,
            [
                "(deny file-write* (subpath \"/a b/.git/hooks\"))",
                "(deny file-write* (literal \"/a b/.git/config\"))",
            ],
            "only the root that holds a repository is carved out:\n{text}"
        );
        assert!(
            writes.ends_with(&denials),
            "the denials are the last write rules, so they win:\n{text}"
        );
    }

    #[test]
    fn the_config_file_and_the_state_directory_in_a_root_are_denied_after_every_allow() {
        let kept = [
            Kept::Config(PathBuf::from("/a/tongs \"one\".json")),
            Kept::State(PathBuf::from("/a/.tongs")),
        ];
        let text = profile(&[plain("/a")], Some(Path::new("/t")), &kept).unwrap_or_default();
        let writes: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("file-write"))
            .collect();
        let denials: Vec<&str> = writes
            .iter()
            .copied()
            .filter(|line| line.starts_with("(deny "))
            .collect();
        assert_eq!(
            denials,
            [
                "(deny file-write* (literal \"/a/tongs \\\"one\\\".json\"))",
                "(deny file-write* (subpath \"/a/.tongs\"))",
            ],
            "a file by its name, a directory by its name and what is below it, and nothing else:\n{text}"
        );
        // WHY: the root's allow is the first write rule and the denials are the last, so a denial wins where both match.
        let first_allow = writes
            .iter()
            .position(|line| line.starts_with("(allow "))
            .unwrap_or_default();
        let first_deny = writes
            .iter()
            .position(|line| line.starts_with("(deny "))
            .unwrap_or_default();
        assert!(
            first_allow < first_deny && writes.ends_with(&denials),
            "the denials come after every allow:\n{text}"
        );
    }

    #[test]
    fn the_parentheses_balance() {
        let with_git = Root {
            path: Path::new("/a b/c"),
            has_git: true,
        };
        let kept = [
            Kept::Config(PathBuf::from("/a b/c/tongs.json")),
            Kept::State(PathBuf::from("/a b/c/state")),
        ];
        let text = profile(&[with_git], Some(Path::new("/t")), &kept).unwrap_or_default();
        let open = text.matches('(').count();
        let close = text.matches(')').count();
        assert_eq!(open, close, "{text}");
    }
}
