use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::{STARTER, init, load};
use crate::config::Error;
use crate::config::file::File;
use crate::config::path::Named;
use crate::state_dir::Os;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tongs-cli-config-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
        Self(dir)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // WHY: a leftover folder in the temp directory is harmless.
        fs::remove_dir_all(&self.0).ok();
    }
}

fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(*value))
    }
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn the_starter_is_valid_input_to_the_parser_and_has_a_default_that_is_an_engine() {
    let file =
        File::parse(STARTER, Path::new("starter.json")).unwrap_or_else(|error| panic!("{error}"));
    let default = file
        .default
        .as_ref()
        .unwrap_or_else(|| panic!("the starter has a default"));
    assert!(file.engines.contains_key(default.as_str()), "{default}");
    assert_eq!(file.engines.len(), 2, "a local engine and a hosted one");
    let local = file.engines.get("local");
    assert_eq!(
        local.and_then(|engine| engine.endpoint.as_deref()),
        Some("http://127.0.0.1:8080")
    );
    let hosted = file.engines.get("hosted");
    assert!(
        hosted.is_some_and(|engine| engine.key_env.is_some()),
        "the hosted engine shows key_env"
    );
    assert!(STARTER.ends_with("}\n"), "a text file ends in a line end");
}

#[test]
fn the_starter_gives_the_local_engine_a_floor_and_says_in_one_line_each_what_reuse_exclusive_and_context_want()
 {
    let file =
        File::parse(STARTER, Path::new("starter.json")).unwrap_or_else(|error| panic!("{error}"));
    let local = file
        .engines
        .get("local")
        .unwrap_or_else(|| panic!("the starter has a local engine"));
    assert_eq!(
        local.reuse.as_deref(),
        Some("live-append:1"),
        "the form both servers were measured to meet"
    );
    assert!(
        local.exclusive,
        "tongs is the only client of a local server"
    );
    assert_eq!(
        local.context, None,
        "left out: the chat reads the window from the server"
    );
    for key in ["context", "reuse", "exclusive"] {
        let lines: Vec<&str> = STARTER
            .lines()
            .filter(|line| line.trim_start().starts_with(&format!("// {key}:")))
            .collect();
        assert_eq!(lines.len(), 1, "one comment line for `{key}`: {lines:?}");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("llama-server") && line.contains("bloomery-serve")),
            "the line names both servers: {lines:?}"
        );
    }
    assert!(
        STARTER.contains("// \"context\": 16384,"),
        "the window's key is shown as a comment to uncomment"
    );
}

#[test]
fn a_file_the_platform_names_that_is_not_there_is_no_config() {
    let dir = Dir::new();
    let home = dir.0.to_string_lossy().into_owned();
    let loaded = load(Os::Unix, None, &env(&[("HOME", &home)])).unwrap_or_else(|e| panic!("{e}"));
    assert!(loaded.found().is_none(), "no file");
    let place = loaded
        .place()
        .unwrap_or_else(|| panic!("the place is still named"));
    assert_eq!(
        place.path,
        dir.0.join(".config").join("tongs").join("config.json")
    );
    assert_eq!(place.named, Named::Platform);
}

#[test]
fn a_machine_with_no_place_for_a_config_has_no_config() {
    let loaded = load(Os::Unix, None, &env(&[])).unwrap_or_else(|error| panic!("{error}"));
    assert!(loaded.place().is_none() && loaded.found().is_none());
}

#[test]
fn a_file_that_is_there_is_read_and_its_place_kept() {
    let dir = Dir::new();
    let path = dir.join("c.json");
    fs::write(&path, r#"{"theme": "light"}"#).unwrap_or_else(|error| panic!("{error}"));
    let loaded = load(Os::Unix, Some(&path), &env(&[])).unwrap_or_else(|e| panic!("{e}"));
    let (place, file) = loaded
        .found()
        .unwrap_or_else(|| panic!("the file was there"));
    assert_eq!(place.path, path);
    assert_eq!(file.theme.as_deref(), Some("light"));
}

#[test]
fn a_file_named_by_the_flag_or_the_variable_that_is_not_there_is_refused_and_not_skipped() {
    let dir = Dir::new();
    let missing = dir.join("typo.json");
    let by_flag = load(Os::Unix, Some(&missing), &env(&[])).unwrap_err();
    let Error::Unreadable { named, error, .. } = by_flag else {
        panic!("a named file that is not there");
    };
    assert_eq!(named, Named::Flag);
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    let path = missing.to_string_lossy().into_owned();
    let by_variable = load(Os::Unix, None, &env(&[("TONGS_CONFIG", &path)])).unwrap_err();
    let Error::Unreadable { named, .. } = by_variable else {
        panic!("a named variable file that is not there");
    };
    assert_eq!(named, Named::Variable);
}

#[test]
fn a_directory_where_the_file_should_be_is_unreadable_and_not_absent() {
    let dir = Dir::new();
    let error = load(Os::Unix, Some(&dir.0), &env(&[])).unwrap_err();
    assert!(matches!(error, Error::Unreadable { .. }), "{error}");
    let home = dir.0.to_string_lossy().into_owned();
    fs::create_dir_all(dir.0.join(".config").join("tongs").join("config.json"))
        .unwrap_or_else(|error| panic!("{error}"));
    let error = load(Os::Unix, None, &env(&[("HOME", &home)])).unwrap_err();
    assert!(
        matches!(
            error,
            Error::Unreadable {
                named: Named::Platform,
                ..
            }
        ),
        "only NotFound at the platform's place means no config: {error}"
    );
}

#[test]
fn a_file_that_is_not_utf8_names_the_offset() {
    let dir = Dir::new();
    let path = dir.join("c.json");
    fs::write(&path, [b'{', b'"', 0xff]).unwrap_or_else(|error| panic!("{error}"));
    let error = load(Os::Unix, Some(&path), &env(&[])).unwrap_err();
    let Error::NotUtf8 { valid_up_to, .. } = error else {
        panic!("a file that is not text");
    };
    assert_eq!(valid_up_to, 2);
}

#[test]
fn a_file_with_a_refusal_in_it_is_refused_with_its_path() {
    let dir = Dir::new();
    let path = dir.join("c.json");
    fs::write(&path, r#"{"engines": {"a": {"apikey": "x"}}}"#)
        .unwrap_or_else(|error| panic!("{error}"));
    let error = load(Os::Unix, Some(&path), &env(&[])).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&format!("{}: `engines.a.apikey`", path.display())),
        "{error}"
    );
}

#[test]
fn init_makes_the_folder_and_writes_the_starter_where_the_config_goes() {
    let dir = Dir::new();
    let home = dir.0.to_string_lossy().into_owned();
    let place = init(Os::Unix, None, &env(&[("HOME", &home)])).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        place.path,
        dir.0.join(".config").join("tongs").join("config.json")
    );
    assert_eq!(text(&place.path), STARTER);
    let loaded = load(Os::Unix, None, &env(&[("HOME", &home)])).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        loaded.found().is_some(),
        "a following load reads what init wrote"
    );
}

#[test]
fn init_never_writes_over_a_file_that_is_there() {
    let dir = Dir::new();
    let path = dir.join("c.json");
    fs::write(&path, "mine").unwrap_or_else(|error| panic!("{error}"));
    let error = init(Os::Unix, Some(&path), &env(&[])).unwrap_err();
    assert!(matches!(error, Error::Exists { .. }), "{error}");
    assert_eq!(text(&path), "mine", "the file is as it was");
}

#[test]
fn init_with_no_place_and_no_flag_says_so_and_writes_nothing() {
    let error = init(Os::Unix, None, &env(&[])).unwrap_err();
    assert!(matches!(error, Error::NoPlace(_)), "{error}");
}

#[test]
fn init_that_cannot_make_its_folder_is_a_write_error_naming_the_path() {
    let dir = Dir::new();
    let blocker = dir.join("file");
    fs::write(&blocker, "x").unwrap_or_else(|error| panic!("{error}"));
    let error = init(
        Os::Unix,
        Some(&blocker.join("sub").join("c.json")),
        &env(&[]),
    )
    .unwrap_err();
    let Error::Write { path, .. } = error else {
        panic!("a folder that cannot be made");
    };
    assert_eq!(path, blocker.join("sub").join("c.json"));
}

#[test]
fn the_folder_s_file_is_read_from_dot_tongs_and_one_that_is_not_there_is_no_file() {
    let dir = Dir::new();
    let none = env(&[]);
    let loaded = || {
        load(Os::Unix, None, &none)
            .unwrap_or_else(|error| panic!("{error}"))
            .in_folder(Some(&dir.0))
    };
    assert!(loaded().folder().is_none(), "no .tongs folder");
    fs::create_dir(dir.join(".tongs")).unwrap_or_else(|error| panic!("{error}"));
    assert!(loaded().folder().is_none(), "no file in it");
    let path = dir.join(".tongs/config.json");
    fs::write(&path, r#"{"max_turns": 4, "theme": "dark"}"#)
        .unwrap_or_else(|error| panic!("{error}"));
    let got = loaded();
    let folder = got.folder().unwrap_or_else(|| panic!("not read"));
    assert_eq!(folder.path, path);
    let read = folder.read.as_ref().unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(read.left, ["theme"]);
    assert_eq!(read.file.max_turns.map(std::num::NonZeroU32::get), Some(4));
    fs::write(&path, vec![b' '; 256 * 1024 + 1]).unwrap_or_else(|error| panic!("{error}"));
    let got = loaded();
    let why = got
        .folder()
        .and_then(|folder| folder.read.as_ref().err())
        .unwrap_or_else(|| panic!("a file over the cap was read"));
    assert!(why.contains("262145 bytes"), "{why}");
    fs::write(&path, [0xff, 0xfe]).unwrap_or_else(|error| panic!("{error}"));
    let got = loaded();
    let why = got
        .folder()
        .and_then(|folder| folder.read.as_ref().err())
        .unwrap_or_else(|| panic!("bytes that are not text were read"));
    assert!(why.contains("not UTF-8"), "{why}");
}

#[test]
fn a_config_file_named_by_hand_that_is_the_folder_s_own_is_read_once_as_the_user_s() {
    let dir = Dir::new();
    fs::create_dir(dir.join(".tongs")).unwrap_or_else(|error| panic!("{error}"));
    let path = dir.join(".tongs/config.json");
    fs::write(&path, r#"{"theme": "dark"}"#).unwrap_or_else(|error| panic!("{error}"));
    let none = env(&[]);
    let got = load(Os::Unix, Some(&path), &none)
        .unwrap_or_else(|error| panic!("{error}"))
        .in_folder(Some(&dir.0));
    assert!(got.folder().is_none());
    assert!(
        got.found()
            .is_some_and(|(_, file)| file.theme.as_deref() == Some("dark"))
    );
}

#[cfg(unix)]
#[test]
fn a_link_or_a_folder_at_the_folder_s_file_is_never_opened_and_the_row_says_so() {
    let dir = Dir::new();
    fs::create_dir(dir.join(".tongs")).unwrap_or_else(|error| panic!("{error}"));
    let path = dir.join(".tongs/config.json");
    let none = env(&[]);
    let why = || {
        let got = load(Os::Unix, None, &none)
            .unwrap_or_else(|error| panic!("{error}"))
            .in_folder(Some(&dir.0));
        got.folder()
            .and_then(|folder| folder.read.as_ref().err().cloned())
            .unwrap_or_else(|| panic!("it was read, or taken as absent"))
    };
    for target in ["/dev/zero", "/no/such/file"] {
        std::os::unix::fs::symlink(target, &path).unwrap_or_else(|error| panic!("{error}"));
        assert!(why().contains("not a regular file"), "{target}: {}", why());
        fs::remove_file(&path).unwrap_or_else(|error| panic!("{error}"));
    }
    let real = dir.join("real.json");
    fs::write(&real, r#"{"max_turns": 4}"#).unwrap_or_else(|error| panic!("{error}"));
    std::os::unix::fs::symlink(&real, &path).unwrap_or_else(|error| panic!("{error}"));
    assert!(
        why().contains("not a regular file"),
        "a link to a good file: {}",
        why()
    );
    fs::remove_file(&path).unwrap_or_else(|error| panic!("{error}"));
    fs::create_dir(&path).unwrap_or_else(|error| panic!("{error}"));
    assert!(why().contains("not a regular file"), "a folder: {}", why());
}
