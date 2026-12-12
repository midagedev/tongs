//! The driver against a fake browser (`tongs_fake::browser`): this test binary started again as a process that speaks
//! the protocol on the two pipe ends a Chromium browser reads and writes, so no browser is needed. A test names the fake's scenario through the
//! process's environment, the one channel the driver passes to a browser. The real browser's tests run only where one is
//! found, and say by name that they were skipped otherwise.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::look::{How, Looked, fits, look};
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

/// A work folder with a page in it, a folder for profiles, and the program that starts the fake.
struct Scratch {
    root: PathBuf,
    work: WorkFolder,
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
        Self { root, work }
    }

    fn profiles(&self) -> PathBuf {
        self.root.join("profiles")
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
    let program = scratch.fake();
    let profiles = scratch.profiles();
    let target = Target::of("index.html", &scratch.work).expect("the page is in the work folder");
    let how = How {
        program: &program,
        work: &scratch.work,
        confine: &Confine::Unconfined,
        profiles: &profiles,
        env: vec![(SCENARIO_VAR.to_owned(), scenario.to_owned())],
        total: Duration::from_secs(30),
        waits: waits(),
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
    let looked = look_at(&scratch, "draws", &CancellationToken::new())
        .await
        .expect("the fake answers");
    let report = &looked.report;
    let Frames::Drawn { frames, window, .. } = report.frames else {
        panic!("frames were asked for: {:?}", report.frames);
    };
    assert!(
        frames >= 5,
        "a frame every 20 ms over 600 ms: {frames} in {window:?}"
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
    let started = std::time::Instant::now();
    let error = look_at(&scratch, "silent", &cancel)
        .await
        .expect_err("the token ends it");
    assert!(matches!(error, PageError::Cancelled), "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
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
    let reach = run_tool(&cx, r#"{"path":"reach.html"}"#)
        .await
        .expect("the look");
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
    let throws = run_tool(&cx, r#"{"path":"throws.html"}"#)
        .await
        .expect("the look");
    eprintln!("{}", throws.text());
    assert!(
        throws
            .text()
            .contains("- uncaught: \"TypeError: thing.go is not a function\" at throws.html:3:"),
        "{}",
        throws.text()
    );
    let blank = run_tool(&cx, r#"{"path":"blank.html"}"#)
        .await
        .expect("the look");
    eprintln!("{}", blank.text());
    assert!(blank.text().contains("all one colour"), "{}", blank.text());
    let draws = run_tool(&cx, r#"{"path":"draws.html"}"#)
        .await
        .expect("the look");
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
