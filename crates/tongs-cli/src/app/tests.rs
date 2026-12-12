//! The command up to the network: what it prints and the exit code it gives for everything that can be refused before
//! a server is asked anything. The runs against a server are in `tests/`.

pub(crate) mod dir;

use std::cell::Cell;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use tongs_core::store::Holder;
use tongs_core::tools::{HeldEnv, Kept};

use self::dir::TempDir;
use super::current::Current;
use super::input::{Input, STDIN_LIMIT};
use super::project::NAME;
use super::{
    BUILD, Here, Process, VERSION, execute, execute_with, kept_of, sandbox_refusal, version_line,
};
use crate::args::Attached;
use crate::exit::Exit;
use crate::failure::Failure;
use crate::printed::Stdout;
use crate::state_dir::Os;

/// What one command wrote.
struct Ran {
    exit: Exit,
    out: String,
    err: String,
}

/// The process the tests run as: Linux's rules, and a holder that is the same on every run.
fn process() -> Process {
    Process::new(
        Os::Unix,
        Holder::fixed(1),
        Attached::Elsewhere,
        Stdout::Elsewhere,
        HeldEnv::default(),
    )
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
    // The command's current directory is a new empty folder, never the folder the test binary was started in.
    let folder = TempDir::new("run-here");
    let here = || Ok(folder.path().to_path_buf());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = execute(line, &env, &here, &process(), &mut out, &mut err);
    Ran {
        exit,
        out: String::from_utf8_lossy(&out).into_owned(),
        err: String::from_utf8_lossy(&err).into_owned(),
    }
}

fn run(line: &str) -> Ran {
    run_with(&words(line), &[("HOME", "/home/test")])
}

/// `line` (split at blanks) run with `input` as its standard input and a new empty folder as its current directory;
/// `extra` more arguments are added whole.
fn run_input(line: &str, extra: &[&str], input: Input<'_>) -> Ran {
    let folder = TempDir::new("input-here");
    run_input_in(line, extra, input, &|| Ok(folder.path().to_path_buf()))
}

/// [`run_input`] with the current directory `here` gives.
fn run_input_in(line: &str, extra: &[&str], input: Input<'_>, here: Here<'_>) -> Ran {
    let mut arguments = words(line);
    arguments.extend(extra.iter().map(OsString::from));
    let env = |name: &str| (name == "HOME").then(|| OsString::from("/home/test"));
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = execute_with(
        &arguments,
        &env,
        here,
        &process(),
        input,
        &mut out,
        &mut err,
    );
    Ran {
        exit,
        out: String::from_utf8_lossy(&out).into_owned(),
        err: String::from_utf8_lossy(&err).into_owned(),
    }
}

/// A standard input that holds `bytes`.
fn piped(bytes: &[u8]) -> Input<'_> {
    Input::Piped(Box::new(bytes))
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
        (Exit::Ok, version_line(VERSION, BUILD).as_str(), "")
    );
}

#[test]
fn the_version_line_names_the_commit_and_the_target_only_together() {
    assert_eq!(
        version_line("0.1.0", Some(("0123abcde", "aarch64-unknown-linux-gnu"))),
        "tongs 0.1.0 (0123abcde aarch64-unknown-linux-gnu)\n",
        "a build that names its commit says which commit and which target"
    );
    assert_eq!(
        version_line("0.1.0", None),
        "tongs 0.1.0\n",
        "a build that cannot name its commit is the bare version, never a placeholder"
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
        ("run", "nothing_to_run", Exit::Usage),
        (
            "run --endpoint http://127.0.0.1:9",
            "nothing_to_run",
            Exit::Usage,
        ),
        (
            "run --endpoint http://127.0.0.1:9 --script x -p y",
            "conflicting_flags",
            Exit::Usage,
        ),
        ("chat --continue --new", "conflicting_flags", Exit::Usage),
        ("chat -c --session 0a", "conflicting_flags", Exit::Usage),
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

/// A script and a config file of `config` text, and the `run` line that reads both with the flags `more`.
fn with_config(config: &str, more: &str) -> (ScriptFile, ScriptFile, Vec<OsString>) {
    let (script, file) = (ScriptFile::new("user hi\n"), ScriptFile::new(config));
    let line = words(&format!(
        "run --script {} --config {} {more}",
        script.path(),
        file.path()
    ));
    (script, file, line)
}

#[test]
fn a_value_from_the_config_file_is_refused_naming_its_key_and_the_file() {
    let (_script, file, line) = with_config(
        r#"{"default": "e", "engines": {"e": {"endpoint": "nonsense"}}}"#,
        "",
    );
    let ran = run_with(&line, &[("HOME", "/h")]);
    assert_eq!(ran.exit, Exit::Usage);
    assert!(
        ran.err
            .starts_with("tongs: bad_endpoint: engines.e.endpoint nonsense"),
        "{}",
        ran.err
    );
    assert!(
        ran.err.contains(&format!("(in {})", file.path())),
        "{}",
        ran.err
    );
    let (_script, _file, line) = with_config(
        r#"{"default": "e", "engines": {"e": {"endpoint": "http://127.0.0.1:9", "reuse": "nonsense"}}}"#,
        "",
    );
    let ran = run_with(&line, &[("HOME", "/h")]);
    assert_eq!(ran.exit, Exit::Usage);
    assert!(
        ran.err.contains("engines.e.reuse `nonsense`"),
        "{}",
        ran.err
    );
}

#[test]
fn the_key_of_the_chosen_engine_is_read_and_a_missing_one_names_the_config_key() {
    let (_script, file, line) = with_config(
        r#"{"default": "e", "engines": {"e": {"endpoint": "http://127.0.0.1:9", "key_env": "TONGS_TEST_KEY"}}}"#,
        "",
    );
    let ran = run_with(&line, &[("HOME", "/h")]);
    assert_eq!(ran.exit, Exit::Config);
    assert!(
        ran.err
            .starts_with("tongs: key_env_unset: $TONGS_TEST_KEY is unset or empty"),
        "{}",
        ran.err
    );
    assert!(
        ran.err.contains("engines.e.key_env") && ran.err.contains(&file.path()),
        "{}",
        ran.err
    );
    assert!(
        !ran.err.contains("--key-env"),
        "the flag is not what to change: {}",
        ran.err
    );
}

#[test]
fn an_address_by_hand_does_not_ask_for_the_default_engines_key() {
    // `--endpoint` is not reachable, so the run goes as far as the connection: past every check this file makes.
    let (_script, _file, line) = with_config(
        r#"{"default": "e", "engines": {"e": {"endpoint": "http://127.0.0.1:9", "key_env": "TONGS_TEST_KEY"}}}"#,
        "--endpoint http://127.0.0.1:9 --state-dir /nonexistent/state",
    );
    let ran = run_with(&line, &[("HOME", "/h")]);
    assert!(
        ran.err.starts_with("tongs: connect: "),
        "the run is past the key and refused where the server is asked: {}",
        ran.err
    );
    let by_variable = with_config(
        r#"{"default": "e", "engines": {"e": {"endpoint": "http://127.0.0.1:9", "key_env": "TONGS_TEST_KEY"}}}"#,
        "--state-dir /nonexistent/state",
    );
    let ran = run_with(
        &by_variable.2,
        &[("HOME", "/h"), ("TONGS_ENDPOINT", "http://127.0.0.1:9")],
    );
    assert!(ran.err.starts_with("tongs: connect: "), "{}", ran.err);
}

#[test]
fn a_bad_endpoint_variable_is_refused_naming_the_variable() {
    let file = ScriptFile::new("user hi\n");
    let line = words(&format!("run --script {}", file.path()));
    let ran = run_with(&line, &[("HOME", "/h"), ("TONGS_ENDPOINT", "nonsense")]);
    assert_eq!(ran.exit, Exit::Usage);
    assert!(
        ran.err
            .starts_with("tongs: bad_endpoint: $TONGS_ENDPOINT nonsense"),
        "{}",
        ran.err
    );
}

#[test]
fn a_run_with_no_address_anywhere_is_the_missing_flag_refusal_before_the_script_is_read() {
    let ran = run("run --script /nonexistent/s.txt");
    assert_eq!(ran.exit, Exit::Usage);
    assert!(
        ran.err.starts_with("tongs: missing_flag: --endpoint"),
        "{}",
        ran.err
    );
}

#[test]
fn a_config_refusal_is_exit_78_and_one_line_for_every_verb_that_reads_the_file() {
    let file = ScriptFile::new(r#"{"engines": {"a": {"apikey": "x"}}}"#);
    for verb in [
        "config",
        "run --endpoint http://127.0.0.1:9 --script /s.txt",
    ] {
        let line = words(&format!("{verb} --config {}", file.path()));
        let ran = run_with(&line, &[("HOME", "/h")]);
        assert_eq!(ran.exit, Exit::Config, "{verb}");
        assert_eq!(ran.out, "", "{verb}");
        assert!(
            ran.err.starts_with("tongs: config_unknown_key: ") && ran.err.lines().count() == 1,
            "{verb}: {}",
            ran.err
        );
    }
}

#[test]
fn tongs_config_prints_to_stdout_and_exits_zero_with_no_file() {
    let ran = run("config");
    assert_eq!(ran.exit, Exit::Ok);
    assert_eq!(ran.err, "");
    assert!(
        ran.out.starts_with(
            "config_path /home/test/.config/tongs/config.json\nconfig_file absent\nengine -\n"
        ),
        "{}",
        ran.out
    );
}

/// A closed port: a run that reached it would be `unavailable`, so a refusal before it was made before the network.
const CLOSED: &str = "run --endpoint http://127.0.0.1:9";

#[test]
fn an_empty_prompt_is_a_usage_error_before_the_network_whether_or_not_a_pipe_is_there() {
    for input in [Input::Terminal, piped(b""), piped(b"  \n")] {
        let ran = run_input(CLOSED, &["-p", ""], input);
        assert_eq!(ran.exit, Exit::Usage, "{}", ran.err);
        assert!(ran.err.starts_with("tongs: empty_prompt: "), "{}", ran.err);
        assert_eq!(ran.out, "");
    }
}

#[test]
fn a_piped_input_that_is_too_large_or_not_utf8_is_refused_by_name_before_the_network() {
    let over = vec![b'a'; usize::try_from(STDIN_LIMIT).unwrap_or(usize::MAX) + 1];
    let ran = run_input(CLOSED, &["-p", "review"], piped(&over));
    assert_eq!(ran.exit, Exit::BadScript);
    assert!(
        ran.err.starts_with("tongs: stdin_too_large: "),
        "{}",
        ran.err
    );
    let ran = run_input(CLOSED, &["--prompt", "review"], piped(&[b'a', 0xff]));
    assert_eq!(ran.exit, Exit::BadScript);
    assert!(
        ran.err.starts_with("tongs: stdin_not_utf8: ") && ran.err.contains("offset 1"),
        "{}",
        ran.err
    );
}

#[test]
fn a_prompt_with_a_good_pipe_goes_on_to_the_network() {
    // The folder is the test's own and holds no project file: what the prompt reads is what the test made.
    let folder = TempDir::new("prompt-pipe");
    for input in [Input::Terminal, piped(b""), piped(b"diff text")] {
        let ran = run_input_in(
            CLOSED,
            &["-p", "review this", "--state-dir", "/nonexistent/state"],
            input,
            &|| Ok(folder.path().to_path_buf()),
        );
        assert!(
            ran.err.starts_with("tongs: connect: "),
            "the run is past the prompt and refused where the server is asked: {}",
            ran.err
        );
    }
}

/// `run --endpoint <closed port> --state-dir <none>` with `more`, in the folder `here` gives; the closed port makes a
/// run that got past every refusal end in `connect`.
fn run_closed(more: &[&str], here: Here<'_>) -> Ran {
    run_input_in(
        CLOSED,
        &[&["--state-dir", "/nonexistent/state"][..], more].concat(),
        Input::Terminal,
        here,
    )
}

#[test]
fn a_script_run_asks_for_the_current_directory_once_only_to_record_it_and_reads_nothing_from_it() {
    // A script run does not read the project file (the first-hour review, 2026-12-10), so its request does not depend
    // on the folder. Since 2026-12-10 (a session belongs to the folder it was started in) every run asks for the folder
    // once, to record it in the session's header: a folder that holds a file a prompt would refuse, and a counter of the
    // times the folder is asked for, show that it is asked for once a run and that nothing is read from it.
    let folder = TempDir::new("script-folder");
    folder.write(NAME, vec![b'a'; 40_000]);
    let asked = Cell::new(0_u32);
    let here = || {
        asked.set(asked.get() + 1);
        Ok(folder.path().to_path_buf())
    };
    let script = ScriptFile::new("user hi\n");
    let path = script.path();
    for more in [
        vec!["--script", path.as_str()],
        vec!["--script", path.as_str(), "--no-project-file"],
    ] {
        let ran = run_closed(&more, &here);
        assert!(
            ran.err.starts_with("tongs: connect: "),
            "the script is run with the folder's oversized file unread: {}",
            ran.err
        );
    }
    assert_eq!(asked.get(), 2, "the folder was asked for once a run");
}

#[test]
fn a_prompt_reads_the_folders_project_file_and_refuses_one_it_cannot_use_before_the_network() {
    let folder = TempDir::new("prompt-folder");
    folder.write(NAME, vec![b'a'; 40_000]);
    let asked = Cell::new(0_u32);
    let here = || {
        asked.set(asked.get() + 1);
        Ok(folder.path().to_path_buf())
    };
    let ran = run_closed(&["-p", "hi"], &here);
    assert_eq!(ran.exit, Exit::Config, "{}", ran.err);
    assert!(
        ran.err.starts_with("tongs: project_file_too_large: "),
        "{}",
        ran.err
    );
    assert_eq!(asked.get(), 1, "the folder was asked for once");
    let ran = run_closed(&["-p", "hi", "--no-project-file"], &here);
    assert!(
        ran.err.starts_with("tongs: connect: "),
        "with the switch the file is not looked at: {}",
        ran.err
    );
    assert_eq!(
        asked.get(),
        2,
        "and the folder is asked for once more, only to be recorded, whose file nothing looks at"
    );
}

#[cfg(unix)]
#[test]
fn a_prompt_in_a_folder_whose_project_file_is_a_link_to_nothing_is_refused_by_name() {
    let folder = TempDir::new("prompt-dangling");
    std::os::unix::fs::symlink("CLAUDE.md", folder.path().join(NAME))
        .unwrap_or_else(|error| panic!("symlink: {error}"));
    let ran = run_closed(&["-p", "hi"], &|| Ok(folder.path().to_path_buf()));
    assert_eq!(ran.exit, Exit::Config, "{}", ran.err);
    assert!(
        ran.err.starts_with("tongs: project_file_dangling_link: ") && ran.err.contains("CLAUDE.md"),
        "{}",
        ran.err
    );
}

#[test]
fn a_prompt_whose_current_directory_cannot_be_read_says_so_and_a_script_does_not_care() {
    let nowhere =
        || -> io::Result<PathBuf> { Err(io::Error::other("the test's directory is gone")) };
    let ran = run_closed(&["-p", "hi"], &nowhere);
    assert_eq!(ran.exit, Exit::Config, "{}", ran.err);
    assert!(
        ran.err.starts_with("tongs: no_work_folder: "),
        "{}",
        ran.err
    );
    let script = ScriptFile::new("user hi\n");
    let path = script.path();
    let ran = run_closed(&["--script", path.as_str()], &nowhere);
    assert!(
        ran.err.starts_with("tongs: connect: "),
        "a script that has no use for the folder runs where it cannot be read, and records none: {}",
        ran.err
    );
}

#[test]
fn a_run_with_work_folder_asked_by_name_on_a_machine_that_cannot_enforce_does_not_start() {
    use tongs_core::tools::{Engine, Probe, Sandbox, SandboxChoice, Unavailable};

    let cannot = Probe::unavailable(Unavailable::KernelTooOld { abi: 2 });
    let works = Probe::ready(Engine::Landlock { abi: 3 });
    let nothing = || Vec::new();
    let refused = sandbox_refusal(
        SandboxChoice::Named(Sandbox::WorkFolder),
        || cannot.clone(),
        nothing,
    )
    .expect_err("nothing runs unconfined on a level asked for by name");
    assert!(
        matches!(
            refused,
            Failure::SandboxRun(Unavailable::KernelTooOld { abi: 2 })
        ),
        "{refused:?}"
    );
    assert_eq!(refused.exit(), Exit::Config);
    let text = refused.to_string();
    assert!(
        text.starts_with(
            "sandbox_kernel_too_old: Landlock ABI 2 cannot confine truncate; Linux 6.2 or later — work-folder was asked for by name, so no command may run unconfined and the run does not start; "
        ),
        "{text}"
    );
    // Nothing asked, or `off`, is no refusal and asks nothing of the machine or of the folder.
    for choice in [SandboxChoice::Default, SandboxChoice::Named(Sandbox::Off)] {
        sandbox_refusal(
            choice,
            || -> Probe { panic!("the machine is not asked for a level that was not named") },
            || -> Vec<Kept> {
                panic!("the folder is not looked at for a level that was not named")
            },
        )
        .expect("no refusal");
    }
    sandbox_refusal(
        SandboxChoice::Named(Sandbox::WorkFolder),
        || works.clone(),
        nothing,
    )
    .expect("the machine enforces it");
}

#[cfg(target_os = "linux")]
#[test]
fn a_run_with_work_folder_asked_by_name_is_refused_by_a_place_of_tongs_s_own_inside_the_folder() {
    use std::path::PathBuf;
    use tongs_core::tools::{Engine, Probe, Sandbox, SandboxChoice, Unavailable};

    let works = Probe::ready(Engine::Landlock { abi: 8 });
    let kept = [Kept::Config(PathBuf::from("/w/tongs.json"))];
    let refused = sandbox_refusal(
        SandboxChoice::Named(Sandbox::WorkFolder),
        || works.clone(),
        || kept.to_vec(),
    )
    .expect_err("on Linux no engine keeps a place inside the work folder read-only");
    assert!(
        matches!(
            refused,
            Failure::SandboxRun(Unavailable::ProtectedInsideWriteRoot {
                place: Kept::Config(_)
            })
        ),
        "{refused:?}"
    );
    assert_eq!(refused.exit(), Exit::Config);
    let text = refused.to_string();
    assert!(
        text.starts_with(
            "sandbox_protected_inside_write_root: the tongs config file lies inside the work folder (/w/tongs.json), which a command may write, and Landlock cannot make it read-only there — work-folder was asked for by name, so no command may run unconfined and the run does not start; "
        ),
        "{text}"
    );
    // The key unset: the place is no refusal, as a chat's commands run.
    sandbox_refusal(SandboxChoice::Default, || works.clone(), || kept.to_vec())
        .expect("nothing was asked for by name");
}

#[cfg(unix)]
#[test]
fn the_places_a_run_s_folder_holds_are_found_by_where_each_path_leads() {
    // The places of tongs's own in the folder of a run, found as a chat finds them: a config file named by a relative
    // path is taken from the folder, as the person typed it, and one named by an absolute path as it is, each by where
    // it leads (links followed); a file outside the folder is no place of the folder's; the state directory is the
    // flag's, and none when no flag and no variable names one. A place that cannot be placed, and a folder that cannot
    // be read as a work folder, hold none: a run has no command to protect, and is not stopped for it.
    let folder = TempDir::new("run-kept");
    let file = folder.write("tongs.json", "{\n}\n");
    let leads = fs::canonicalize(&file).expect("the file's own path");
    let current = Current::read(&|| Ok(folder.path().to_path_buf()));
    let no_variable = |_: &str| None::<OsString>;
    let kept = |config: &Path, state: Option<&Path>| {
        kept_of(&current, Some(config), state, &no_variable, Os::Unix)
    };

    assert_eq!(
        kept(Path::new("tongs.json"), None),
        vec![Kept::Config(leads.clone())]
    );
    assert_eq!(kept(&file, None), vec![Kept::Config(leads)]);

    let elsewhere = TempDir::new("run-kept-elsewhere");
    let other = elsewhere.write("tongs.json", "{\n}\n");
    assert!(kept(&other, None).is_empty(), "outside the folder");

    // A directory that does not exist yet is kept as named below the folder it leads to.
    let state = folder.path().join("state");
    let leads = fs::canonicalize(folder.path()).expect("the folder's own path");
    assert_eq!(
        kept(&other, Some(&state)),
        vec![Kept::State(leads.join("state"))]
    );

    std::os::unix::fs::symlink("loop", folder.path().join("loop"))
        .expect("a link that leads to itself");
    let looped = folder.path().join("loop").join("tongs.json");
    assert!(
        kept(&looped, None).is_empty(),
        "a place that cannot be placed"
    );

    let nowhere = Current::read(&|| Err(io::Error::other("removed")));
    assert!(
        kept_of(&nowhere, Some(&file), None, &no_variable, Os::Unix).is_empty(),
        "no folder"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_run_in_a_folder_that_holds_tongs_s_own_is_refused_when_work_folder_is_asked_by_name() {
    // The whole command, one prompt each, on Linux where no engine keeps a place inside the work folder read-only: the
    // config file in the folder and the state directory in it each end the run by name, with exit 78, before a script
    // is read or a server is asked. With the key unset, or `off`, the same folder and files are no refusal: that run
    // goes on to where the closed port ends it.
    let folder = TempDir::new("run-kept");
    let here = || Ok(folder.path().to_path_buf());
    let absolute = |name: &str| folder.path().join(name).to_string_lossy().into_owned();
    // One prompt; the state directory is where a case puts it, and outside the folder when the case says nothing.
    let one_prompt = |more: &[&str]| run_input_in(CLOSED, more, Input::Terminal, &here);
    let elsewhere_state = ["-p", "hi", "--state-dir", "/nonexistent/state"];
    let refused = |line: &[&str]| {
        let ran = one_prompt(line);
        assert_eq!(ran.exit, Exit::Config, "{}", ran.err);
        assert!(ran.out.is_empty(), "nothing is shown: {}", ran.out);
        ran.err
    };
    let asked = "{\n  \"sandbox\": \"work-folder\"\n}\n";
    let name = "tongs: sandbox_protected_inside_write_root: ";

    folder.write("tongs.json", asked);
    let config = absolute("tongs.json");
    let err = refused(&[&elsewhere_state[..], &["--config", &config][..]].concat());
    assert!(
        err.starts_with(&format!(
            "{name}the tongs config file lies inside the work folder ("
        )),
        "{err}"
    );

    let elsewhere = TempDir::new("run-kept-elsewhere");
    let config = elsewhere.write("tongs.json", asked);
    let state = absolute("state");
    let err = refused(&[
        "-p",
        "hi",
        "--state-dir",
        &state,
        "--config",
        &config.to_string_lossy(),
    ]);
    assert!(
        err.starts_with(&format!(
            "{name}the tongs state directory lies inside the work folder ("
        )),
        "{err}"
    );

    for file in ["{\n}\n", "{\n  \"sandbox\": \"off\"\n}\n"] {
        folder.write("tongs.json", file);
        let config = absolute("tongs.json");
        let ran = one_prompt(&[&elsewhere_state[..], &["--config", &config][..]].concat());
        assert!(
            ran.err.starts_with("tongs: connect: "),
            "nothing asked for by name, the run goes on: {}",
            ran.err
        );
    }
}

#[test]
fn the_pipe_is_never_read_when_the_run_is_a_script_or_has_no_endpoint() {
    /// Fails the test if it is read at all.
    struct Untouched;
    impl std::io::Read for Untouched {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("standard input was read")
        }
    }
    let file = ScriptFile::new("usre hi\n");
    let ran = run_input(
        &format!("{CLOSED} --script {}", file.path()),
        &[],
        Input::Piped(Box::new(Untouched)),
    );
    assert_eq!(
        ran.exit,
        Exit::BadScript,
        "a script is run from its file: {}",
        ran.err
    );
    assert!(
        ran.err.starts_with("tongs: unknown_directive: "),
        "{}",
        ran.err
    );
    let ran = run_input("run", &["-p", "x"], Input::Piped(Box::new(Untouched)));
    assert!(
        ran.err.starts_with("tongs: missing_flag: --endpoint"),
        "the address is checked before standard input is read: {}",
        ran.err
    );
}
