//! The stop check (design §6.2) through the run loop: a scripted engine writes a page and ends its turn, and the harness
//! opens the page in a fake browser (`tongs_fake::browser`, this test binary started again with the pipe) before it
//! accepts the end. The fake reads the page: a page with `fake:throws` in it throws, any other draws without an error.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NoteKind};
use tongs_core::events::Event;
use tongs_core::run::{NotChecked, RETURNS, SessionSpec, Stop, StopCheck, Toolset, UserInput};
use tongs_core::tools::{
    AllPermit, AllowAll, ApprovalMode, Browser, Browsers, Missing, ModeSeat, PageCheck, PageSeat,
    Probe, SandboxChoice, SandboxState, ShellConfig, ShellEnv, Waits,
};
use tongs_core::workfolder::WorkFolder;
use tongs_fake::browser::{SCENE_VAR, Scene};

use super::support::{ALL_TOOLS, Rig, Step, TempDir, drain, rig, toolset};

/// A page with nothing wrong.
const CLEAN: &str = "<!doctype html><title>World</title><p>A world.</p>";

/// A page the fake throws on.
const THROWS: &str = "<!doctype html><title>World</title><p>A world.</p><!-- fake:throws -->";

/// A page the fake draws and never pictures: no error, and no frame reaches the screen in the look's time.
const SLOW: &str = "<!doctype html><title>World</title><p>A world.</p><!-- fake:slow -->";

/// A page the fake throws on and never pictures.
const THROWS_AND_SLOW: &str =
    "<!doctype html><title>World</title><p>A world.</p><!-- fake:throws fake:slow -->";

/// The fake browser: does nothing unless a test of this file started it with a scene.
#[test]
#[ignore = "the fake browser the stop check's tests start as a process; run by the harness it does nothing"]
#[expect(
    clippy::disallowed_methods,
    reason = "the fake's scene reaches it through its environment, the one channel the driver gives a browser"
)]
fn fake_browser() {
    let scene = std::env::var(SCENE_VAR).ok();
    if let Some(scene) = scene.as_deref().and_then(Scene::word) {
        tongs_fake::browser::serve(scene).expect("started with the pipe");
    }
}

/// A folder for the work, one for the browser's profiles, and the program that starts the fake.
struct Place {
    work: TempDir,
    profiles: Profiles,
    fake: PathBuf,
}

/// The browser's profiles folder, in the system's temp folder: a profile must leave room for the browser's socket below
/// it (`page_profile` names one too deep), and the target folder the other test folders are in is too deep for that.
struct Profiles {
    path: PathBuf,
}

impl Profiles {
    fn new(test: &str) -> Self {
        let raw = std::env::temp_dir().join(format!("tongs-check-{test}-{}", std::process::id()));
        std::fs::remove_dir_all(&raw).ok();
        std::fs::create_dir_all(&raw).expect("the profiles folder");
        Self {
            path: std::fs::canonicalize(&raw).expect("the profiles folder resolved"),
        }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Profiles {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.path).ok();
    }
}

impl Place {
    fn new(test: &str) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let work = TempDir::new(&format!("check-{test}-work"));
        let profiles = Profiles::new(test);
        let exe = std::env::current_exe().expect("the test binary");
        let fake = profiles.join("fake-browser");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nexec '{}' check::fake_browser --exact --ignored --nocapture --test-threads=1 -q\n",
                exe.display()
            ),
        )
        .expect("the fake's program");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("runnable");
        Self {
            work,
            profiles,
            fake,
        }
    }

    fn found(&self) -> Browsers {
        Browsers::Found(Browser::chromium(self.fake.clone()))
    }

    /// The built-in tools with `browsers`, the check as `check` says, and the session in `mode`.
    fn tools(&self, browsers: Browsers, check: PageCheck, mode: ApprovalMode) -> Toolset {
        self.tools_waiting(browsers, check, mode, Duration::from_secs(8))
    }

    /// [`Place::tools`] with `shot` as how long a picture is waited for: a page the fake never pictures costs all of it.
    // PIN(2026-12-13): test value: 8 s is the product's bound (`Waits::default`), left for every page the fake pictures
    // at once; a test of a page it never pictures passes a short one.
    fn tools_waiting(
        &self,
        browsers: Browsers,
        check: PageCheck,
        mode: ApprovalMode,
        shot: Duration,
    ) -> Toolset {
        let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
        seat.set(mode).expect("a permitted mode");
        let waits = Waits {
            start: Duration::from_secs(10),
            frames: Duration::from_millis(300),
            shot,
            said: Duration::from_secs(2),
            ..Waits::default()
        };
        toolset(Arc::new(AllowAll))
            .shell(ShellConfig {
                env: ShellEnv::new([("PATH", "/usr/bin:/bin"), (SCENE_VAR, "page")]),
                // As a session runs: the machine's sandbox where it has one, with a temp folder the profile goes in.
                ..ShellConfig::under(SandboxState::resolve(
                    SandboxChoice::Default,
                    &Probe::detect(),
                    Some(self.profiles.path().to_path_buf()),
                    &[],
                ))
            })
            .page(
                PageSeat::new(browsers, self.profiles.path().to_path_buf())
                    .with_waits(waits)
                    .with_check(check),
            )
            .mode(seat)
    }

    fn spec(&self) -> SessionSpec {
        let mut names = ALL_TOOLS.to_vec();
        names.push("page");
        SessionSpec::new()
            .tools(names)
            .work(WorkFolder::new([self.work.path()]).expect("grant the test directory"))
    }
}

/// A call that writes `content` to `world.html`.
fn write(id: &'static str, content: &str) -> Step {
    Step::reply(&[]).call(
        id,
        "write",
        &json!({"path": "world.html", "content": content}),
    )
}

/// What one prompt came to: the run's end, every check it made, the check notes in its journal, and how many requests
/// the engine answered.
struct Ran {
    stop: Stop,
    checks: Vec<StopCheck>,
    notes: Vec<String>,
    requests: usize,
    /// The text of the run's last entry when it is an answer: what a host reads as the final answer.
    answer: Option<String>,
}

async fn run(place: &Place, tools: Toolset, steps: Vec<Step>) -> Ran {
    let rig: Rig = rig().toolset(tools).build(steps);
    let session = rig.harness.new_session(place.spec()).await.unwrap();
    let mut events = session.events();
    let end = session
        .prompt(
            UserInput::typed("make a world page"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let checks = drain(&mut events)
        .into_iter()
        .filter_map(|event| {
            if let Event::Checked { check, .. } = event {
                Some((*check).clone())
            } else {
                None
            }
        })
        .collect();
    let notes = rig
        .entries(session.id())
        .await
        .iter()
        .filter_map(|entry| {
            let EntryBody::Note(note) = &entry.body else {
                return None;
            };
            (note.note == NoteKind::Check).then(|| note.text.clone())
        })
        .collect();
    let answer = if let EntryBody::Assistant(assistant) = &end.last.body {
        Some(assistant.answer.text.clone())
    } else {
        None
    };
    Ran {
        stop: end.stop,
        checks,
        notes,
        requests: rig.engine.seen().len(),
        answer,
    }
}

fn clean_line(check: &StopCheck) -> &str {
    let StopCheck::Clean { lines } = check else {
        panic!("not clean: {check:?}");
    };
    assert_eq!(lines.len(), 1, "{lines:?}");
    &lines[0]
}

#[tokio::test]
async fn a_clean_page_is_opened_before_the_turn_ends_and_the_end_is_accepted() {
    let place = Place::new("clean");
    let tools = place.tools(place.found(), PageCheck::BeforeEnd, ApprovalMode::All);
    let ran = run(
        &place,
        tools,
        vec![write("c1", CLEAN), Step::reply(&["Done."])],
    )
    .await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(ran.requests, 2, "the end was accepted: no request after it");
    assert_eq!(
        ran.answer.as_deref(),
        Some("Done."),
        "the run ends on the answer, not on the note written after it"
    );
    assert_eq!(ran.checks.len(), 1, "{:?}", ran.checks);
    let line = clean_line(&ran.checks[0]);
    assert!(
        line.starts_with("world.html opened in Chrome 160 headless: no errors, "),
        "{line}"
    );
    assert_eq!(
        ran.checks[0].lines(),
        vec![format!("checked: {line}")],
        "the line a person reads"
    );
    assert_eq!(ran.notes.len(), 1, "the evidence is in the journal");
    assert!(
        ran.notes[0].starts_with(
            "Context from tongs, not from the user: before your turn ended, tongs opened"
        ),
        "{}",
        ran.notes[0]
    );
}

#[tokio::test]
async fn a_file_its_last_syntax_check_left_with_findings_is_named_beside_the_pages_and_hands_nothing_back()
 {
    let place = Place::new("syntax");
    let tools = place.tools(place.found(), PageCheck::BeforeEnd, ApprovalMode::All);
    let broken = Step::reply(&[]).call(
        "s1",
        "write",
        &json!({"path": "app.js", "content": "function draw() {\n  return 1;\n"}),
    );
    let ran = run(
        &place,
        tools,
        vec![broken, write("s2", CLEAN), Step::reply(&["Done."])],
    )
    .await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(ran.requests, 3, "a syntax record alone hands nothing back");
    let StopCheck::Clean { lines } = &ran.checks[0] else {
        panic!("the page is clean: {:?}", ran.checks);
    };
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("world.html opened in Chrome 160 headless: no errors, "));
    assert_eq!(
        lines[1],
        "app.js: 1 finding open at its last syntax check (balance scan)"
    );
    assert!(
        ran.notes[0].ends_with("; app.js: 1 finding open at its last syntax check (balance scan)."),
        "{}",
        ran.notes[0]
    );
}

#[tokio::test]
async fn findings_go_back_to_the_model_once_and_the_fixed_page_is_accepted() {
    let place = Place::new("once");
    let tools = place.tools(place.found(), PageCheck::BeforeEnd, ApprovalMode::All);
    let ran = run(
        &place,
        tools,
        vec![
            write("c1", THROWS),
            Step::reply(&["Done."]),
            write("c2", CLEAN),
            Step::reply(&["Fixed."]),
        ],
    )
    .await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(ran.requests, 4);
    assert_eq!(ran.checks.len(), 2, "{:?}", ran.checks);
    let StopCheck::Returned { nth: 1, lines } = &ran.checks[0] else {
        panic!("the first check hands back: {:?}", ran.checks[0]);
    };
    assert!(lines[0].contains("1 error, 1 failed request"), "{lines:?}");
    clean_line(&ran.checks[1]);
    assert!(
        ran.notes[0]
            .contains("- uncaught: \"TypeError: thing.go is not a function\" at world.html:3:9"),
        "the model reads the report: {}",
        ran.notes[0]
    );
    assert!(
        ran.notes[0].contains("When you end your turn, tongs opens them again."),
        "{}",
        ran.notes[0]
    );
}

#[tokio::test]
async fn findings_that_stay_after_two_returns_end_the_turn_shown_as_failing() {
    let place = Place::new("twice");
    let tools = place.tools(place.found(), PageCheck::BeforeEnd, ApprovalMode::All);
    let ran = run(
        &place,
        tools,
        vec![
            write("c1", THROWS),
            Step::reply(&["Done."]),
            Step::reply(&["Still done."]),
            Step::reply(&["Really done."]),
        ],
    )
    .await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(ran.requests, 4, "two returns, then the end is accepted");
    assert_eq!(
        ran.answer.as_deref(),
        Some("Really done."),
        "the run ends on the answer, not on the note written after it"
    );
    let kinds: Vec<&str> = ran
        .checks
        .iter()
        .map(|check| match check {
            StopCheck::Clean { .. } => "clean",
            StopCheck::Returned { .. } => "returned",
            StopCheck::Failing { .. } => "failing",
            StopCheck::NotChecked { .. } => "not checked",
            StopCheck::Held { .. } => "held",
        })
        .collect();
    assert_eq!(kinds, ["returned", "returned", "failing"]);
    assert_eq!(RETURNS, 2);
    assert!(
        ran.notes[1].contains("This is the last time tongs hands this back"),
        "{}",
        ran.notes[1]
    );
    let shown = ran.checks[2].lines();
    assert!(
        shown[0].starts_with("failing: world.html opened in Chrome 160 headless: 1 error"),
        "{shown:?}"
    );
}

#[tokio::test]
async fn a_page_that_is_only_slow_ends_the_turn_and_is_not_handed_back() {
    let place = Place::new("slow");
    let tools = place.tools_waiting(
        place.found(),
        PageCheck::BeforeEnd,
        ApprovalMode::All,
        Duration::from_millis(400),
    );
    let ran = run(
        &place,
        tools,
        vec![write("c1", SLOW), Step::reply(&["Done."])],
    )
    .await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(
        ran.requests, 2,
        "a page with no error and no frame in time is not handed back: no request after the end"
    );
    assert_eq!(ran.checks.len(), 1, "{:?}", ran.checks);
    let line = clean_line(&ran.checks[0]);
    assert!(
        line.starts_with("world.html opened in Chrome 160 headless: no errors, "),
        "{line}"
    );
    assert!(
        line.contains("slow: no frame reached the screen in "),
        "the line says what was and was not seen: {line}"
    );
    assert_eq!(ran.notes.len(), 1, "the evidence is in the journal");
    assert!(
        ran.notes[0].contains("slow: no frame reached the screen in "),
        "the model reads the fact: {}",
        ran.notes[0]
    );
}

#[tokio::test]
async fn a_slow_page_that_also_throws_is_still_handed_back() {
    let place = Place::new("slowthrows");
    let tools = place.tools_waiting(
        place.found(),
        PageCheck::BeforeEnd,
        ApprovalMode::All,
        Duration::from_millis(400),
    );
    let ran = run(
        &place,
        tools,
        vec![
            write("c1", THROWS_AND_SLOW),
            Step::reply(&["Done."]),
            write("c2", CLEAN),
            Step::reply(&["Fixed."]),
        ],
    )
    .await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(ran.requests, 4, "the error goes back once");
    let StopCheck::Returned { nth: 1, lines } = &ran.checks[0] else {
        panic!("the error hands the page back: {:?}", ran.checks[0]);
    };
    assert!(lines[0].contains("1 error"), "{lines:?}");
    assert!(
        lines[0].contains("no frame reached the screen in "),
        "the line keeps what the screen did: {lines:?}"
    );
    clean_line(&ran.checks[1]);
}

#[tokio::test]
async fn no_browser_ends_the_turn_saying_the_page_is_not_checked() {
    let place = Place::new("nobrowser");
    let missing = Browsers::Missing(Missing {
        looked: vec!["chromium on PATH".to_owned()],
        undriven: Vec::new(),
    });
    let tools = place.tools(missing, PageCheck::BeforeEnd, ApprovalMode::All);
    let ran = run(
        &place,
        tools,
        vec![write("c1", THROWS), Step::reply(&["Done."])],
    )
    .await;
    assert_eq!(ran.requests, 2);
    assert_eq!(
        ran.checks,
        vec![StopCheck::NotChecked {
            pages: vec!["world.html".to_owned()],
            why: NotChecked::NoBrowser("no browser found: looked for chromium on PATH".to_owned()),
        }]
    );
    assert_eq!(
        ran.checks[0].lines(),
        ["not checked: world.html: no browser found: looked for chromium on PATH"]
    );
    assert!(ran.notes.is_empty(), "nothing goes to the model");
}

#[tokio::test]
async fn the_check_turned_off_opens_nothing_and_says_so() {
    let place = Place::new("off");
    let tools = place.tools(place.found(), PageCheck::Off, ApprovalMode::All);
    let ran = run(
        &place,
        tools,
        vec![write("c1", THROWS), Step::reply(&["Done."])],
    )
    .await;
    assert_eq!(ran.requests, 2);
    assert_eq!(
        ran.checks,
        vec![StopCheck::NotChecked {
            pages: vec!["world.html".to_owned()],
            why: NotChecked::Off,
        }]
    );
    assert!(ran.notes.is_empty());
}

#[tokio::test]
async fn a_mode_that_asks_holds_the_check_back_and_names_the_way_to_allow_it() {
    let place = Place::new("ask");
    let tools = place.tools(place.found(), PageCheck::BeforeEnd, ApprovalMode::Ask);
    let ran = run(
        &place,
        tools,
        vec![write("c1", THROWS), Step::reply(&["Done."])],
    )
    .await;
    assert_eq!(ran.requests, 2);
    let [
        StopCheck::NotChecked {
            why: NotChecked::NotPermitted(why),
            ..
        },
    ] = ran.checks.as_slice()
    else {
        panic!("{:?}", ran.checks);
    };
    assert!(why.contains("mode ask"), "{why}");
    assert!(ran.notes.is_empty());
}

#[tokio::test]
async fn a_page_the_model_opened_after_its_last_change_is_not_opened_again() {
    let place = Place::new("opened");
    let tools = place.tools(place.found(), PageCheck::BeforeEnd, ApprovalMode::All);
    let ran = run(
        &place,
        tools,
        vec![
            write("c1", CLEAN),
            Step::reply(&[]).call("c2", "page", &json!({"path": "world.html"})),
            Step::reply(&["Done."]),
        ],
    )
    .await;
    assert_eq!(ran.requests, 3);
    assert!(ran.checks.is_empty(), "nothing was due: {:?}", ran.checks);
}

#[tokio::test]
async fn a_change_after_the_models_own_look_makes_the_page_due_again() {
    let place = Place::new("stale");
    let tools = place.tools(place.found(), PageCheck::BeforeEnd, ApprovalMode::All);
    let ran = run(
        &place,
        tools,
        vec![
            write("c1", CLEAN),
            Step::reply(&[]).call("c2", "page", &json!({"path": "world.html"})),
            write("c3", THROWS),
            Step::reply(&["Done."]),
            write("c4", CLEAN),
            Step::reply(&["Fixed."]),
        ],
    )
    .await;
    assert_eq!(ran.requests, 6);
    assert_eq!(ran.checks.len(), 2, "{:?}", ran.checks);
    assert!(
        matches!(ran.checks[0], StopCheck::Returned { nth: 1, .. }),
        "{:?}",
        ran.checks[0]
    );
    clean_line(&ran.checks[1]);
}
