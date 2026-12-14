use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::look::{How, Looked, fits, look, make_profile, picture_due, profile_parent, row_start};
use super::{
    Browser, Browsers, Cpus, ErrorKind, Finding, Frames, Graphics, Load, Missing, PageError,
    PageSeat, PageTool, Rendering, Screen, Search, Target, Waits,
};
use crate::sight::Sight;
use crate::tools::{
    Confine, LocalExecutor, Probe, Sandbox, SandboxChoice, SandboxState, ShellConfig, ShellEnv,
    Tool, ToolCx, ToolError,
};
use crate::units::Millis;
use crate::workfolder::WorkFolder;

const SCENARIO_VAR: &str = tongs_fake::browser::SCENE_VAR;
const TOUCH_VAR: &str = "TONGS_FAKE_BROWSER_TOUCH";
const HELD_VAR: &str = "TONGS_FAKE_HELD";
// PIN(2026-12-13): test value: a look that does not wait for it ends in about 1 s (`AFTER_KILL`).
const HELD: Duration = Duration::from_secs(60);

static REAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn a_profile_too_deep_for_the_browser_s_socket_is_said_by_name_before_the_browser_starts() {
    let deep = Path::new("/tmp/tongs-sandbox-2202629-1797083636431029814-0/tongs-page-2202629-0");
    let error = fits(deep).expect_err("too deep");
    assert!(
        error
            .to_string()
            .contains("is too deep for the browser's socket below it (114 bytes"),
        "{error}"
    );
    fits(Path::new(
        "/tmp/tongs-sandbox-2202629-1797083636431029814-0/t1a2b3c",
    ))
    .expect("fits");
}

#[test]
fn a_temp_folder_too_deep_for_the_socket_gives_its_place_to_slash_tmp_and_a_short_one_keeps_it() {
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
    if let Some(path) = std::env::var_os(TOUCH_VAR)
        && let Err(error) = fs::write(&path, "written by the browser\n")
    {
        eprintln!("fake browser: not written: {error}");
    }
    let scene = std::env::var(SCENARIO_VAR).ok();
    let renderer = std::env::var(tongs_fake::browser::CARD_VAR)
        .ok()
        .and_then(|word| tongs_fake::browser::Renderer::word(&word))
        .unwrap_or(tongs_fake::browser::Renderer::Software);
    if let Some(scene) = scene.as_deref().and_then(tongs_fake::browser::Scene::word) {
        tongs_fake::browser::serve_with(scene, renderer).expect("started with the pipe");
    }
}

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

#[derive(Clone, Copy, Debug)]
enum OnCard {
    Draws,
    NoCard,
    NoWebGl,
    Dies,
    Crashes,
}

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

    fn holding(&self, rest: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let program = self.root.join("holding-browser");
        fs::write(&program, format!("#!/bin/sh\nsleep 30 &\n{rest}")).expect("the program");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("runnable");
        program
    }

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

    #[cfg(target_os = "linux")]
    fn fake_noting(&self, noted: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let exe = std::env::current_exe().expect("the test binary");
        let program = self.root.join("noting-browser");
        let script = format!(
            "#!/bin/sh\ngrep Cpus_allowed_list /proc/self/status > '{}'\nexec '{}' tools::page::tests::fake_browser --exact --ignored --nocapture --test-threads=1 -q\n",
            noted.display(),
            exe.display()
        );
        fs::write(&program, script).expect("the program");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("runnable");
        program
    }

    fn fake_card(&self, log: &Path, how: OnCard) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let exe = std::env::current_exe().expect("the test binary");
        let program = self.root.join(format!("card-browser-{how:?}"));
        let on_card = match how {
            OnCard::Draws => format!("export {}=card", tongs_fake::browser::CARD_VAR),
            OnCard::NoWebGl => format!("export {}=no-webgl", tongs_fake::browser::CARD_VAR),
            OnCard::NoCard => ":".to_owned(),
            OnCard::Dies => "exit 1".to_owned(),
            OnCard::Crashes => format!(
                "export {}=card {}=crashes",
                tongs_fake::browser::CARD_VAR,
                SCENARIO_VAR
            ),
        };
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\nasked=\nfor a in \"$@\"; do [ \"$a\" = --use-angle=gl-egl ] && asked=1; done\nif [ -n \"$asked\" ]; then {on_card}; fi\nexec '{exe}' tools::page::tests::fake_browser --exact --ignored --nocapture --test-threads=1 -q\n",
            log = log.display(),
            exe = exe.display()
        );
        fs::write(&program, script).expect("the program");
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

async fn look_at(
    scratch: &Scratch,
    scenario: &str,
    cancel: &CancellationToken,
) -> Result<Looked, PageError> {
    look_through(scratch, &scratch.fake(), scenario, cancel).await
}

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
        cpus: super::cpus::BROWSER_CPUS,
        card: false,
        devices: Vec::new(),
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
    // RE-PIN(2026-12-13): the summary of a look drawn in software says the count is the machine's, not the page's. Red
    // line before the change: the line ended `, software rendering`.
    assert!(
        line.ends_with(
            ", software rendering: the frame count is this machine's speed, not the page's"
        ),
        "{line}"
    );
}

#[test]
fn the_row_of_cpus_a_look_is_held_to_starts_at_the_random_digits_of_its_profile() {
    assert_eq!(row_start(Path::new("/tmp/tongs-00000000000a")), 10);
    assert_eq!(row_start(Path::new("/tmp/tongs-0000000000ff")), 255);
    assert_ne!(
        row_start(Path::new("/tmp/tongs-123456789abc")),
        row_start(Path::new("/tmp/tongs-cba987654321")),
        "two looks do not start at one place"
    );
    assert_eq!(
        row_start(Path::new("/tmp/not-a-profile")),
        0,
        "a name that is not one of ours is the first row"
    );
}

#[test]
fn the_picture_is_due_a_frame_before_the_window_ends_and_never_before_its_start() {
    use tokio::time::Instant;
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let end = at(4000);
    let lead = Duration::from_secs(2);
    let fast: Vec<Instant> = (1..250).map(|frame| at(frame * 16)).collect();
    assert_eq!(picture_due(&fast, start, end, lead), at(3984));
    let slow = [at(800), at(1600), at(2400), at(3200)];
    assert_eq!(picture_due(&slow, start, end, lead), at(3200));
    assert_eq!(picture_due(&[at(1000)], start, end, lead), at(2500));
    assert_eq!(picture_due(&[], start, end, lead), at(2000));
    assert_eq!(
        picture_due(&[], start, end, Duration::from_secs(1)),
        at(3000)
    );
    // WHY: a frame before the window is not in it.
    let before = [start.checked_sub(Duration::from_secs(1)).unwrap_or(start)];
    assert_eq!(picture_due(&before, start, end, lead), at(2000));
    assert_eq!(picture_due(&[], start, at(1000), lead), at(500));
}

#[tokio::test]
async fn the_picture_of_a_page_with_slow_frames_is_asked_for_a_frame_before_the_window_ends() {
    let scratch = Scratch::new("laggy");
    let waits = Waits {
        frames: Duration::from_secs(3),
        ..waits()
    };
    let looked = look_with(
        &scratch,
        &scratch.fake(),
        "laggy",
        (Duration::from_secs(30), waits),
        &CancellationToken::new(),
    )
    .await
    .expect("the fake answers");
    let report = &looked.report;
    // WHY: the fake draws a frame every 600 ms and says in the title how long after the load the picture was asked for. A
    // frame before the end of the 3 s window is 2.4 s; asked at the end it would be 3.0 s and more.
    let asked: u64 = report
        .title
        .as_deref()
        .and_then(|title| title.strip_prefix("asked "))
        .and_then(|title| title.split_once(" ms"))
        .and_then(|(ms, _)| ms.parse().ok())
        .expect("the title says when the picture was asked for");
    assert!(
        (2000..=2750).contains(&asked),
        "the picture was asked for {asked} ms after the load, in a 3000 ms window of frames 600 ms apart"
    );
    assert!(
        report
            .title
            .as_deref()
            .is_some_and(|title| title.ends_with("said while the picture was on its way")),
        "the title and the text are asked while the picture is on its way: {:?}",
        report.title
    );
    let Frames::Drawn { frames, .. } = report.frames else {
        panic!("frames were asked for: {:?}", report.frames);
    };
    assert!(
        (3..=5).contains(&frames),
        "the window counted its own frames, not fewer for the picture: {frames}"
    );
    assert!(
        matches!(report.screen, Screen::Shot(_)),
        "{:?}",
        report.screen
    );
    assert!(looked.png.is_some(), "the picture is kept for the engine");
}

#[tokio::test]
async fn a_picture_asked_for_early_keeps_the_wait_it_would_have_had_at_the_windows_end() {
    let scratch = Scratch::new("laggy-wait");
    let waits = Waits {
        frames: Duration::from_secs(3),
        shot: Duration::from_millis(500),
        ..waits()
    };
    let looked = look_with(
        &scratch,
        &scratch.fake(),
        "laggy",
        (Duration::from_secs(30), waits),
        &CancellationToken::new(),
    )
    .await
    .expect("the fake answers");
    assert!(
        matches!(looked.report.screen, Screen::Shot(_)),
        "the picture came 300 ms after the window's end, in the 500 ms after it: {:?}",
        looked.report.screen
    );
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

#[cfg(target_os = "linux")]
fn listed_cpus(list: &str) -> usize {
    list.trim()
        .split(',')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('-') {
            Some((from, to)) => to
                .parse::<usize>()
                .expect("a CPU number")
                .saturating_sub(from.parse::<usize>().expect("a CPU number"))
                .saturating_add(1),
            None => 1,
        })
        .sum()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_browser_is_started_on_no_more_cpus_than_the_look_allows_and_the_report_says_so() {
    let scratch = Scratch::new("cpus");
    let noted = scratch.root.join("allowed.txt");
    let program = scratch.fake_noting(&noted);
    let profiles = scratch.profiles();
    let target = Target::of("index.html", &scratch.work).expect("the page is in the work folder");
    let how = How {
        program: &program,
        work: &scratch.work,
        confine: &Confine::Unconfined,
        profiles: &profiles,
        env: vec![(SCENARIO_VAR.to_owned(), "draws".to_owned())],
        total: Duration::from_secs(30),
        waits: waits(),
        as_root: false,
        cpus: 1,
        card: false,
        devices: Vec::new(),
    };
    let looked = look(&how, &target, &CancellationToken::new())
        .await
        .expect("the fake answers");
    let written = fs::read_to_string(&noted).expect("the browser wrote what it may use");
    let list = written
        .split_once(':')
        .map(|(_, list)| list)
        .expect("a `Cpus_allowed_list:` line");
    assert_eq!(
        listed_cpus(list),
        1,
        "the browser may run on one CPU: {written}"
    );
    match looked.report.cpus {
        Cpus::Held { on, of } => assert!(on == 1 && of > 1, "held to {on} of {of}"),
        Cpus::Free => {}
        Cpus::Refused => panic!("the system refused a hold of the CPUs: {written}"),
    }
    assert!(
        !looked.report.text().contains("cpus:"),
        "a hold that worked is not a line of the report: {}",
        looked.report.text()
    );
}

#[cfg(target_os = "linux")]
fn starts_of(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[cfg(target_os = "linux")]
fn asked_for_the_card(start: &str) -> bool {
    start
        .split(' ')
        .any(|argument| argument == "--use-angle=gl-egl")
}

#[cfg(target_os = "linux")]
fn seat_on_card(scratch: &Scratch, log: &Path, how: OnCard, graphics: Graphics) -> PageSeat {
    PageSeat::new(
        Browsers::Found(Browser::chromium(scratch.fake_card(log, how))),
        scratch.profiles(),
    )
    .with_graphics(graphics)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_browser_asked_for_the_graphics_card_that_draws_on_it_is_asked_again_by_the_next_look() {
    let scratch = Scratch::new("card-draws");
    let log = scratch.root.join("starts.log");
    let seat = seat_on_card(&scratch, &log, OnCard::Draws, Graphics::Card);
    let cx = cx_unconfined(&scratch, seat, "draws");
    for look in 1..=2 {
        let text = run_tool(&cx, r#"{"path":"index.html"}"#)
            .await
            .expect("the look")
            .text()
            .to_owned();
        assert!(text.contains("webgl: ANGLE (NVIDIA"), "look {look}: {text}");
        assert!(!text.contains("graphics:"), "look {look}: {text}");
        assert!(
            !text.contains("this browser draws in software"),
            "a card's frame count is not said to be the machine's: {text}"
        );
    }
    let starts = starts_of(&log);
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(
        starts.iter().all(|start| asked_for_the_card(start)),
        "both looks asked: {starts:?}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_machine_with_no_card_is_found_by_the_first_look_and_not_asked_again() {
    let scratch = Scratch::new("card-none");
    let log = scratch.root.join("starts.log");
    let seat = seat_on_card(&scratch, &log, OnCard::NoCard, Graphics::Card);
    let cx = cx_unconfined(&scratch, seat, "draws");
    let first = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look")
        .text()
        .to_owned();
    assert!(first.contains("webgl: in software"), "{first}");
    assert!(
        first.contains(
            "graphics: the graphics card was asked for and the browser drew in software on this machine"
        ),
        "asking and not getting the card is a line, not silence: {first}"
    );
    let second = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look")
        .text()
        .to_owned();
    assert!(second.contains("webgl: in software"), "{second}");
    assert!(
        !second.contains("graphics:"),
        "the run found software once: {second}"
    );
    let starts = starts_of(&log);
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(asked_for_the_card(&starts[0]), "{starts:?}");
    assert!(
        !asked_for_the_card(&starts[1]),
        "the second look is the software look it was: {starts:?}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_browser_that_cannot_start_with_the_request_is_started_again_without_it_and_stays_without_it()
 {
    let scratch = Scratch::new("card-dies");
    let log = scratch.root.join("starts.log");
    let seat = seat_on_card(&scratch, &log, OnCard::Dies, Graphics::Card);
    let cx = cx_unconfined(&scratch, seat, "draws");
    let first = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look runs again in software and answers")
        .text()
        .to_owned();
    assert!(
        first.contains("did not answer with it, so this look was run again in software"),
        "{first}"
    );
    assert!(first.contains("webgl: in software"), "{first}");
    let second = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look")
        .text()
        .to_owned();
    assert!(!second.contains("graphics:"), "{second}");
    let starts = starts_of(&log);
    assert_eq!(starts.len(), 3, "{starts:?}");
    assert!(asked_for_the_card(&starts[0]), "{starts:?}");
    assert!(!asked_for_the_card(&starts[1]), "{starts:?}");
    assert!(!asked_for_the_card(&starts[2]), "{starts:?}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_browser_with_no_webgl_when_asked_is_run_again_without_the_request_and_the_page_is_looked_at_in_software()
 {
    let scratch = Scratch::new("card-nowebgl");
    let log = scratch.root.join("starts.log");
    let seat = seat_on_card(&scratch, &log, OnCard::NoWebGl, Graphics::Card);
    let cx = cx_unconfined(&scratch, seat, "draws");
    let first = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look runs again in software and answers")
        .text()
        .to_owned();
    assert!(
        first.contains("the browser had no WebGL with it, so this look was run again in software"),
        "{first}"
    );
    assert!(
        first.contains("webgl: in software"),
        "the look reported is the one without the request: {first}"
    );
    assert!(first.contains("frames: "), "{first}");
    let starts = starts_of(&log);
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(asked_for_the_card(&starts[0]), "{starts:?}");
    assert!(!asked_for_the_card(&starts[1]), "{starts:?}");
    let second = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look")
        .text()
        .to_owned();
    assert!(!second.contains("graphics:"), "{second}");
    assert_eq!(starts_of(&log).len(), 3);
}

#[test]
fn the_browser_s_confinement_names_the_devices_it_is_given_and_a_session_without_one_stays_without()
{
    use super::look::narrowed;

    let state = SandboxState::resolve(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &Probe::detect(),
        Some(PathBuf::from("/session/tmp")),
        &[],
    );
    let Ok(confine) = state.confine(&["/work".to_owned()]) else {
        return;
    };
    let profile = Path::new("/session/tmp/t1a2b3c");
    let nodes = vec![PathBuf::from("/dev/dri"), PathBuf::from("/dev/nvidiactl")];
    match (&confine, narrowed(&confine, profile, nodes.clone())) {
        (Confine::Work(_), Confine::Work(given)) => {
            assert_eq!(given.devices(), nodes);
            assert_eq!(
                given.temp(),
                Some(profile),
                "the profile is still the one place it writes"
            );
            assert!(given.roots().is_empty());
        }
        (Confine::Unconfined, Confine::Unconfined) => {}
        (before, after) => panic!("the kind of confinement changed: {before:?} to {after:?}"),
    }
    if let Confine::Work(none) = narrowed(&confine, profile, Vec::new()) {
        assert!(none.devices().is_empty(), "no card asked: no node");
    }
    assert!(matches!(
        narrowed(&Confine::Unconfined, profile, nodes),
        Confine::Unconfined
    ));
}

#[cfg(target_os = "linux")]
fn needing_browser(scratch: &Scratch, node: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let exe = std::env::current_exe().expect("the test binary");
    let program = scratch.root.join("needing-browser");
    let script = format!(
        "#!/bin/sh\n: > '{}' || exit 1\nexport {}=card\nexec '{}' tools::page::tests::fake_browser --exact --ignored --nocapture --test-threads=1 -q\n",
        node.display(),
        tongs_fake::browser::CARD_VAR,
        exe.display()
    );
    fs::write(&program, script).expect("the program");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("runnable");
    program
}

#[cfg(target_os = "linux")]
fn make_node(path: &Path) -> bool {
    std::process::Command::new("mknod")
        .arg(path)
        .args(["c", "1", "3"])
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(target_os = "linux")]
async fn look_needing(
    scratch: &Scratch,
    confine: &Confine,
    node: &str,
    devices: Vec<PathBuf>,
) -> Result<Looked, PageError> {
    let program = needing_browser(scratch, Path::new(node));
    let profiles = scratch.profiles();
    let target = Target::of("index.html", &scratch.work).expect("the page is in the work folder");
    let how = How {
        program: &program,
        work: &scratch.work,
        confine,
        profiles: &profiles,
        env: vec![(SCENARIO_VAR.to_owned(), "draws".to_owned())],
        total: Duration::from_secs(30),
        waits: waits(),
        as_root: false,
        cpus: 1,
        card: true,
        devices,
    };
    look(&how, &target, &CancellationToken::new()).await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_confined_look_asked_for_the_card_may_open_the_nodes_it_is_given_and_no_look_may_without_them()
 {
    let scratch = Scratch::new("card-nodes");
    let Ok(confine @ Confine::Work(_)) = sandbox(&scratch).confine(&[scratch
        .work
        .writable_roots()
        .first()
        .cloned()
        .expect("a root")])
    else {
        println!("SKIP a_confined_look_asked_for_the_card: this machine cannot enforce a sandbox");
        return;
    };
    let without = look_needing(&scratch, &confine, "/dev/zero", Vec::new())
        .await
        .expect_err("the node cannot be opened: the browser ends at start");
    assert!(matches!(without, PageError::NoAnswer { .. }), "{without}");
    let given = look_needing(
        &scratch,
        &confine,
        "/dev/zero",
        vec![PathBuf::from("/dev/zero")],
    )
    .await
    .expect("the node it was given opens");
    assert!(
        matches!(given.report.rendering, Rendering::Hardware(_)),
        "{:?}",
        given.report.rendering
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_look_asked_for_the_card_ends_at_the_renderer_when_the_browser_has_no_webgl_with_it() {
    let scratch = Scratch::new("card-ends");
    let log = scratch.root.join("starts.log");
    let program = scratch.fake_card(&log, OnCard::NoWebGl);
    let profiles = scratch.profiles();
    let target = Target::of("index.html", &scratch.work).expect("the page is in the work folder");
    let how = How {
        program: &program,
        work: &scratch.work,
        confine: &Confine::Unconfined,
        profiles: &profiles,
        env: vec![(SCENARIO_VAR.to_owned(), "draws".to_owned())],
        total: Duration::from_secs(30),
        waits: waits(),
        as_root: false,
        cpus: 1,
        card: true,
        devices: Vec::new(),
    };
    let looked = look(&how, &target, &CancellationToken::new())
        .await
        .expect("the fake answers");
    assert_eq!(looked.report.rendering, Rendering::NoWebGl);
    assert_eq!(
        looked.report.load,
        Load::NotIn(Millis::new(0)),
        "the page was not opened: a look that cannot be used is not spent on the page"
    );
    assert_eq!(looked.report.frames, Frames::NotAsked);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_page_that_crashes_with_the_card_is_looked_at_again_in_software_before_it_is_called_a_crash()
 {
    let scratch = Scratch::new("card-crashes");
    let log = scratch.root.join("starts.log");
    let seat = seat_on_card(&scratch, &log, OnCard::Crashes, Graphics::Card);
    let cx = cx_unconfined(&scratch, seat, "draws");
    let text = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look runs again in software and answers")
        .text()
        .to_owned();
    assert!(
        text.contains("the browser crashed with it, so this look was run again in software"),
        "{text}"
    );
    assert!(
        !text.contains("crash: the page's renderer crashed"),
        "a crash the card caused is not left as the page's: {text}"
    );
    let starts = starts_of(&log);
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(asked_for_the_card(&starts[0]), "{starts:?}");
    assert!(!asked_for_the_card(&starts[1]), "{starts:?}");
}

#[cfg(target_os = "linux")]
fn device_folder_without_nodes(scratch: &Scratch) -> PathBuf {
    let dev = scratch.root.join("dev");
    fs::create_dir_all(dev.join("dri/by-path")).expect("the dri folder");
    fs::create_dir_all(dev.join("nvidia-caps")).expect("the caps folder");
    for file in ["nvidiactl", "nvidia0", "dri/card0", "dri/renderD128"] {
        fs::write(dev.join(file), "").expect("a file named as a node");
    }
    dev
}

#[cfg(target_os = "linux")]
fn sandbox_confines(scratch: &Scratch) -> bool {
    matches!(
        sandbox(scratch).confine(&["/work".to_owned()]),
        Ok(Confine::Work(_))
    )
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn under_the_sandbox_a_look_with_no_graphics_node_to_open_is_not_asked_and_says_so_and_the_run_keeps_to_software()
 {
    let scratch = Scratch::new("card-no-node");
    if !sandbox_confines(&scratch) {
        return;
    }
    let seat = PageSeat::new(
        Browsers::Found(Browser::chromium(scratch.fake())),
        scratch.profiles(),
    )
    .with_graphics(Graphics::Card)
    .with_device_folder(device_folder_without_nodes(&scratch));
    let cx = cx(&scratch, seat, "draws", Sight::Unknown);
    for look in 1..=2 {
        let text = run_tool(&cx, r#"{"path":"index.html"}"#)
            .await
            .expect("the look")
            .text()
            .to_owned();
        if look == 1 {
            assert!(
                text.contains(
                    "graphics: the graphics card was asked for and no graphics device node was found for the browser to open under the sandbox"
                ),
                "{text}"
            );
        } else {
            assert!(
                !text.contains("graphics:"),
                "the run keeps to software and says it once: {text}"
            );
        }
        assert!(text.contains("webgl: in software"), "look {look}: {text}");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_seat_asked_for_the_card_opens_the_confined_browser_the_nodes_its_device_folder_lists() {
    let scratch = Scratch::new("card-seat-nodes");
    if !sandbox_confines(&scratch) {
        println!("SKIP a_seat_asked_for_the_card: this machine cannot enforce a sandbox");
        return;
    }
    let dev = scratch.root.join("dev");
    fs::create_dir_all(dev.join("dri")).expect("the dri folder");
    let node = dev.join("nvidia0");
    if !make_node(&node) {
        println!("SKIP a_seat_asked_for_the_card: a device node can be made by root only");
        return;
    }
    let seat = PageSeat::new(
        Browsers::Found(Browser::chromium(needing_browser(&scratch, &node))),
        scratch.profiles(),
    )
    .with_graphics(Graphics::Card)
    .with_device_folder(dev);
    let cx = cx(&scratch, seat, "draws", Sight::Unknown);
    let text = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the browser opened its node and started")
        .text()
        .to_owned();
    assert!(text.contains("webgl: ANGLE (NVIDIA"), "{text}");
    assert!(!text.contains("graphics:"), "{text}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn with_the_setting_off_the_browser_is_never_asked_for_the_card() {
    let scratch = Scratch::new("card-off");
    let log = scratch.root.join("starts.log");
    let seat = seat_on_card(&scratch, &log, OnCard::Draws, Graphics::Software);
    let cx = cx_unconfined(&scratch, seat, "draws");
    let text = run_tool(&cx, r#"{"path":"index.html"}"#)
        .await
        .expect("the look")
        .text()
        .to_owned();
    assert!(text.contains("webgl: in software"), "{text}");
    assert!(!text.contains("graphics:"), "{text}");
    let starts = starts_of(&log);
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert!(!asked_for_the_card(&starts[0]), "{starts:?}");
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
        cpus: super::cpus::BROWSER_CPUS,
        card: false,
        devices: Vec::new(),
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
    assert!(matches!(error, PageError::Cancelled), "{error:?}");
    assert_eq!(scratch.profiles_left(), 0);
}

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

#[cfg(target_os = "linux")]
fn cx_unconfined(scratch: &Scratch, seat: PageSeat, scenario: &str) -> ToolCx {
    ToolCx::new(scratch.work.clone(), Arc::new(LocalExecutor::default()))
        .with_shell(ShellConfig {
            env: ShellEnv::new([(SCENARIO_VAR, scenario)]),
            ..ShellConfig::under(SandboxState::resolve(
                SandboxChoice::Named(Sandbox::Off),
                &Probe::detect(),
                Some(scratch.profiles()),
                &[],
            ))
        })
        .with_page(seat.with_waits(waits()))
        .with_sight(Sight::Unknown)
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
    assert_eq!(why, "it ended before it answered (exit status: 3)");
    assert!(stderr.contains("fake: something broke"), "{stderr}");
    assert_eq!(scratch.profiles_left(), 0);
}

#[tokio::test]
async fn a_browser_whose_own_sandbox_cannot_start_is_named_with_the_cause_and_the_fix() {
    let scratch = Scratch::new("nosandbox");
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

fn as_root(made: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(made).is_ok_and(|meta| meta.uid() == 0)
}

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
