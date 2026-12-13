//! One look at a page: the browser started with a fresh profile, the page opened, watched for a bounded time, pictured,
//! and the browser ended with its whole process group.
//!
//! Every step has its own deadline and the look one more ([`super::PageSeat::total`], from the browser's first answer;
//! the start has its own, [`Waits::start`]); a step that misses its deadline is reported as what was seen by then,
//! never waited for past the bound. The page's own main thread is never waited on for a fact the harness needs: frames
//! and the load come out through a binding as they happen, and the renderer string and the reading of the picture are
//! asked of a second, blank page in a context of its own, whose renderer a busy page cannot hold up.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::graphics::CARD_FLAG;
use super::report::{
    Card, ErrorKind, FailedRequest, Frames, LINE_CHARS, Listed, Load, OwnSandbox, PageFault,
    PageReport, Place, Rendering, Screen, Shot, cut,
};
use super::wire::{Answers, Incoming, Quiet, Start, Wire};
use super::{PageError, Target, script, url};
use crate::tools::Confine;
use crate::units::Millis;
use crate::workfolder::WorkFolder;

/// The binding the page's injected script reports through.
pub(super) const BINDING: &str = "__tongs_page";

/// The viewport, in CSS pixels at one device pixel each: the picture's size.
// PIN(2026-12-12): design value: a laptop's common window; 1280 and 800 are under the 2048 a side an image may have
// (`crate::image::MAX_SIDE`), so the picture is sent as taken.
pub(super) const VIEWPORT: (u32, u32) = (1280, 800);

/// How long each step of a look may take, inside the look's bound ([`super::PageSeat::total`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waits {
    /// How long the browser has to answer its first command, from its start. The look's own bound
    /// ([`super::PageSeat::total`]) runs from that answer, so a slow start does not shorten the page's time.
    pub start: Duration,
    /// How long the load event is waited for.
    pub load: Duration,
    /// How long frames are counted, from the load event.
    pub frames: Duration,
    /// How long the picture is waited for: it needs the page to paint a frame.
    pub shot: Duration,
    /// How long the helper page has to read the picture, or to name the renderer.
    pub helper: Duration,
    /// How long the page has to say its title and text at the end.
    pub said: Duration,
    /// How long the browser has to close before its group is killed.
    pub close: Duration,
    /// Any other command's bound.
    pub step: Duration,
}

impl Default for Waits {
    // PIN(2026-12-12): design values. [m: the round's probe of three saved pages on a 20-core aarch64 machine drawing
    // WebGL in software] the browser answered in 0.1 s, the pages loaded in 0.3 to 0.6 s, a working heavy page drew its
    // second frame 3.2 s after load and its picture came in 2.4 to 3.3 s, and the slowest page drew one frame in 11 s.
    // PIN(2026-12-13): `start` 30 s, was 10 s. [d: a hosted Linux CI runner, its log's timestamps] a Chrome run as a
    // user wrote its first line (the sandbox's fatal one) about 7.4 s after it was started in one run, and had written
    // nothing when the 10 s ran out in the next; [m: the build machine, a 20-core aarch64 with NVMe] Chromium answered
    // 0.45 s after a start with its files out of the page cache and 0.06 to 0.08 s warm. 30 s is 4 times the slow start
    // that ended and 3 times the 10 s the other had not ended in; a browser that never answers costs it once per look.
    fn default() -> Self {
        Self {
            start: Duration::from_secs(30),
            load: Duration::from_secs(8),
            frames: Duration::from_secs(4),
            shot: Duration::from_secs(8),
            helper: Duration::from_secs(3),
            said: Duration::from_secs(1),
            close: Duration::from_secs(2),
            step: Duration::from_secs(5),
        }
    }
}

/// The longest path of a Unix socket, without its ending NUL: `sun_path` is 108 bytes on Linux, 104 on macOS.
// PIN(2026-12-12): the systems' own sizes (Linux `sys/un.h`, macOS `sys/un.h`). The browser's first act is a socket at
// `$TMPDIR/org.chromium.Chromium.XXXXXX/SingletonSocket`, and a path over this ends it at start [m: the built binary on
// a Linux machine, profile `/tmp/tongs-sandbox-<pid>-<20 digits>-0/tongs-page-<pid>-0`: "Socket path too long", signal 6].
#[cfg(target_os = "linux")]
pub(super) const SOCKET_PATH_MAX: usize = 107;
/// The longest path of a Unix socket, without its ending NUL: `sun_path` is 108 bytes on Linux, 104 on macOS.
#[cfg(not(target_os = "linux"))]
pub(super) const SOCKET_PATH_MAX: usize = 103;

/// What the browser puts below its temp folder for its socket: a folder of a fixed-length random name and the socket.
const SOCKET_BELOW: &str = "/org.chromium.Chromium.XXXXXX/SingletonSocket";

/// What a Chromium browser writes when it ends at start because its own sandbox cannot start on this machine.
// PIN(2026-12-13): Chromium's fatal line in `zygote_host_impl_linux.cc` [m: a Chromium build run as `nobody` on a
// Linux machine with `kernel.apparmor_restrict_unprivileged_userns = 1` and no setuid helper: "No usable sandbox!"].
const NO_SANDBOX: &str = "No usable sandbox!";

/// The folder a profile goes in when the host's folder for them is too deep for the socket below a profile.
// PIN(2026-12-13): the one short temp folder every Unix has. A macOS temp folder is 49 to 57 bytes
// (`/private/var/folders/xx/<30>/T/`) [m: this Mac 49, a CI runner 57], and 57 + 19 + 45 is over the 103 a socket
// path may have; `/private/tmp` with a profile name and the socket is 76.
const SHORT_PARENT: &str = "/tmp";

/// What a profile's name starts with; the rest is [`NAME_DIGITS`] random hex digits.
const NAME_LEAD: &str = "tongs-";

/// The random hex digits of a profile's name: 48 bits, so a name another user made first is a new draw, not a wait.
const NAME_DIGITS: usize = 12;

/// The variables that point the browser's own files at the profile folder. `MAC_CHROMIUM_TMPDIR` is the one a macOS
/// build reads for its temp folder before the system's.
pub(super) const PROFILE_VARS: [&str; 5] = [
    "HOME",
    "TMPDIR",
    "MAC_CHROMIUM_TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
];

/// The most the picture is asked for before the window ends ([`picture_due`]).
// PIN(2026-12-13): [m: one 20-CPU aarch64 machine, 4 CPUs held, software rendering, three saved Three.js pages, 3 looks
// each; only 2 s was tried] frames came 0.8 to 1.2 s apart and the picture took a frame or more after it was asked for.
// Asked 2 s (at most) before the window's end, a look took 4.6, 4.8 and 10.5 s, not 5.6, 6.2 and 10.8 s, and 16.5, 17.6 and
// 45.7 CPU-s, not 21.5, 24.0 and 46.5, with the same findings, frame counts and text. The heaviest page drew one frame in
// the whole window, a stretch as long as the window: a lead as long would ask for the picture at its start, so it is capped.
const SHOT_LEAD: Duration = Duration::from_secs(2);

/// The most request addresses remembered, to name a request that failed.
const REQUESTS_KEPT: usize = 4096;
/// The most frames remembered.
const FRAMES_KEPT: usize = 10_000;

/// What a look needs from the session.
pub(super) struct How<'a> {
    /// The browser's program.
    pub(super) program: &'a Path,
    /// The work folder: the files a page of it may load.
    pub(super) work: &'a WorkFolder,
    /// What the browser runs under.
    pub(super) confine: &'a Confine,
    /// The folder its profile is made in.
    pub(super) profiles: &'a Path,
    /// The environment it gets.
    pub(super) env: Vec<(String, String)>,
    /// The look's bound, from the browser's first answer.
    pub(super) total: Duration,
    /// Each step's.
    pub(super) waits: Waits,
    /// Whether tongs runs as root, where Chromium starts only without its own sandbox.
    pub(super) as_root: bool,
    /// The most CPUs the browser is started on (Linux).
    pub(super) cpus: usize,
    /// Whether the browser is asked for the machine's graphics card ([`super::graphics`]).
    pub(super) card: bool,
    /// The graphics device nodes the browser may open for writing under a confining sandbox: the machine's
    /// ([`super::graphics::devices`]) when it is asked for the card, none otherwise.
    pub(super) devices: Vec<PathBuf>,
}

/// A look's result: the report, and the picture when one was taken.
#[derive(Debug)]
pub(crate) struct Looked {
    /// What was seen.
    pub(crate) report: PageReport,
    /// The picture, png bytes.
    pub(crate) png: Option<Vec<u8>>,
}

/// Opens `target` in the browser of `how` and watches it.
///
/// # Errors
///
/// [`PageError`] when the profile cannot be made, the browser cannot be started or does not answer, the pipe breaks,
/// or `cancel` fires.
///
/// # Cancel safety
///
/// On the token the browser's group is killed and its profile removed before this returns. Dropped, the group is
/// killed (the child and the group guard die with the future); the profile is then left in its temp folder.
pub(super) async fn look(
    how: &How<'_>,
    target: &Target,
    cancel: &CancellationToken,
) -> Result<Looked, PageError> {
    let profile = make_profile(profile_parent(how.profiles)).await?;
    if let Err(error) = fits(&profile) {
        remove_profile(profile).await;
        return Err(error);
    }
    let started = Instant::now();
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(PageError::Cancelled),
        looked = watch(how, target, &profile, started) => looked,
    };
    remove_profile(profile).await;
    result
}

/// Whether the socket the browser makes below `profile`, its temp folder, fits a socket's path: a profile too deep is
/// said by name, with its length, rather than met as a browser that ends at start.
pub(super) fn fits(profile: &Path) -> Result<(), PageError> {
    let socket = profile.as_os_str().len().saturating_add(SOCKET_BELOW.len());
    if socket <= SOCKET_PATH_MAX {
        return Ok(());
    }
    Err(PageError::Profile {
        detail: format!(
            "{} is too deep for the browser's socket below it ({socket} bytes, at most {SOCKET_PATH_MAX})",
            profile.display()
        ),
    })
}

/// The folder a profile is made in: `preferred` (the host's folder for them) as the system names it, when a profile
/// there leaves room for the browser's socket, else [`SHORT_PARENT`]. Short by construction: a deep temp folder (a
/// macOS one, a session's) never decides whether the browser can start.
pub(super) fn profile_parent(preferred: &Path) -> PathBuf {
    let named = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let preferred = named(preferred);
    let below = 1 + NAME_LEAD.len() + NAME_DIGITS + SOCKET_BELOW.len();
    if preferred.is_absolute()
        && preferred.as_os_str().len().saturating_add(below) <= SOCKET_PATH_MAX
    {
        preferred
    } else {
        named(Path::new(SHORT_PARENT))
    }
}

/// A profile's name: [`NAME_LEAD`] and [`NAME_DIGITS`] hex digits from the system's random source.
fn random_name() -> Result<String, PageError> {
    use ring::rand::{SecureRandom as _, SystemRandom};
    let mut bytes = [0_u8; NAME_DIGITS / 2];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| PageError::Profile {
            detail: "the system's random source failed".to_owned(),
        })?;
    let digits: String = bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0F])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    Ok(format!("{NAME_LEAD}{digits}"))
}

/// Makes a fresh profile folder below `parent`: private to this user (mode 0700) and made by this call, never one that
/// was there. `create` refuses a name that exists, a link included, and does not follow it, so in a shared folder such
/// as `/tmp` another user's file or link at the name is a new draw; the sticky bit of `/tmp` keeps others from moving
/// the folder once it is made, and the folder is removed after the look.
pub(super) async fn make_profile(parent: PathBuf) -> Result<PathBuf, PageError> {
    tokio::task::spawn_blocking(move || {
        let mut last = None;
        for _ in 0_u32..100 {
            let path = parent.join(random_name()?);
            match create_private(&path) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    last = Some(error);
                }
                Err(error) => {
                    return Err(PageError::Profile {
                        detail: format!("{}: {error}", path.display()),
                    });
                }
            }
        }
        Err(PageError::Profile {
            detail: format!(
                "{}: {}",
                parent.display(),
                last.map_or_else(|| "no free name".to_owned(), |error| error.to_string())
            ),
        })
    })
    .await
    .map_err(|error| PageError::Profile {
        detail: error.to_string(),
    })?
}

/// Makes the folder `path`, readable by this user alone; an existing name, a link included, is refused.
#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

/// Makes the folder `path` (no mode bits to set here); an existing name is refused.
#[cfg(not(unix))]
fn create_private(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().create(path)
}

/// Removes a profile folder; one that cannot be removed is left in the temp folder it was made in.
async fn remove_profile(profile: PathBuf) {
    // R4 reason: the folder is in a temp folder, private to this user; a failure leaves bytes there, not state.
    tokio::task::spawn_blocking(move || std::fs::remove_dir_all(profile).ok())
        .await
        .ok();
}

/// Where in the list of CPUs the row the browser is held to starts: from the random digits of the profile's name, so two
/// looks at once are not held to the same CPUs.
pub(super) fn row_start(profile: &Path) -> usize {
    let digits = profile
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(NAME_LEAD))
        .unwrap_or_default();
    // R4 reason: the name was made by `random_name`, hex digits; a name that is not is the first row, which holds the same.
    u64::from_str_radix(digits, 16)
        .ok()
        .and_then(|digits| usize::try_from(digits).ok())
        .unwrap_or(0)
}

/// The browser's arguments.
fn arguments(profile: &Path, as_root: bool, card: bool) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "--headless=new",
        "--remote-debugging-pipe",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-dev-shm-usage",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-default-apps",
        "--disable-extensions",
        "--disable-sync",
        // The person's keychain (macOS) and keyring (Linux) are not asked: the profile keeps its own keys.
        "--use-mock-keychain",
        "--password-store=basic",
        "--disable-crash-reporter",
        "--disable-breakpad",
        "--mute-audio",
        "--hide-scrollbars",
        "--enable-unsafe-swiftshader",
    ]
    .iter()
    .map(|flag| (*flag).to_owned())
    .collect();
    arguments.push(format!("--user-data-dir={}", profile.display()));
    arguments.push(format!("--window-size={},{}", VIEWPORT.0, VIEWPORT.1));
    if as_root {
        arguments.push("--no-sandbox".to_owned());
    }
    if card {
        arguments.push(CARD_FLAG.to_owned());
    }
    arguments.push("about:blank".to_owned());
    arguments
}

/// The browser's confinement: under a session that confines its commands, the same rules with the profile as the one
/// place the browser may write (it has no business writing the work folder), and `devices` (the graphics device nodes of
/// a browser asked to draw on the card, none otherwise) opened for writing; none where the session has none.
pub(super) fn narrowed(confine: &Confine, profile: &Path, devices: Vec<PathBuf>) -> Confine {
    match confine {
        Confine::Work(work) => Confine::Work(Arc::new(
            work.only(profile.to_owned()).with_devices(devices),
        )),
        Confine::Unconfined => Confine::Unconfined,
    }
}

/// The look itself, from the start of the browser to its end.
async fn watch(
    how: &How<'_>,
    target: &Target,
    profile: &Path,
    started: Instant,
) -> Result<Looked, PageError> {
    let mut env = how.env.clone();
    // The browser's own files (its caches, its key store, its temporary files) go to the profile, removed after the look.
    env.extend(
        PROFILE_VARS
            .iter()
            .map(|name| ((*name).to_owned(), profile.display().to_string())),
    );
    let confine = narrowed(how.confine, profile, how.devices.clone());
    let wire = Wire::start(Start {
        program: how.program,
        arguments: arguments(profile, how.as_root, how.card),
        env,
        confine: &confine,
        cwd: profile.to_owned(),
        cpus: (how.cpus, row_start(profile)),
    })
    .await?;
    let cpus = wire.cpus();
    let address = target.address();
    let mut session = Session {
        wire,
        answers: Answers::default(),
        work: how.work,
        page: None,
        base: url::directory(&address),
        seen: Seen::default(),
        // The start has its own bound; the look's runs from the browser's answer.
        end: started + how.waits.start,
        waits: how.waits,
        card: how.card,
    };
    let browser = match session
        .call("Browser.getVersion", json!({}), None, how.waits.start)
        .await
    {
        Ok(version) => version
            .get("product")
            .and_then(Value::as_str)
            .unwrap_or("a Chromium browser")
            .to_owned(),
        Err(step) => return Err(stopped(step.words(), &session.wire.kill().await)),
    };
    session.end = Instant::now() + how.total;
    let mut report = PageReport {
        target: target.shown().to_owned(),
        browser,
        own_sandbox: if how.as_root {
            OwnSandbox::OffAsRoot
        } else {
            OwnSandbox::On
        },
        load: Load::NotIn(Millis::new(0)),
        refused: None,
        errors: Listed::default(),
        failed: Listed::default(),
        frames: Frames::NotAsked,
        screen: Screen::NotPainted {
            waited: Millis::new(0),
        },
        rendering: Rendering::Unknown,
        cpus,
        card: Card::NotAsked,
        title: None,
        text_chars: None,
        crashed: false,
        cut: false,
        took: Millis::new(0),
    };
    let png = session.steps(&address, &mut report).await;
    if let Some(status) = session.wire.exited() {
        // The browser died during the look (a crash, a kill): what it saw is not a page's report.
        return Err(stopped(
            format!("ended during the look ({status})"),
            &session.wire.kill().await,
        ));
    }
    report.cut = session.past_end();
    let Seen {
        errors,
        failed,
        crashed,
        ..
    } = std::mem::take(&mut session.seen);
    report.errors = errors;
    report.failed = failed;
    report.crashed = crashed;
    // R4 reason: what the browser wrote is kept only for a browser that did not start.
    session.wire.end(Instant::now() + how.waits.close).await;
    report.took = elapsed(started);
    Ok(Looked { report, png })
}

/// The error of a browser that stopped answering (it ended, or its bound ran out) for `why`, with what it had written
/// to its standard error: a browser whose own sandbox cannot start is named as that, whichever way it stopped.
fn stopped(why: String, stderr: &[u8]) -> PageError {
    let stderr = String::from_utf8_lossy(stderr).trim().to_owned();
    if stderr.contains(NO_SANDBOX) {
        PageError::NoSandbox { stderr }
    } else {
        PageError::NoAnswer { why, stderr }
    }
}

/// Why a command got no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    /// Its deadline, or the look's, came first.
    Late,
    /// The browser closed its end.
    Closed,
    /// The browser's process ended, as its status says.
    Exited(String),
    /// The browser refused it, with its words.
    Refused(String),
    /// The pipe failed.
    Broken(PageError),
}

impl Step {
    fn words(&self) -> String {
        match self {
            Self::Late => "it did not answer in time".to_owned(),
            Self::Closed => "it closed the pipe".to_owned(),
            Self::Exited(status) => format!("it ended before it answered ({status})"),
            Self::Refused(why) => format!("it refused ({why})"),
            Self::Broken(error) => error.to_string(),
        }
    }
}

/// What the page did, collected from the events as they came.
#[derive(Default)]
struct Seen {
    errors: Listed<PageFault>,
    failed: Listed<FailedRequest>,
    requests: BTreeMap<String, String>,
    /// The addresses tongs refused, whose failure the browser reports again in its own words.
    refused: BTreeSet<String>,
    asked: bool,
    frames: Vec<Instant>,
    loaded: Option<Instant>,
    said: Option<(String, u64)>,
    crashed: bool,
}

/// The browser, the answers that came early, and what was seen.
struct Session<'a> {
    wire: Wire,
    answers: Answers,
    work: &'a WorkFolder,
    page: Option<String>,
    base: String,
    seen: Seen,
    end: Instant,
    waits: Waits,
    /// Whether the browser was asked for the graphics card: a look that finds it has no WebGL with the request ends at
    /// the renderer, for [`super::graphics`] to run again without it.
    card: bool,
}

impl Session<'_> {
    /// Whether the look's bound has passed.
    fn past_end(&self) -> bool {
        Instant::now() >= self.end
    }

    /// The earlier of `now + wait` and the look's end.
    fn by(&self, wait: Duration) -> Instant {
        (Instant::now() + wait).min(self.end)
    }

    /// Sends a command and waits for its answer, handling every event that comes meanwhile.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
        wait: Duration,
    ) -> Result<Value, Step> {
        let deadline = self.by(wait);
        let id = self.ask(method, params, session).await?;
        self.answer(id, deadline).await
    }

    /// Sends a command and returns its id: [`Session::answer`] takes the answer, whenever it is wanted.
    async fn ask(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<u64, Step> {
        self.wire
            .send(method, params, session)
            .await
            .map_err(Step::Broken)
    }

    /// The answer to command `id`, handling every event that comes until it does or `deadline` passes.
    async fn answer(&mut self, id: u64, deadline: Instant) -> Result<Value, Step> {
        loop {
            if let Some(answer) = self.answers.take(id) {
                return answer.map_err(Step::Refused);
            }
            self.pump(deadline).await?;
        }
    }

    /// Takes one message and handles it.
    async fn pump(&mut self, deadline: Instant) -> Result<(), Step> {
        match self.wire.next(deadline).await.map_err(Step::Broken)? {
            Ok(incoming) => {
                self.handle(incoming).await;
                Ok(())
            }
            Err(Quiet::Deadline) => Err(Step::Late),
            Err(Quiet::Closed) => Err(Step::Closed),
            Err(Quiet::Exited(status)) => Err(Step::Exited(status)),
        }
    }

    /// Handles every message until `deadline` or until `done` says so.
    async fn until(&mut self, deadline: Instant, done: impl Fn(&Seen) -> bool) {
        while !done(&self.seen) {
            if self.pump(deadline).await.is_err() {
                return;
            }
        }
    }

    /// The steps after the browser answered; returns the picture. What a step that failed did not see stays as the
    /// report's start says (not loaded, no picture, nothing known).
    async fn steps(&mut self, address: &str, report: &mut PageReport) -> Option<Vec<u8>> {
        // R4 reason: a browser that will not deny downloads still runs the page; the profile folder is where a download
        // would go, and it is removed after the look.
        self.call(
            "Browser.setDownloadBehavior",
            json!({"behavior": "deny"}),
            None,
            self.waits.step,
        )
        .await
        .ok();
        let helper = self.target().await.ok()?;
        report.rendering = match self
            .call(
                "Runtime.evaluate",
                json!({"expression": script::RENDERER, "returnByValue": true}),
                Some(&helper),
                self.waits.helper,
            )
            .await
        {
            Ok(answer) => Rendering::of(answer.pointer("/result/value").and_then(Value::as_str)),
            Err(_) => Rendering::Unknown,
        };
        if self.card
            && !matches!(
                report.rendering,
                Rendering::Hardware(_) | Rendering::Software(_)
            )
        {
            // The request took the browser's WebGL away or left it unreadable: no page can be looked at as it would be
            // without it, so the look ends here and is run again without the request.
            return None;
        }
        let page = self.target().await.ok()?;
        self.page = Some(page.clone());
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Runtime.enable", json!({})),
            ("Log.enable", json!({})),
            ("Network.enable", json!({})),
            (
                "Fetch.enable",
                json!({"patterns": [{"urlPattern": "file://*"}]}),
            ),
            (
                "Emulation.setDeviceMetricsOverride",
                json!({"width": VIEWPORT.0, "height": VIEWPORT.1, "deviceScaleFactor": 1, "mobile": false}),
            ),
            ("Runtime.addBinding", json!({"name": BINDING})),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": script::INJECTED}),
            ),
        ] {
            self.call(method, params, Some(&page), self.waits.step)
                .await
                .ok()?;
        }
        let opened = Instant::now();
        match self
            .call(
                "Page.navigate",
                json!({"url": address}),
                Some(&page),
                self.waits.step,
            )
            .await
        {
            Ok(answer) => {
                if let Some(error) = answer.get("errorText").and_then(Value::as_str) {
                    report.refused = Some(cut(error, LINE_CHARS));
                    report.load = Load::Refused;
                    return None;
                }
            }
            Err(Step::Refused(why)) => {
                report.refused = Some(cut(&why, LINE_CHARS));
                report.load = Load::Refused;
                return None;
            }
            Err(_) => return None,
        }
        let load_by = self.by(self.waits.load);
        self.until(load_by, |seen| seen.loaded.is_some()).await;
        report.load = match self.seen.loaded {
            Some(at) => Load::At(millis(at.saturating_duration_since(opened))),
            None => Load::NotIn(elapsed(opened)),
        };
        let window_start = Instant::now();
        let window_end = self.by(self.waits.frames);
        // The picture is asked for a frame early, so its wait runs under the window's end and not after it.
        self.until_picture_is_due(window_start, window_end).await;
        let shot = PictureAsk::ask(self, &page, window_end).await;
        self.until(window_end, |_| false).await;
        report.frames = self.frames(window_start, Instant::now().min(window_end));
        // The title and the text are asked for while the picture is on its way: both answers wait for a gap between the
        // page's frames, and a heavy page's gap is a second or more.
        let said = self
            .ask(
                "Runtime.evaluate",
                json!({"expression": script::SAID, "returnByValue": true}),
                Some(&page),
            )
            .await;
        let png = match self.picture(shot, report).await {
            Some(base64) => self.keep_picture(&helper, &base64, report).await,
            None => None,
        };
        let said = match said {
            Ok(id) => match self.answer(id, self.by(self.waits.said)).await {
                Ok(answer) => said_of(answer.pointer("/result/value")),
                Err(_) => None,
            },
            Err(_) => None,
        };
        if let Some((title, text)) = said.or_else(|| self.seen.said.clone()) {
            report.title = Some(cut(&title, LINE_CHARS));
            report.text_chars = Some(text);
        }
        png
    }

    /// A blank page in a browser context of its own, attached: its session id.
    async fn target(&mut self) -> Result<String, Step> {
        let context = self
            .call(
                "Target.createBrowserContext",
                json!({}),
                None,
                self.waits.step,
            )
            .await?;
        let context = context
            .get("browserContextId")
            .and_then(Value::as_str)
            .ok_or(Step::Late)?
            .to_owned();
        let target = self
            .call(
                "Target.createTarget",
                json!({"url": "about:blank", "browserContextId": context}),
                None,
                self.waits.step,
            )
            .await?;
        let target = target
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or(Step::Late)?
            .to_owned();
        let attached = self
            .call(
                "Target.attachToTarget",
                json!({"targetId": target, "flatten": true}),
                None,
                self.waits.step,
            )
            .await?;
        attached
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(Step::Late)
    }

    /// The frames drawn between `start` and `end`.
    fn frames(&self, start: Instant, end: Instant) -> Frames {
        if !self.seen.asked {
            return Frames::NotAsked;
        }
        let inside: Vec<Instant> = self
            .seen
            .frames
            .iter()
            .copied()
            .filter(|at| *at >= start && *at < end)
            .collect();
        let mut longest = Duration::ZERO;
        let mut last = start;
        for at in inside.iter().copied().chain(std::iter::once(end)) {
            longest = longest.max(at.saturating_duration_since(last));
            last = at;
        }
        Frames::Drawn {
            frames: u32::try_from(inside.len()).unwrap_or(u32::MAX),
            window: millis(end.saturating_duration_since(start)),
            longest_gap: millis(longest),
        }
    }

    /// The picture asked for, as the protocol sends it (png in base64); sets the report's screen to the wait when none came.
    async fn picture(&mut self, shot: PictureAsk, report: &mut PageReport) -> Option<String> {
        let taken = match shot.asked {
            Some(id) => self.answer(id, shot.by).await.ok().and_then(|answer| {
                answer
                    .get("data")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }),
            None => None,
        };
        if taken.is_none() {
            report.screen = Screen::NotPainted {
                waited: elapsed(shot.at),
            };
        }
        taken
    }

    /// Handles messages until the picture is due: a frame's time before the window ends ([`picture_due`]).
    async fn until_picture_is_due(&mut self, start: Instant, end: Instant) {
        loop {
            let due = picture_due(&self.seen.frames, start, end, SHOT_LEAD);
            if Instant::now() >= due || self.pump(due).await.is_err() {
                return;
            }
        }
    }

    /// Decodes the picture the browser sent, reads what it holds into the report's screen, and returns its bytes.
    async fn keep_picture(
        &mut self,
        helper: &str,
        base64: &str,
        report: &mut PageReport,
    ) -> Option<Vec<u8>> {
        let png = super::base64::decode(base64);
        let size = png
            .as_ref()
            .and_then(|bytes| {
                crate::image::CheckedImage::check(bytes.clone(), &crate::image::ImageLimits::none())
                    .ok()
            })
            .map_or(VIEWPORT, |image| (image.width(), image.height()));
        report.screen = self.read_picture(helper, base64, size).await;
        png
    }

    /// What the picture holds, read by the helper page.
    async fn read_picture(&mut self, helper: &str, base64: &str, size: (u32, u32)) -> Screen {
        match self
            .call(
                "Runtime.evaluate",
                json!({"expression": script::pixels(base64), "returnByValue": true, "awaitPromise": true}),
                Some(helper),
                self.waits.helper,
            )
            .await
        {
            Ok(answer) => answer
                .pointer("/result/value")
                .and_then(shot_of)
                .map_or(Screen::Unread { size }, Screen::Shot),
            Err(_) => Screen::Unread { size },
        }
    }

    /// Handles one message: an answer is kept, an event is read into what was seen.
    async fn handle(&mut self, incoming: Incoming) {
        if let Some(id) = incoming.id {
            self.answers.keep(id, incoming);
            return;
        }
        let Some(method) = incoming.method.as_deref() else {
            return;
        };
        let on_page = incoming.session.is_some() && incoming.session == self.page;
        let params = incoming.params.unwrap_or(Value::Null);
        match method {
            "Fetch.requestPaused" => self.decide(&params, incoming.session.as_deref()).await,
            "Inspector.targetCrashed" | "Target.targetCrashed"
                if on_page || method == "Target.targetCrashed" =>
            {
                self.seen.crashed = true;
            }
            _ if !on_page => {}
            "Page.loadEventFired" => {
                if self.seen.loaded.is_none() {
                    self.seen.loaded = Some(Instant::now());
                }
            }
            "Runtime.bindingCalled" => self.bound(&params),
            "Runtime.exceptionThrown" => self.thrown(&params),
            "Runtime.consoleAPICalled" => self.console(&params),
            "Log.entryAdded" => self.logged(&params),
            "Network.requestWillBeSent" => {
                if let (Some(id), Some(address)) = (
                    params.get("requestId").and_then(Value::as_str),
                    params.pointer("/request/url").and_then(Value::as_str),
                ) && self.seen.requests.len() < REQUESTS_KEPT
                {
                    self.seen.requests.insert(id.to_owned(), address.to_owned());
                }
            }
            "Network.loadingFailed" => {
                if params.get("canceled").and_then(Value::as_bool) == Some(true) {
                    return;
                }
                let address = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .and_then(|id| self.seen.requests.get(id))
                    .cloned()
                    .unwrap_or_default();
                if self.seen.refused.contains(&address) {
                    return;
                }
                let why = params
                    .get("errorText")
                    .and_then(Value::as_str)
                    .unwrap_or("failed");
                self.failed(&address, why);
            }
            "Network.responseReceived" => {
                let status = params
                    .pointer("/response/status")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if status >= 400 {
                    let address = params
                        .pointer("/response/url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    self.failed(&address, &format!("HTTP {status}"));
                }
            }
            _ => {}
        }
    }

    /// Records a failed request, but not the icon a browser asks for by itself.
    fn failed(&mut self, address: &str, why: &str) {
        let path = address.split(['?', '#']).next().unwrap_or(address);
        if path.ends_with("/favicon.ico") {
            return;
        }
        self.seen.failed.push(FailedRequest {
            url: cut(address, LINE_CHARS),
            why: cut(why, LINE_CHARS),
        });
    }

    /// Lets a request for a file through when the file is in the work folder, and fails it when it is not, so a page
    /// cannot put a file from outside the work folder on its screen.
    async fn decide(&mut self, params: &Value, session: Option<&str>) {
        let Some(request) = params.get("requestId").and_then(Value::as_str) else {
            return;
        };
        let address = params
            .pointer("/request/url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        // The lookup reads the disk (each link on the way is followed), so it runs off the async threads (R19).
        let inside = match url::file_path(address) {
            Some(path) => {
                let work = self.work.clone();
                tokio::task::spawn_blocking(move || {
                    work.resolve(&path.display().to_string()).is_ok()
                })
                .await
                .unwrap_or(false)
            }
            None => false,
        };
        let (method, answer) = if inside {
            ("Fetch.continueRequest", json!({"requestId": request}))
        } else {
            self.failed(address, "outside the work folder: tongs refused it");
            if self.seen.refused.len() < REQUESTS_KEPT {
                self.seen.refused.insert(address.to_owned());
            }
            (
                "Fetch.failRequest",
                json!({"requestId": request, "errorReason": "AccessDenied"}),
            )
        };
        // R4 reason: the answer to this command is not waited for; a browser that is gone ends the look at the next read.
        self.wire.send(method, answer, session).await.ok();
    }

    /// A message of the injected script: a first request for a frame, a frame, or the title and text at load.
    fn bound(&mut self, params: &Value) {
        if params.get("name").and_then(Value::as_str) != Some(BINDING) {
            return;
        }
        let payload = params
            .get("payload")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match payload.split_at_checked(1) {
            Some(("a", _)) => self.seen.asked = true,
            Some(("f", _)) => {
                self.seen.asked = true;
                if self.seen.frames.len() < FRAMES_KEPT {
                    self.seen.frames.push(Instant::now());
                }
            }
            Some(("l", said)) => {
                self.seen.said = serde_json::from_str::<Value>(said)
                    .ok()
                    .as_ref()
                    .and_then(|value| said_of(Some(value)));
            }
            Some(_) | None => {}
        }
    }

    /// An exception nothing caught.
    fn thrown(&mut self, params: &Value) {
        let Some(details) = params.get("exceptionDetails") else {
            return;
        };
        let text = details
            .pointer("/exception/description")
            .and_then(Value::as_str)
            .or_else(|| details.get("text").and_then(Value::as_str))
            .unwrap_or("an exception");
        let at = place(
            details.get("url").and_then(Value::as_str),
            details.get("lineNumber"),
            details.get("columnNumber"),
        );
        let from = self.own_frame(details.pointer("/stackTrace/callFrames"), at.as_ref());
        self.seen.errors.push(PageFault {
            kind: ErrorKind::Uncaught,
            text: cut(text, LINE_CHARS),
            at,
            from,
        });
    }

    /// A `console.error`, or a `console.assert` that failed.
    fn console(&mut self, params: &Value) {
        let kind = params.get("type").and_then(Value::as_str);
        if kind != Some("error") && kind != Some("assert") {
            return;
        }
        let words: Vec<String> = params
            .get("args")
            .and_then(Value::as_array)
            .map(|args| {
                args.iter()
                    .map(|arg| {
                        arg.get("value")
                            .map(|value| {
                                value
                                    .as_str()
                                    .map_or_else(|| value.to_string(), str::to_owned)
                            })
                            .or_else(|| {
                                arg.get("description")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let frames = params.pointer("/stackTrace/callFrames");
        let top = frames
            .and_then(Value::as_array)
            .and_then(|frames| frames.first());
        let at = top.and_then(|frame| {
            place(
                frame.get("url").and_then(Value::as_str),
                frame.get("lineNumber"),
                frame.get("columnNumber"),
            )
        });
        let from = self.own_frame(frames, at.as_ref());
        self.seen.errors.push(PageFault {
            kind: ErrorKind::Console,
            text: cut(&words.join(" "), LINE_CHARS),
            at,
            from,
        });
    }

    /// An error the browser logged: not one of the network's, which the failed requests already name.
    fn logged(&mut self, params: &Value) {
        let Some(entry) = params.get("entry") else {
            return;
        };
        if entry.get("level").and_then(Value::as_str) != Some("error")
            || entry.get("source").and_then(Value::as_str) == Some("network")
        {
            return;
        }
        let at = place(
            entry.get("url").and_then(Value::as_str),
            entry.get("lineNumber"),
            None,
        );
        self.seen.errors.push(PageFault {
            kind: ErrorKind::Browser,
            text: cut(
                entry
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                LINE_CHARS,
            ),
            at,
            from: None,
        });
    }

    /// The first frame of `frames` in the page's own files, when it is not `top`.
    fn own_frame(&self, frames: Option<&Value>, top: Option<&Place>) -> Option<Place> {
        frames?
            .as_array()?
            .iter()
            .filter(|frame| {
                frame
                    .get("url")
                    .and_then(Value::as_str)
                    .is_some_and(|address| !self.base.is_empty() && address.starts_with(&self.base))
            })
            .find_map(|frame| {
                place(
                    frame.get("url").and_then(Value::as_str),
                    frame.get("lineNumber"),
                    frame.get("columnNumber"),
                )
            })
            .filter(|own| Some(own) != top)
    }
}

/// The picture's request: its command (none when it could not be sent), when it was sent, and when its wait ends.
struct PictureAsk {
    asked: Option<u64>,
    at: Instant,
    by: Instant,
}

impl PictureAsk {
    /// Asks the page `page` for its picture. The wait is the same whenever the picture is asked for: `waits.shot` after the
    /// window's end (or after the ask, when that is later), so a picture asked for early has the time it asked early too.
    async fn ask(session: &mut Session<'_>, page: &str, window_end: Instant) -> Self {
        let at = Instant::now();
        let by = (at.max(window_end) + session.waits.shot).min(session.end);
        let asked = session
            .ask(
                "Page.captureScreenshot",
                json!({"format": "png"}),
                Some(page),
            )
            .await
            .ok();
        Self { asked, at, by }
    }
}

/// When to ask for the picture, so that it comes as the window ends: `end` less the longest stretch without a frame so
/// far (a stretch still going counts, and the one from the window's start to the first frame), at most `lead`. A picture
/// needs a frame of its own, which a page that draws in software takes as long to make as any other, so a page whose
/// frames come every second is asked a second before the window ends, and one that draws at 60 a second a frame before:
/// asked at the end, it would wait that long again after it. Never before `start`.
pub(super) fn picture_due(
    frames: &[Instant],
    start: Instant,
    end: Instant,
    lead: Duration,
) -> Instant {
    let mut longest = Duration::ZERO;
    let mut last = start;
    for at in frames
        .iter()
        .copied()
        .filter(|at| *at >= start && *at < end)
    {
        longest = longest.max(at.saturating_duration_since(last));
        last = at;
    }
    // The stretch still going is as long as the time since `last`, and equals the time left at their midpoint.
    let midpoint = last + end.saturating_duration_since(last) / 2;
    let after_longest = end.checked_sub(longest).unwrap_or(start);
    let earliest = end.checked_sub(lead).unwrap_or(start);
    earliest.max(after_longest.min(midpoint)).max(start)
}

/// A place from an address and a 0-based line and column, as the protocol counts them; the report counts from 1.
fn place(address: Option<&str>, line: Option<&Value>, column: Option<&Value>) -> Option<Place> {
    let address = address.filter(|address| !address.is_empty())?;
    let file = address
        .split(['?', '#'])
        .next()
        .unwrap_or(address)
        .rsplit('/')
        .next()
        .unwrap_or(address);
    let count = |value: Option<&Value>| {
        value
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .map_or(0, |n| n.saturating_add(1))
    };
    Some(Place {
        file: cut(file, LINE_CHARS),
        line: count(line),
        column: count(column),
    })
}

/// The title and text length the page said, from `{title, text}`.
fn said_of(value: Option<&Value>) -> Option<(String, u64)> {
    let value = value?;
    let title = value.get("title").and_then(Value::as_str)?.to_owned();
    let text = value.get("text").and_then(Value::as_u64)?;
    Some((title, text))
}

/// The reading of a picture, from the helper's `{w, h, colours, main, other}`.
fn shot_of(value: &Value) -> Option<Shot> {
    let number = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    Some(Shot {
        width: number("w")?,
        height: number("h")?,
        main: value.get("main").and_then(Value::as_str)?.to_owned(),
        other_per_mille: number("other")?,
        colours: number("colours")?,
    })
}

/// A duration as the report's unit.
fn millis(duration: Duration) -> Millis {
    Millis::new(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}

/// How long since `start`.
fn elapsed(start: Instant) -> Millis {
    millis(start.elapsed())
}
