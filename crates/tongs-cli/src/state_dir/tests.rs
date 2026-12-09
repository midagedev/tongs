//! The state directory rule on each platform, with an environment the test writes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::{NoStateDir, Os, resolve};

/// An environment of `pairs`.
fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(*value))
    }
}

fn dir(os: Os, pairs: &[(&str, &str)]) -> Result<PathBuf, NoStateDir> {
    resolve(os, None, &env(pairs))
}

#[test]
fn the_flag_wins_over_every_variable_and_is_not_checked() {
    let vars = [("XDG_DATA_HOME", "/x"), ("HOME", "/h")];
    for os in [Os::Unix, Os::Macos, Os::Windows] {
        assert_eq!(
            resolve(os, Some(Path::new("rel/dir")), &env(&vars)),
            Ok(PathBuf::from("rel/dir")),
            "{os:?}: --state-dir is taken as given"
        );
    }
}

#[test]
fn unix_prefers_xdg_data_home_then_home() {
    assert_eq!(
        dir(Os::Unix, &[("XDG_DATA_HOME", "/data"), ("HOME", "/home/a")]),
        Ok(PathBuf::from("/data").join("tongs")),
        "XDG_DATA_HOME/tongs"
    );
    assert_eq!(
        dir(Os::Unix, &[("HOME", "/home/a")]),
        Ok(PathBuf::from("/home/a")
            .join(".local")
            .join("share")
            .join("tongs")),
        "HOME/.local/share/tongs"
    );
}

#[test]
fn macos_uses_application_support_under_home() {
    assert_eq!(
        dir(
            Os::Macos,
            &[("HOME", "/home/mac-user"), ("XDG_DATA_HOME", "/data")]
        ),
        Ok(PathBuf::from("/home/mac-user")
            .join("Library")
            .join("Application Support")
            .join("tongs")),
        "XDG_DATA_HOME is not read on macOS"
    );
}

#[test]
fn windows_uses_local_app_data() {
    let base = "C:\\Users\\a\\AppData\\Local";
    assert_eq!(
        dir(Os::Windows, &[("LOCALAPPDATA", base), ("HOME", "/h")]),
        Ok(PathBuf::from(base).join("tongs")),
        "%LOCALAPPDATA%\\tongs, HOME is not read"
    );
    for absolute in ["D:/data", "\\\\server\\share"] {
        assert!(
            dir(Os::Windows, &[("LOCALAPPDATA", absolute)]).is_ok(),
            "{absolute} is absolute on Windows"
        );
    }
}

#[test]
fn a_variable_that_is_unset_empty_or_relative_is_skipped_for_the_next() {
    assert_eq!(
        dir(Os::Unix, &[("XDG_DATA_HOME", ""), ("HOME", "/home/a")]),
        Ok(PathBuf::from("/home/a")
            .join(".local")
            .join("share")
            .join("tongs")),
        "empty is skipped"
    );
    assert_eq!(
        dir(
            Os::Unix,
            &[("XDG_DATA_HOME", "data/rel"), ("HOME", "/home/a")]
        ),
        Ok(PathBuf::from("/home/a")
            .join(".local")
            .join("share")
            .join("tongs")),
        "relative is skipped"
    );
    assert!(
        dir(Os::Windows, &[("LOCALAPPDATA", "/unix/style")]).is_err(),
        "a Unix path is not absolute on Windows"
    );
    assert!(
        dir(Os::Windows, &[("LOCALAPPDATA", "C:rel")]).is_err(),
        "a drive without a root is not absolute"
    );
    assert!(
        dir(Os::Unix, &[("HOME", "C:\\Users")]).is_err(),
        "a Windows path is not absolute on Unix"
    );
}

#[test]
fn nothing_usable_is_a_refusal_naming_the_variables_and_the_flag() {
    assert_eq!(
        dir(Os::Unix, &[]).unwrap_err().to_string(),
        "no_state_dir: XDG_DATA_HOME and HOME are unset, empty or not an absolute path, so there is no place for the journal — pass --state-dir DIR"
    );
    assert_eq!(
        dir(Os::Macos, &[("HOME", "")]).unwrap_err().to_string(),
        "no_state_dir: HOME is unset, empty or not an absolute path, so there is no place for the journal — pass --state-dir DIR"
    );
    assert!(
        dir(Os::Windows, &[])
            .unwrap_err()
            .to_string()
            .starts_with("no_state_dir: LOCALAPPDATA is unset"),
        "Windows names its one variable"
    );
}

#[test]
fn the_host_is_one_of_the_three() {
    let host = Os::host();
    assert!(
        matches!(host, Os::Unix | Os::Macos | Os::Windows),
        "{host:?}"
    );
    assert_eq!(
        host == Os::Macos,
        cfg!(target_os = "macos"),
        "macOS is the macOS build"
    );
    assert_eq!(
        host == Os::Windows,
        cfg!(windows),
        "Windows is the Windows build"
    );
}
