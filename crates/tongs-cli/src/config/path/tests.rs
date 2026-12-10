//! The config file's place on each platform, with an environment the test writes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::{Named, NoPlace, Os, Place, resolve};

/// An environment of `pairs`.
fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(*value))
    }
}

fn place(os: Os, pairs: &[(&str, &str)]) -> Result<Place, NoPlace> {
    resolve(os, None, &env(pairs))
}

fn found(path: PathBuf, named: Named) -> Place {
    Place { path, named }
}

#[test]
fn the_flag_wins_over_the_variable_and_is_not_checked() {
    let vars = [
        ("TONGS_CONFIG", "/v/c.json"),
        ("XDG_CONFIG_HOME", "/x"),
        ("HOME", "/h"),
    ];
    for os in [Os::Unix, Os::Macos, Os::Windows] {
        assert_eq!(
            resolve(os, Some(Path::new("rel/c.json")), &env(&vars)),
            Ok(found(PathBuf::from("rel/c.json"), Named::Flag)),
            "{os:?}: --config is taken as given"
        );
    }
}

#[test]
fn the_variable_wins_over_the_platform_and_is_taken_as_given() {
    let vars = [
        ("TONGS_CONFIG", "rel/c.json"),
        ("XDG_CONFIG_HOME", "/x"),
        ("HOME", "/h"),
    ];
    for os in [Os::Unix, Os::Macos, Os::Windows] {
        assert_eq!(
            place(os, &vars),
            Ok(found(PathBuf::from("rel/c.json"), Named::Variable)),
            "{os:?}: a path a person typed is theirs, relative or not"
        );
    }
    assert_eq!(
        place(Os::Unix, &[("TONGS_CONFIG", ""), ("HOME", "/h")]).map(|place| place.named),
        Ok(Named::Platform),
        "an empty variable names nothing"
    );
}

#[test]
fn unix_prefers_xdg_config_home_then_home() {
    assert_eq!(
        place(
            Os::Unix,
            &[("XDG_CONFIG_HOME", "/conf"), ("HOME", "/home/a")]
        ),
        Ok(found(
            PathBuf::from("/conf").join("tongs").join("config.json"),
            Named::Platform
        )),
        "XDG_CONFIG_HOME/tongs/config.json"
    );
    assert_eq!(
        place(Os::Unix, &[("HOME", "/home/a")]),
        Ok(found(
            PathBuf::from("/home/a")
                .join(".config")
                .join("tongs")
                .join("config.json"),
            Named::Platform
        )),
        "HOME/.config/tongs/config.json"
    );
}

#[test]
fn macos_keeps_the_unix_rule_and_not_application_support() {
    assert_eq!(
        place(
            Os::Macos,
            &[("XDG_CONFIG_HOME", "/conf"), ("HOME", "/Users/a")]
        ),
        Ok(found(
            PathBuf::from("/conf").join("tongs").join("config.json"),
            Named::Platform
        )),
        "XDG_CONFIG_HOME is read on macOS"
    );
    assert_eq!(
        place(Os::Macos, &[("HOME", "/Users/a")]),
        Ok(found(
            PathBuf::from("/Users/a")
                .join(".config")
                .join("tongs")
                .join("config.json"),
            Named::Platform
        )),
        "$HOME/.config, not Library/Application Support"
    );
}

#[test]
fn windows_uses_app_data() {
    let base = "C:\\Users\\a\\AppData\\Roaming";
    assert_eq!(
        place(Os::Windows, &[("APPDATA", base), ("HOME", "/h")]),
        Ok(found(
            PathBuf::from(base).join("tongs").join("config.json"),
            Named::Platform
        )),
        "%APPDATA%\\tongs\\config.json, HOME is not read"
    );
}

#[test]
fn a_platform_variable_that_is_unset_empty_or_relative_is_skipped_for_the_next() {
    let home = Ok(found(
        PathBuf::from("/home/a")
            .join(".config")
            .join("tongs")
            .join("config.json"),
        Named::Platform,
    ));
    assert_eq!(
        place(Os::Unix, &[("XDG_CONFIG_HOME", ""), ("HOME", "/home/a")]),
        home,
        "empty is skipped"
    );
    assert_eq!(
        place(
            Os::Unix,
            &[("XDG_CONFIG_HOME", "conf/rel"), ("HOME", "/home/a")]
        ),
        home,
        "relative is skipped"
    );
    assert!(
        place(Os::Windows, &[("APPDATA", "/unix/style")]).is_err(),
        "a Unix path is not absolute on Windows"
    );
}

#[test]
fn a_file_named_by_hand_is_by_hand_and_the_platforms_is_not() {
    let by = |named| Place {
        path: PathBuf::new(),
        named,
    };
    assert!(by(Named::Flag).by_hand(), "--config");
    assert!(by(Named::Variable).by_hand(), "$TONGS_CONFIG");
    assert!(!by(Named::Platform).by_hand(), "the platform's place");
}

#[test]
fn nothing_usable_is_a_refusal_naming_the_variables_and_the_flag() {
    assert_eq!(
        place(Os::Unix, &[]).unwrap_err().to_string(),
        "no_config_path: TONGS_CONFIG is not set, and XDG_CONFIG_HOME and HOME are unset, empty or not an absolute path, so there is no place for the config file — pass --config FILE"
    );
    assert_eq!(
        place(Os::Windows, &[("APPDATA", "")])
            .unwrap_err()
            .to_string(),
        "no_config_path: TONGS_CONFIG is not set, and APPDATA is unset, empty or not an absolute path, so there is no place for the config file — pass --config FILE"
    );
}
