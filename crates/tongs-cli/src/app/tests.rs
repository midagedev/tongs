//! The command up to the network: what it prints and the exit code it gives for everything that can be refused before
//! a server is asked anything. The runs against a server are in `tests/`.

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use super::{VERSION, execute};
use crate::exit::Exit;
use crate::state_dir::Os;

/// What one command wrote.
struct Ran {
    exit: Exit,
    out: String,
    err: String,
}

fn words(line: &str) -> Vec<OsString> {
    line.split_whitespace().map(OsString::from).collect()
}

fn run_with(line: &[OsString], vars: &[(&str, &str)]) -> Ran {
    let env = |name: &str| {
        vars.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(*value))
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = execute(line, &env, Os::Unix, &mut out, &mut err);
    Ran {
        exit,
        out: String::from_utf8_lossy(&out).into_owned(),
        err: String::from_utf8_lossy(&err).into_owned(),
    }
}

fn run(line: &str) -> Ran {
    run_with(&words(line), &[("HOME", "/home/test")])
}

/// A script file that is removed when it goes out of scope.
struct ScriptFile(PathBuf);

impl ScriptFile {
    fn new(text: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "tongs-cli-app-{}-{}.txt",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&path, text).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        Self(path)
    }

    fn path(&self) -> String {
        self.0.display().to_string()
    }
}

impl Drop for ScriptFile {
    fn drop(&mut self) {
        // A leftover file in the temp directory is harmless.
        fs::remove_file(&self.0).ok();
    }
}

#[test]
fn version_prints_one_line_and_exits_zero() {
    let ran = run("--version");
    assert_eq!(
        (ran.exit, ran.out.as_str(), ran.err.as_str()),
        (Exit::Ok, format!("tongs {VERSION}\n").as_str(), "")
    );
}

#[test]
fn help_goes_to_stdout_and_exits_zero() {
    for line in ["--help", "-h", "help", "run --help", "run -h"] {
        let ran = run(line);
        assert_eq!(ran.exit, Exit::Ok, "{line}");
        assert!(
            ran.out.contains("exit codes"),
            "{line}: the help is on stdout"
        );
        assert_eq!(ran.err, "", "{line}: nothing on stderr");
    }
}

#[test]
fn a_refusal_is_one_line_on_stderr_with_its_exit_code() {
    for (line, name, exit) in [
        ("", "no_command", Exit::Usage),
        ("fetch", "unknown_command", Exit::Usage),
        ("run --script x", "missing_flag", Exit::Usage),
    ] {
        let ran = run(line);
        assert_eq!(ran.exit, exit, "{line}");
        assert_eq!(ran.out, "", "{line}: nothing on stdout");
        assert!(
            ran.err.starts_with(&format!("tongs: {name}: ")),
            "{line}: {}",
            ran.err
        );
        assert_eq!(ran.err.lines().count(), 1, "{line}: one line: {}", ran.err);
    }
}

#[test]
fn a_missing_script_file_is_no_script_naming_the_path() {
    let ran = run("run --endpoint http://127.0.0.1:9 --script /nonexistent/dir/s.txt");
    assert_eq!(ran.exit, Exit::NoScript);
    assert!(
        ran.err
            .starts_with("tongs: no_script: cannot read /nonexistent/dir/s.txt"),
        "{}",
        ran.err
    );
    assert!(
        ran.err.contains("check the path given to --script"),
        "{}",
        ran.err
    );
}

#[test]
fn a_script_that_is_not_utf8_names_the_offset() {
    let file = ScriptFile::new("");
    fs::write(&file.0, [b'u', b's', b'e', b'r', b' ', 0xff])
        .unwrap_or_else(|error| panic!("{error}"));
    let ran = run(&format!(
        "run --endpoint http://127.0.0.1:9 --script {}",
        file.path()
    ));
    assert_eq!(ran.exit, Exit::BadScript);
    assert!(
        ran.err.contains("script_not_utf8") && ran.err.contains("offset 5"),
        "{}",
        ran.err
    );
}

#[test]
fn a_script_typo_names_the_file_the_line_and_what_to_type_before_the_network_is_touched() {
    let file = ScriptFile::new("# a comment\nuser hello\nusre again\n");
    // The endpoint is a closed port: if the network were touched first, this would be `unavailable`.
    let ran = run(&format!(
        "run --endpoint http://127.0.0.1:9 --script {}",
        file.path()
    ));
    assert_eq!(ran.exit, Exit::BadScript);
    let text = ran.err.trim_end();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(
        text.starts_with(&format!(
            "tongs: unknown_directive: {} line 3: ",
            file.path()
        )),
        "{text}"
    );
    assert!(text.contains("usre") && text.contains(" — "), "{text}");
}

#[test]
fn a_bad_reuse_spec_is_a_usage_error_naming_the_flag() {
    let file = ScriptFile::new("user hi\n");
    let ran = run(&format!(
        "run --endpoint http://127.0.0.1:9 --script {} --reuse sticky",
        file.path()
    ));
    assert_eq!(ran.exit, Exit::Usage);
    assert!(
        ran.err
            .starts_with("tongs: unknown_reuse: --reuse `sticky`"),
        "{}",
        ran.err
    );
    assert!(
        ran.err.contains("live-append:SLACK"),
        "it lists the forms: {}",
        ran.err
    );
}

#[test]
fn a_key_variable_that_is_unset_or_empty_is_a_config_error_naming_it() {
    let file = ScriptFile::new("user hi\n");
    let line = words(&format!(
        "run --endpoint http://127.0.0.1:9 --script {} --key-env TONGS_TEST_KEY",
        file.path()
    ));
    for vars in [
        &[("HOME", "/h")][..],
        &[("HOME", "/h"), ("TONGS_TEST_KEY", "")][..],
    ] {
        let ran = run_with(&line, vars);
        assert_eq!(ran.exit, Exit::Config, "{vars:?}");
        assert!(
            ran.err
                .starts_with("tongs: key_env_unset: $TONGS_TEST_KEY is unset or empty"),
            "{}",
            ran.err
        );
    }
}

#[test]
fn a_key_that_cannot_be_a_token_is_refused_without_printing_it() {
    let file = ScriptFile::new("user hi\n");
    let line = words(&format!(
        "run --endpoint http://127.0.0.1:9 --script {} --key-env TONGS_TEST_KEY",
        file.path()
    ));
    let secret = "sk-secret\nvalue";
    let ran = run_with(&line, &[("HOME", "/h"), ("TONGS_TEST_KEY", secret)]);
    assert_eq!(ran.exit, Exit::Config);
    assert!(
        ran.err
            .starts_with("tongs: bad_key: the value of $TONGS_TEST_KEY is not usable"),
        "{}",
        ran.err
    );
    assert!(
        !ran.err.contains("sk-secret"),
        "the key is never written: {}",
        ran.err
    );
}

#[test]
fn a_bad_endpoint_is_refused_naming_the_flag() {
    let file = ScriptFile::new("user hi\n");
    for endpoint in ["nonsense", "ftp://h:1", "http://"] {
        let ran = run(&format!(
            "run --endpoint {endpoint} --script {}",
            file.path()
        ));
        assert_eq!(ran.exit, Exit::Usage, "{endpoint}");
        assert!(
            ran.err.starts_with("tongs: bad_endpoint: --endpoint "),
            "{endpoint}: {}",
            ran.err
        );
        assert!(
            ran.err.contains("http://127.0.0.1:8080"),
            "{endpoint}: it shows a URL that works: {}",
            ran.err
        );
    }
}

#[test]
fn no_state_dir_is_a_config_error_naming_the_variables_and_the_flag() {
    let file = ScriptFile::new("user hi\n");
    let line = words(&format!(
        "run --endpoint http://127.0.0.1:9 --script {}",
        file.path()
    ));
    let ran = run_with(&line, &[]);
    assert_eq!(ran.exit, Exit::Config);
    assert!(
        ran.err
            .starts_with("tongs: no_state_dir: XDG_DATA_HOME and HOME are unset"),
        "{}",
        ran.err
    );
    assert!(ran.err.contains("--state-dir DIR"), "{}", ran.err);
}
