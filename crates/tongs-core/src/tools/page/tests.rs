//! The driver against a fake browser (`tongs_fake::browser`): this test binary started again as a process that speaks
//! the protocol on the two pipe ends a Chromium browser reads and writes, so no browser is needed. A test names the fake's scenario through the
//! process's environment, the one channel the driver passes to a browser. The real browser's tests run only where one is
//! found, and say by name that they were skipped otherwise.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::look::{How, Looked, fits, look, make_profile, profile_parent};
use super::{
    Browser, Browsers, ErrorKind, Finding, Frames, Load, Missing, PageError, PageSeat, PageTool,
    Rendering, Screen, Search, Target, Waits,
};
use crate::sight::Sight;
use crate::tools::{
    Confine, LocalExecutor, Probe, SandboxChoice, SandboxState, ShellConfig, ShellEnv, Tool,
    ToolCx, ToolError,
};
use crate::workfolder::WorkFolder;

/// The variable that names the fake's scene.
const SCENARIO_VAR: &str = tongs_fake::browser::SCENE_VAR;
/// A path the fake tries to write as it starts.
const TOUCH_VAR: &str = "TONGS_FAKE_BROWSER_TOUCH";
/// Where [`fake_holder`] writes the pid of the process it leaves behind.
const HELD_VAR: &str = "TONGS_FAKE_HELD";
/// How long that process lives: far longer than a look that does not wait for it takes.
// PIN(2026-12-13): test value: a look that does not wait for it ends in about 1 s (`AFTER_KILL`).
const HELD: Duration = Duration::from_secs(60);

/// One real browser at a time: two cold starts at once on a small machine lengthen the start each of them waits for.
static REAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The fake browser: does nothing unless a driver test started it with a scene.
#[test]
fn a_profile_too_deep_for_the_browser_s_socket_is_said_by_name_before_the_browser_starts() {
    // [m: the built binary on a Linux machine, 2026-12-12] the profile it made, which the browser ended at start with
    // "Socket path too long": 69 bytes and the 45 of the socket below it.
    let deep = Path::new("/tmp/tongs-sandbox-2202629-1797083636431029814-0/tongs-page-2202629-0");
    let error = fits(deep).expect_err("too deep");
    assert!(
        error
            .to_string()
            .contains("is too deep for the browser's socket below it (114 bytes"),
        "{error}"
    );
    // The same session's folder with the name a profile is given now.
    fits(Path::new(
        "/tmp/tongs-sandbox-2202629-1797083636431029814-0/t1a2b3c",
    ))
    .expect("fits");
}

#[test]
fn a_temp_folder_too_deep_for_the_socket_gives_its_place_to_slash_tmp_and_a_short_one_keeps_it() {
    // A macOS runner's temp folder [m: CI, 2026-12-12]: 57 bytes, and 57 + 19 + 45 is over 103.
    let deep = Path::new("/private/var/folders/jn/h2s6tv791h76hrvb66f711gm0000gn/T");
    let short = fs::canonicalize("/tmp").expect("/tmp is there");
    assert_eq!(profile_parent(deep), short, "a deep folder: /tmp");
    let parent = profile_parent(&deep.join("tongs-page-silent-10549/profiles"));
    assert_eq!(parent, short, "deeper still: /tmp");
    fits(&parent.join("tongs-0123456789ab")).expect("a profile in /tmp leaves room for the socket");
    assert_eq!(profile_parent(&short), short, "a short folder is kept");
    assert_eq!(
        profile_parent(Path::new("relative/profiles")),
        short,
        "a folder that is not absolute is not used"
    );
}

#[tokio::test]
async fn a_profile_is_a_fresh_folder_of_this_user_alone_with_a_random_name() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("fresh");
    let first = make_profile(scratch.profiles()).await.expect("a profile");
    let second = make_profile(scratch.profiles()).await.expect("a profile");
    assert_ne!(first, second, "a new name each time");
    for profile in [&first, &second] {
        let name = profile
            .file_name()
            .and_then(|name| name.to_str())
            .expect("a name");
        assert!(
            name.len() == 18 && name.starts_with("tongs-"),
            "tongs- and 12 hex digits: {name}"
        );
        let mode = fs::metadata(profile).expect("made").permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{name}: {mode:o}");
    }
}

#[test]
#[ignore = "the fake browser a driver test starts as a process; run by the harness it does nothing"]
#[expect(
    clippy::disallowed_methods,
    reason = "the fake's scene reaches it through its environment, the one channel the driver gives a browser"
)]
fn fake_browser() {
    if let Some(path) = std::env::var_os(TOUCH_VAR) {
        // The write a browser held to its profile must not make; how it went goes to the standard error the driver keeps.
        if let Err(error) = fs::write(&path, "written by the browser\n") {
            eprintln!("fake browser: not written: {error}");
        }
    }
    let scene = std::env::var(SCENARIO_VAR).ok();
    if let Some(scene) = scene.as_deref().and_then(tongs_fake::browser::Scene::word) {
        tongs_fake::browser::serve(scene).expect("started with the pipe");
    }
}

/// A helper a browser started that left its process group (a crash handler can): a `sleep` in a group of its own
/// that keeps every pipe it was given, its pid written where `TONGS_FAKE_HELD` says. Does nothing unless a driver test
/// started it.
#[test]
#[ignore = "the helper a driver test's browser starts as a process; run by the harness it does nothing"]
#[expect(
    clippy::disallowed_methods,
    reason = "the test names the pid's file through the helper's environment"
)]
fn fake_holder() {
    use std::os::unix::process::CommandExt as _;
    let Some(path) = std::env::var_os(HELD_VAR) else {
        return;
    };
    let pid = std::process::Command::new("sleep")
        .arg(HELD.as_secs().to_string())
        .process_group(0)
        .spawn()
        .expect("a sleep")
        .id();
    fs::write(path, pid.to_string()).expect("its pid written");
}

/// A work folder with a page in it, a folder for profiles, and the program that starts the fake. The profiles' folder
/// is in `/tmp`, short whatever the machine's temp folder is, so a test sees the profile a look made there.
struct Scratch {
    root: PathBuf,
    work: WorkFolder,
    profiles: PathBuf,
}

impl Scratch {
    fn new(what: &str) -> Self {
        let root = std::env::temp_dir().join(format!("tongs-page-{what}-{}", std::process::id()));
        fs::remove_dir_all(&root).ok();
        fs::create_dir_all(root.join("work")).expect("a work folder");
        fs::create_dir_all(root.join("profiles")).expect("a profiles folder");
        fs::write(
            root.join("work/index.html"),
            "<!doctype html><title>t</title>",
        )
        .expect("a page");
        let root = fs::canonicalize(&root).expect("the folder resolves");
        let work = WorkFolder::new([root.join("work")]).expect("the work folder");
        let profiles = Path::new("/tmp").join(format!("tp-{what}-{}", std::process::id()));
        fs::remove_dir_all(&profiles).ok();
        fs::create_dir_all(&profiles).expect("a profiles folder");
        let profiles = fs::canonicalize(&profiles).expect("the folder resolves");
        Self {
            root,
            work,
            profiles,
        }
    }

    fn profiles(&self) -> PathBuf {
        self.profiles.clone()
    }

    /// A program that starts a helper holding the browser's pipe open (as a crash reporter does), then runs `rest`.
    fn holding(&self, rest: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let program = self.root.join("holding-browser");
        fs::write(&program, format!("#!/bin/sh\nsleep 30 &\n{rest}")).expect("the program");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("runnable");
        program
    }

    /// A program that starts this test binary as the fake browser, whatever arguments it is given.
    fn fake(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let exe = std::env::current_exe().expect("the test binary");
        let program = self.root.join("fake-browser");
        let script = format!(
            "#!/bin/sh\nexec '{}' tools::page::tests::fake_browser --exact --ignored --nocapture --test-threads=1 -q\n",
            exe.display()
        );
        fs::write(&program, script).expect("the fake's program");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("runnable");
        program
    }

    fn profiles_left(&self) -> usize {
        fs::read_dir(self.profiles())
            .expect("the profiles folder")
            .count()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
        fs::remove_dir_all(&self.profiles).ok();
    }
}

/// Bounds short enough for a test and long enough for a busy machine to start a process.
fn waits() -> Waits {
    Waits {
        start: Duration::from_secs(10),
        load: Duration::from_secs(5),
        frames: Duration::from_millis(600),
        shot: Duration::from_secs(5),
        helper: Duration::from_secs(5),
        said: Duration::from_secs(2),
        close: Duration::from_secs(2),
        step: Duration::from_secs(5),
    }
}

/// Opens the scratch's page in the fake playing `scenario`.
async fn look_at(
    scratch: &Scratch,
    scenario: &str,
    cancel: &CancellationToken,
) -> Result<Looked, PageError> {
    look_through(scratch, &scratch.fake(), scenario, cancel).await
}

/// Opens the scratch's page with `program_path` as the browser, its scene `scenario`.
async fn look_through(
    scratch: &Scratch,
    program_path: &Path,
    scenario: &str,
    cancel: &CancellationToken,
) -> Result<Looked, PageError> {
    look_with(
        scratch,
        program_path,
        scenario,
        (Duration::from_secs(30), waits()),
        cancel,
    )
    .await
}

/// Bounds no stall of a loaded machine reaches: a test that ends far under them was not ended by them.
// PIN(2026-12-13): test value: four times the product's start bound of 30 s.
const LONG: Waits = Waits {
    start: Duration::from_secs(120),
    load: Duration::from_secs(5),
    frames: Duration::from_millis(600),
    shot: Duration::from_secs(5),
    helper: Duration::from_secs(5),
    said: Duration::from_secs(2),
    close: Duration::from_secs(2),
    step: Duration::from_secs(5),
};

/// [`look_through`] with the look's bound and its steps' as `(total, waits)`.
async fn look_with(
    scratch: &Scratch,
    program_path: &Path,
    scenario: &str,
    (total, waits): (Duration, Waits),
    cancel: &CancellationToken,
) -> Result<Looked, PageError> {
    let program = program_path.to_path_buf();
    let profiles = scratch.profiles();
    let target = Target::of("index.html", &scratch.work).expect("the page is in the work folder");
    let how = How {
        program: &program,
        work: &scratch.work,
        confine: &Confine::Unconfined,
        profiles: &profiles,
        env: vec![(SCENARIO_VAR.to_owned(), scenario.to_owned())],
        total,
        waits,
        as_root: false,
    };
    look(&how, &target, cancel).await
}

#[tokio::test]
async fn an_uncaught_error_is_reported_with_its_place_and_a_file_outside_the_folder_is_refused() {
    let scratch = Scratch::new("throws");
    let looked = look_at(&scratch, "throws", &CancellationToken::new())
        .await
        .expect("the fake answers");
    let report = &looked.report;
    assert_eq!(
        report.browser, "HeadlessChrome/160.0.1.2",
        "the product the browser named"
    );
    assert!(
        matches!(report.load, Load::At(_)),
        "the load event came: {:?}",
        report.load
    );
    assert_eq!(report.errors.total, 1, "one error: {:?}", report.errors);
    let error = &report.errors.first[0];
    assert_eq!(error.kind, ErrorKind::Uncaught);
    assert_eq!(error.text, "TypeError: thing.go is not a function");
    assert_eq!(
        error.at.as_ref().map(ToString::to_string).as_deref(),
        Some("index.html:3:9"),
        "the place is the page's file, counted from 1"
    );
    assert_eq!(
        report.failed.total, 1,
        "the file outside was refused: {:?}",
        report.failed
    );
    assert_eq!(
        report.failed.first[0].why,
        "outside the work folder: tongs refused it"
    );
    assert_eq!(
        report.frames,
        Frames::NotAsked,
        "the page asked for no frame"
    );
    assert!(
        report.findings().contains(&Finding::Errors(1)),
        "{:?}",
        report.findings()
    );
    let text = report.text();
    assert!(
        text.contains("- uncaught: \"TypeError: thing.go is not a function\" at index.html:3:9"),
        "{text}"
    );
    assert_eq!(
        scratch.profiles_left(),
        0,
        "the profile is removed after the look"
    );
}

#[tokio::test]
async fn frames_drawn_after_load_are_counted_and_software_rendering_is_named() {
    let scratch = Scratch::new("draws");
    // The window is wall time, as the tool's is: a driver stalled past its end counts the frames it reads after it no
    // more. In a 600 ms window it missed some once in three runs held to 0.5 % of a core in 1 s periods [m], so this
    // test's window is longer than such a stall.
    let waits = Waits {
        frames: Duration::from_secs(3),
        ..waits()
    };
    let looked = look_with(
        &scratch,
        &scratch.fake(),
        "draws",
        (Duration::from_secs(30), waits),
        &CancellationToken::new(),
    )
    .await
    .expect("the fake answers");
    let report = &looked.report;
    let Frames::Drawn { frames, window, .. } = report.frames else {
        panic!("frames were asked for: {:?}", report.frames);
    };
    // RE-PIN(2026-12-13): was `>= 2` (and `>= 5` before it) while the fake drew by the wall clock and a loaded CI
    // runner delivered 4 of 30. The fake now draws a count right after the load, so every frame it drew is counted.
    assert_eq!(
        frames,
        tongs_fake::browser::FRAMES,
        "every frame drawn after the load, in {window:?}"
    );
    assert!(
        matches!(report.rendering, Rendering::Software(_)),
        "{:?}",
        report.rendering
    );
    assert!(
        matches!(&report.screen, Screen::Shot(shot) if shot.colours == 37 && shot.other_per_mille == 212),
        "{:?}",
        report.screen
    );
    assert_eq!(report.title.as_deref(), Some("Draws"));
    assert_eq!(report.text_chars, Some(12));
    assert!(report.findings().is_empty(), "{:?}", report.findings());
    assert!(looked.png.is_some(), "the picture is kept for the engine");
    let line = report.line();
    assert!(
        line.starts_with("index.html opened in Chrome 160 headless: no errors, "),
        "{line}"
    );
    assert!(line.ends_with(", software rendering"), "{line}");
}

#[tokio::test]
async fn a_page_of_one_colour_and_no_text_is_blank() {
    let scratch = Scratch::new("blank");
    let looked = look_at(&scratch, "blank", &CancellationToken::new())
        .await
        .expect("the fake answers");
    assert_eq!(
        looked.report.findings(),
        vec![Finding::Blank],
        "{}",
        looked.report.text()
    );
    assert!(
        looked.report.line().contains("blank"),
        "{}",
        looked.report.line()
    );
}

/// Bounds as [`waits`], with a picture's wait short: a picture the fake never answers is waited for the whole bound, so
/// the bound is what the test pays.
// PIN(2026-12-13): test value: the fake answers every picture it answers at once, so this bound is only ever reached by
// a picture it withholds.
fn waits_for_a_withheld_picture() -> Waits {
    Waits {
        shot: Duration::from_millis(400),
        ..waits()
    }
}

#[tokio::test]
async fn a_page_that_loaded_with_no_error_and_painted_no_frame_in_time_is_slow_and_not_failing() {
    let scratch = Scratch::new("unpainted");
    let looked = look_with(
        &scratch,
        &scratch.fake(),
        "slow",
        (Duration::from_secs(30), waits_for_a_withheld_picture()),
        &CancellationToken::new(),
    )
    .await
    .expect("the fake answers");
    let report = &looked.report;
    assert!(
        matches!(report.load, Load::At(_)),
        "the page loaded: {:?}",
        report.load
    );
    assert!(report.errors.is_empty(), "no error: {:?}", report.errors);
    assert!(
        matches!(report.frames, Frames::Drawn { frames, .. } if frames == tongs_fake::browser::FRAMES),
        "the page drew its frames: {:?}",
        report.frames
    );
    assert!(
        matches!(report.screen, Screen::NotPainted { .. }),
        "no picture came: {:?}",
        report.screen
    );
    assert!(looked.png.is_none(), "there is no picture to keep");
    assert_eq!(
        report.findings(),
        vec![],
        "a slow page is no finding: {}",
        report.text()
    );
}

#[tokio::test]
async fn an_address_the_browser_refuses_is_reported_and_nothing_else_is_waited_for() {
    let scratch = Scratch::new("refuses");
    let looked = look_at(&scratch, "refuses", &CancellationToken::new())
        .await
        .expect("the fake answers");
    assert_eq!(looked.report.load, Load::Refused);
    assert_eq!(
        looked.report.refused.as_deref(),
        Some("net::ERR_FILE_NOT_FOUND")
    );
    assert!(looked.png.is_none());
}

#[tokio::test]
async fn a_browser_that_does_not_answer_is_an_error_carrying_what_it_wrote() {
    let scratch = Scratch::new("silent");
    let program = scratch.fake();
    let profiles = scratch.profiles();
    let target = Target::of("index.html", &scratch.work).expect("the page");
    let how = How {
        program: &program,
        work: &scratch.work,
        confine: &Confine::Unconfined,
        profiles: &profiles,
        env: vec![(SCENARIO_VAR.to_owned(), "silent".to_owned())],
        total: Duration::from_secs(30),
        waits: Waits {
            start: Duration::from_secs(2),
            ..waits()
        },
        as_root: false,
    };
    let error = look(&how, &target, &CancellationToken::new())
        .await
        .expect_err("no answer is an error");
    let PageError::NoAnswer { why, stderr } = &error else {
        panic!("not a missing answer: {error:?}");
    };
    assert_eq!(why, "it did not answer in time");
    assert!(
        stderr.contains("fake browser: Silent"),
        "what it wrote: {stderr:?}"
    );
    assert_eq!(error.name(), "browser_no_answer");
    assert_eq!(scratch.profiles_left(), 0);
}

#[tokio::test]
async fn the_token_ends_the_look_and_removes_the_profile() {
    let scratch = Scratch::new("cancel");
    let cancel = CancellationToken::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        later.cancel();
    });
    let error = look_at(&scratch, "silent", &cancel)
        .await
        .expect_err("the token ends it");
    // The silent fake never answers: the start's limit would end the look as `NoAnswer`, so `Cancelled` is the token's.
    assert!(matches!(error, PageError::Cancelled), "{error:?}");
    assert_eq!(scratch.profiles_left(), 0);
}

/// A context for the tool with `seat`, the scenario in the shell's environment and `sight`.
/// The sandbox a session runs the tool under: the machine's own where it has one, with the scratch's profiles folder as
/// its temp folder, where the browser's profile goes.
fn sandbox(scratch: &Scratch) -> SandboxState {
    SandboxState::resolve(
        SandboxChoice::Default,
        &Probe::detect(),
        Some(scratch.profiles()),
        &[],
    )
}

fn cx(scratch: &Scratch, seat: PageSeat, scenario: &str, sight: Sight) -> ToolCx {
    ToolCx::new(scratch.work.clone(), Arc::new(LocalExecutor::default()))
        .with_shell(ShellConfig {
            env: ShellEnv::new([(SCENARIO_VAR, scenario)]),
            ..ShellConfig::under(sandbox(scratch))
        })
        .with_page(seat.with_waits(waits()))
        .with_sight(sight)
}

async fn run_tool(cx: &ToolCx, arguments: &str) -> Result<crate::tools::ToolOutput, ToolError> {
    let tool = PageTool::new().expect("the tool");
    let plan = tool.plan(arguments, cx)?;
    tool.run(plan, cx, &CancellationToken::new()).await
}

#[tokio::test]
async fn no_browser_is_a_result_that_says_where_tongs_looked() {
    let scratch = Scratch::new("missing");
    let seat = PageSeat::new(
        Browsers::Missing(Missing {
            looked: vec!["chromium on PATH".to_owned()],
            undriven: vec![PathBuf::from("/usr/bin/firefox")],
        }),
        scratch.profiles(),
    );
    let cx = cx(&scratch, seat, "draws", Sight::Unknown);
    let output = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("a result, not an error");
    assert_eq!(
        output.text(),
        "no browser found: looked for chromium on PATH; found /usr/bin/firefox, which tongs does not drive (it \
         drives Chrome, Chromium, Edge and Brave). The page is not checked: say so, and how the user can open it."
    );
}

#[tokio::test]
async fn the_picture_goes_with_the_result_when_the_engine_takes_images() {
    let scratch = Scratch::new("sees");
    let seat = PageSeat::new(
        Browsers::Found(Browser::chromium(scratch.fake())),
        scratch.profiles(),
    );
    let sees = cx(
        &scratch,
        seat.clone(),
        "draws",
        Sight::decide(Some(true), None),
    );
    let output = run_tool(&sees, r#"{"path":"index.html"}"#)
        .await
        .expect("the look");
    assert_eq!(output.images().len(), 1, "{}", output.text());
    assert_eq!(
        output.images()[0].label,
        "Screenshot taken by page of index.html: 1×1"
    );
    assert!(
        output
            .text()
            .ends_with("screenshot: the image follows the tool results"),
        "{}",
        output.text()
    );
    let blind = cx(&scratch, seat, "draws", Sight::Unknown);
    let output = run_tool(&blind, r#"{"path":"index.html"}"#)
        .await
        .expect("the look");
    assert!(output.images().is_empty());
    assert!(
        output.text().contains("\nscreenshot: not sent ("),
        "{}",
        output.text()
    );
}

#[test]
fn only_a_local_web_address_or_a_file_in_the_folder_is_a_target() {
    let scratch = Scratch::new("target");
    let file = Target::of("index.html", &scratch.work).expect("a file in the folder");
    assert_eq!(file.shown(), "index.html");
    assert!(file.address().starts_with("file:///"));
    let web = Target::of("http://localhost:8000/a.html", &scratch.work).expect("a local server");
    assert_eq!(web.shown(), "http://localhost:8000/a.html");
    for refused in [
        "https://example.com/",
        "ftp://localhost/a",
        "http://user@localhost/",
    ] {
        let error = Target::of(refused, &scratch.work).expect_err(refused);
        assert!(
            matches!(error, ToolError::Page(PageError::NotLocal { .. })),
            "{refused}: {error:?}"
        );
    }
    assert!(
        Target::of("../outside.html", &scratch.work).is_err(),
        "a path outside the folder"
    );
}

#[tokio::test]
async fn a_browser_that_ends_at_start_while_a_helper_holds_its_pipe_is_named_at_once_not_at_the_limit()
 {
    let scratch = Scratch::new("ends");
    let program = scratch.holding("echo 'fake: something broke' >&2\nexit 3\n");
    let error = look_through(&scratch, &program, "silent", &CancellationToken::new())
        .await
        .expect_err("it ended");
    let PageError::NoAnswer { why, stderr } = &error else {
        panic!("not a missing answer: {error:?}");
    };
    // At once, not at the limit: a look ended by the start's limit says "it did not answer in time".
    assert_eq!(why, "it ended before it answered (exit status: 3)");
    assert!(stderr.contains("fake: something broke"), "{stderr}");
    assert_eq!(scratch.profiles_left(), 0);
}

#[tokio::test]
async fn a_browser_whose_own_sandbox_cannot_start_is_named_with_the_cause_and_the_fix() {
    let scratch = Scratch::new("nosandbox");
    // The line a Chromium run as a user writes where user namespaces are restricted [m: the round's run as `nobody`].
    let program = scratch.holding(
        "echo '[1:1:1213/032516.949027:FATAL:content/browser/zygote_host/zygote_host_impl_linux.cc:145] No usable sandbox!' >&2\nkill -ABRT $$\n",
    );
    let started = std::time::Instant::now();
    let error = look_with(
        &scratch,
        &program,
        "silent",
        (Duration::from_secs(30), LONG),
        &CancellationToken::new(),
    )
    .await
    .expect_err("it ended");
    // The start's limit names the sandbox too (the test below), so the time tells the end from the limit: half of a
    // limit no stall reaches.
    assert!(
        started.elapsed() < LONG.start / 2,
        "at once, not at the start's {:?}: {:?}",
        LONG.start,
        started.elapsed()
    );
    let PageError::NoSandbox { stderr } = &error else {
        panic!("not the sandbox: {error:?}");
    };
    assert!(stderr.contains("No usable sandbox!"), "{stderr}");
    let text = error.to_string();
    assert!(
        text.starts_with(
            "browser_no_sandbox: the browser's own sandbox cannot start on this machine"
        ),
        "{text}"
    );
    assert!(text.contains("AppArmor"), "{text}");
    assert!(
        error
            .for_model()
            .contains("say that the page is not checked and why"),
        "{}",
        error.for_model()
    );
}

#[tokio::test]
async fn a_browser_that_dies_during_the_look_ends_it_at_once_with_what_it_wrote() {
    let scratch = Scratch::new("dies");
    let exe = std::env::current_exe().expect("the test binary");
    let program = scratch.holding(&format!(
        "exec '{}' tools::page::tests::fake_browser --exact --ignored --nocapture --test-threads=1 -q\n",
        exe.display()
    ));
    let error = look_through(&scratch, &program, "dies", &CancellationToken::new())
        .await
        .expect_err("it died");
    // At once, not at the steps' limits: a look that ran on to them is a report, not this error.
    let PageError::NoAnswer { why, stderr } = &error else {
        panic!("not a missing answer: {error:?}");
    };
    assert!(
        why.starts_with("ended during the look (exit status: "),
        "{why}"
    );
    assert!(stderr.contains("fake browser: Dies"), "{stderr}");
    assert_eq!(scratch.profiles_left(), 0);
}

#[tokio::test]
async fn a_sandbox_failure_the_start_limit_meets_is_named_too() {
    let scratch = Scratch::new("nosandbox-late");
    // The fatal line is written and the browser has not ended when the start's limit comes (its crash handler is slow).
    let program = scratch.holding(
        "echo '[1:1:1213/032516.949027:FATAL:content/browser/zygote_host/zygote_host_impl_linux.cc:145] No usable sandbox!' >&2\nexec sleep 30\n",
    );
    let waits = Waits {
        start: Duration::from_secs(2),
        ..waits()
    };
    let error = look_with(
        &scratch,
        &program,
        "silent",
        (Duration::from_secs(30), waits),
        &CancellationToken::new(),
    )
    .await
    .expect_err("no answer");
    let PageError::NoSandbox { stderr } = &error else {
        panic!("not the sandbox: {error:?}");
    };
    assert!(stderr.contains("No usable sandbox!"), "{stderr}");
    assert_eq!(scratch.profiles_left(), 0);
}

#[tokio::test]
async fn a_helper_that_left_the_group_holding_the_error_pipe_does_not_hold_the_result() {
    let scratch = Scratch::new("held");
    let held = scratch.root.join("held.pid");
    let exe = std::env::current_exe().expect("the test binary");
    let program = scratch.holding(&format!(
        "{HELD_VAR}='{}' '{}' tools::page::tests::fake_holder --exact --ignored -q\n\
         echo 'fake: written before the end' >&2\nexit 3\n",
        held.display(),
        exe.display()
    ));
    let started = std::time::Instant::now();
    let error = look_through(&scratch, &program, "silent", &CancellationToken::new())
        .await
        .expect_err("it ended");
    let took = started.elapsed();
    // The helper is this test's: it is ended by the pid it wrote, before any assertion can fail.
    let pid: i32 = fs::read_to_string(&held)
        .expect("the helper's pid")
        .trim()
        .parse()
        .expect("a pid");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("the helper ended");
    assert!(
        took < HELD / 2,
        "the result came after {took:?}, as if the helper's {HELD:?} were waited for"
    );
    let PageError::NoAnswer { why, stderr } = &error else {
        panic!("not a missing answer: {error:?}");
    };
    assert_eq!(why, "it ended before it answered (exit status: 3)");
    assert!(stderr.contains("fake: written before the end"), "{stderr}");
    assert_eq!(scratch.profiles_left(), 0);
}

#[tokio::test]
async fn a_slow_start_is_waited_for_and_leaves_the_look_its_whole_bound() {
    let scratch = Scratch::new("slow");
    let exe = std::env::current_exe().expect("the test binary");
    // The browser answers 4 s after it was started, more than the look's whole bound of 3 s.
    let program = scratch.holding(&format!(
        "sleep 4\nexec '{}' tools::page::tests::fake_browser --exact --ignored --nocapture --test-threads=1 -q\n",
        exe.display()
    ));
    let looked = look_with(
        &scratch,
        &program,
        "blank",
        (Duration::from_secs(3), waits()),
        &CancellationToken::new(),
    )
    .await
    .expect("the browser's answer is waited for");
    assert!(
        matches!(looked.report.load, Load::At(_)),
        "{:?}",
        looked.report.load
    );
    assert!(!looked.report.cut, "the look's bound runs from the answer");
    assert_eq!(scratch.profiles_left(), 0);
}

/// The look of a real browser, or `None` where this machine cannot start one with its own sandbox: that is said by
/// name, and the test it is for is skipped, not passed or failed.
async fn real_look(cx: &ToolCx, arguments: &str) -> Option<crate::tools::ToolOutput> {
    match run_tool(cx, arguments).await {
        Ok(output) => Some(output),
        Err(ToolError::Page(error @ PageError::NoSandbox { .. })) => {
            eprintln!("skipped: this machine cannot start the browser with its sandbox: {error}");
            None
        }
        Err(error) => panic!("the look: {error:?}"),
    }
}

/// The real browser this machine has, when it has one: `$TONGS_BROWSER`, else one on `PATH`.
#[expect(
    clippy::disallowed_methods,
    reason = "a live test: which browser this machine has is read from its environment"
)]
fn real_browser() -> Browsers {
    Search {
        named: std::env::var_os("TONGS_BROWSER")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
        path: std::env::var_os("PATH"),
        home: std::env::var_os("HOME").map(PathBuf::from),
        bundles: cfg!(target_os = "macos"),
    }
    .find()
}

/// Whether this process runs as root: the owner of a file it made.
fn as_root(made: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(made).is_ok_and(|meta| meta.uid() == 0)
}

/// Where the session's sandbox holds commands (Linux), the browser is held tighter: its profile is the one place it may
/// write. The fake tries to write in the work folder as it starts, and the sandbox refuses it.
#[tokio::test]
async fn the_browser_writes_only_its_profile_where_the_sandbox_holds_commands() {
    let scratch = Scratch::new("touch");
    let state = sandbox(&scratch);
    if !cfg!(target_os = "linux") || !matches!(state, SandboxState::Enforced { .. }) {
        eprintln!(
            "skipped the_browser_writes_only_its_profile_where_the_sandbox_holds_commands: {}",
            state.words()
        );
        return;
    }
    let touched = scratch.root.join("work").join("touched.txt");
    let seat = PageSeat::new(
        Browsers::Found(Browser::chromium(scratch.fake())),
        scratch.profiles(),
    )
    .with_waits(waits());
    let cx = ToolCx::new(scratch.work.clone(), Arc::new(LocalExecutor::default()))
        .with_shell(ShellConfig {
            env: ShellEnv::new([
                (SCENARIO_VAR, "draws"),
                (TOUCH_VAR, touched.to_str().expect("a path in words")),
            ]),
            ..ShellConfig::under(state)
        })
        .with_page(seat);
    let looked = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look");
    assert!(looked.text().contains("errors: none"), "{}", looked.text());
    assert!(
        !touched.exists(),
        "the browser wrote in the work folder: {}",
        touched.display()
    );
    assert_eq!(scratch.profiles_left(), 0);
}

/// A page in the real browser that loads one script from the work folder and one from outside it: the one inside runs,
/// the one outside is refused by tongs and named. Chrome has no switch that holds `file://` to a folder (it has one that
/// widens it, `--allow-file-access-from-files`, which tongs does not pass), so this refusal is tongs's own.
#[tokio::test]
async fn a_real_browser_is_refused_a_file_outside_the_work_folder_when_one_is_found() {
    let browser = match real_browser() {
        Browsers::Found(browser) => browser,
        Browsers::Missing(missing) => {
            eprintln!(
                "skipped a_real_browser_is_refused_a_file_outside_the_work_folder_when_one_is_found: {missing}"
            );
            return;
        }
    };
    let _one_at_a_time = REAL.lock().await;
    let scratch = Scratch::new("reach");
    let outside = scratch.root.join("outside");
    fs::create_dir_all(&outside).expect("a folder outside the work");
    fs::write(outside.join("secret.js"), "document.title = 'leaked';\n").expect("a script outside");
    fs::write(
        scratch.root.join("work").join("inside.js"),
        "document.title += ' inside';\n",
    )
    .expect("a script inside");
    let secret = fs::canonicalize(outside.join("secret.js")).expect("the outside script");
    fs::write(
        scratch.root.join("work").join("reach.html"),
        format!(
            "<!doctype html><title>kept</title><body><p>text</p><script src=\"file://{}\"></script>\
             <script src=\"inside.js\"></script>",
            secret.display()
        ),
    )
    .expect("a page");
    let seat = PageSeat::new(Browsers::Found(browser), scratch.profiles()).running_as(
        if as_root(&scratch.root.join("work/reach.html")) {
            super::RunsAs::Root
        } else {
            super::RunsAs::User
        },
    );
    let cx = ToolCx::new(scratch.work.clone(), Arc::new(LocalExecutor::default()))
        .with_shell(ShellConfig {
            env: ShellEnv::new([("PATH", "/usr/bin:/bin")]),
            ..ShellConfig::under(sandbox(&scratch))
        })
        .with_page(seat);
    let Some(reach) = real_look(&cx, r#"{"path":"reach.html"}"#).await else {
        return;
    };
    let text = reach.text();
    eprintln!("{text}");
    assert!(
        text.contains("title: \"kept inside\""),
        "the inside script ran, the outside one did not: {text}"
    );
    assert!(
        text.contains("secret.js (outside the work folder: tongs refused it)"),
        "{text}"
    );
    assert!(
        text.contains("failed requests: 1\n"),
        "named once, not again in the browser's words: {text}"
    );
    assert_eq!(scratch.profiles_left(), 0);
}

/// Three pages this test wrote, in the real browser: one that throws as it starts, one that draws nothing, one that
/// draws and keeps drawing.
#[tokio::test]
async fn a_real_browser_sees_an_error_a_blank_page_and_frames_when_one_is_found() {
    let browser = match real_browser() {
        Browsers::Found(browser) => browser,
        Browsers::Missing(missing) => {
            eprintln!(
                "skipped a_real_browser_sees_an_error_a_blank_page_and_frames_when_one_is_found: {missing}"
            );
            return;
        }
    };
    let _one_at_a_time = REAL.lock().await;
    let scratch = Scratch::new("real");
    let pages = [
        (
            "throws.html",
            "<!doctype html><title>throws</title><body><p>text</p><script>\nconst thing = {};\nthing.go();\n</script>",
        ),
        (
            "blank.html",
            "<!doctype html><title>blank</title><body></body>",
        ),
        (
            "draws.html",
            "<!doctype html><title>draws</title><body><canvas id=c width=200 height=200></canvas><script>\n\
             const g = document.getElementById('c').getContext('2d');\n\
             let n = 0;\n\
             function step() { n += 1; g.fillStyle = `hsl(${n % 360}, 80%, 50%)`; g.fillRect(0, 0, 200, 200);\n\
             requestAnimationFrame(step); }\n\
             requestAnimationFrame(step);\n</script>",
        ),
    ];
    for (name, html) in pages {
        fs::write(scratch.root.join("work").join(name), html).expect("a page");
    }
    let seat = PageSeat::new(Browsers::Found(browser), scratch.profiles()).running_as(
        if as_root(&scratch.root.join("work/index.html")) {
            super::RunsAs::Root
        } else {
            super::RunsAs::User
        },
    );
    let cx = ToolCx::new(scratch.work.clone(), Arc::new(LocalExecutor::default()))
        .with_shell(ShellConfig {
            env: ShellEnv::new([("PATH", "/usr/bin:/bin")]),
            ..ShellConfig::under(sandbox(&scratch))
        })
        .with_page(seat);
    let Some(throws) = real_look(&cx, r#"{"path":"throws.html"}"#).await else {
        return;
    };
    eprintln!("{}", throws.text());
    assert!(
        throws
            .text()
            .contains("- uncaught: \"TypeError: thing.go is not a function\" at throws.html:3:"),
        "{}",
        throws.text()
    );
    let Some(blank) = real_look(&cx, r#"{"path":"blank.html"}"#).await else {
        return;
    };
    eprintln!("{}", blank.text());
    assert!(blank.text().contains("all one colour"), "{}", blank.text());
    let Some(draws) = real_look(&cx, r#"{"path":"draws.html"}"#).await else {
        return;
    };
    eprintln!("{}", draws.text());
    assert!(draws.text().contains("errors: none"), "{}", draws.text());
    assert!(draws.text().contains("frames: "), "{}", draws.text());
    assert!(
        !draws.text().contains("frames: 0 drawn"),
        "{}",
        draws.text()
    );
    assert!(!draws.text().contains("asked for none"), "{}", draws.text());
    assert_eq!(scratch.profiles_left(), 0);
}
