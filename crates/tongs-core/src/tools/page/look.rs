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

pub(super) const BINDING: &str = "__tongs_page";

// PIN(2026-12-12): design value: a laptop's common window; 1280 and 800 are under the 2048 a side an image may have
// (`crate::image::MAX_SIDE`), so the picture is sent as taken.
pub(super) const VIEWPORT: (u32, u32) = (1280, 800);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waits {
    pub start: Duration,
    pub load: Duration,
    pub frames: Duration,
    pub shot: Duration,
    pub helper: Duration,
    pub said: Duration,
    pub close: Duration,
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

// PIN(2026-12-12): the systems' own sizes (Linux `sys/un.h`, macOS `sys/un.h`). The browser's first act is a socket at
// `$TMPDIR/org.chromium.Chromium.XXXXXX/SingletonSocket`, and a path over this ends it at start [m: the built binary on
// a Linux machine, profile `/tmp/tongs-sandbox-<pid>-<20 digits>-0/tongs-page-<pid>-0`: "Socket path too long", signal 6].
#[cfg(target_os = "linux")]
pub(super) const SOCKET_PATH_MAX: usize = 107;
#[cfg(not(target_os = "linux"))]
pub(super) const SOCKET_PATH_MAX: usize = 103;

const SOCKET_BELOW: &str = "/org.chromium.Chromium.XXXXXX/SingletonSocket";

// PIN(2026-12-13): Chromium's fatal line in `zygote_host_impl_linux.cc` [m: a Chromium build run as `nobody` on a
// Linux machine with `kernel.apparmor_restrict_unprivileged_userns = 1` and no setuid helper: "No usable sandbox!"].
const NO_SANDBOX: &str = "No usable sandbox!";

// PIN(2026-12-13): the one short temp folder every Unix has. A macOS temp folder is 49 to 57 bytes
// (`/private/var/folders/xx/<30>/T/`) [m: this Mac 49, a CI runner 57], and 57 + 19 + 45 is over the 103 a socket
// path may have; `/private/tmp` with a profile name and the socket is 76.
const SHORT_PARENT: &str = "/tmp";

const NAME_LEAD: &str = "tongs-";

const NAME_DIGITS: usize = 12;

pub(super) const PROFILE_VARS: [&str; 5] = [
    "HOME",
    "TMPDIR",
    "MAC_CHROMIUM_TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
];

// PIN(2026-12-13): [m: one 20-CPU aarch64 machine, 4 CPUs held, software rendering, three saved Three.js pages, 3 looks
// each; only 2 s was tried] frames came 0.8 to 1.2 s apart and the picture took a frame or more after it was asked for.
// Asked 2 s (at most) before the window's end, a look took 4.6, 4.8 and 10.5 s, not 5.6, 6.2 and 10.8 s, and 16.5, 17.6 and
// 45.7 CPU-s, not 21.5, 24.0 and 46.5, with the same findings, frame counts and text. The heaviest page drew one frame in
// the whole window, a stretch as long as the window: a lead as long would ask for the picture at its start, so it is capped.
const SHOT_LEAD: Duration = Duration::from_secs(2);

const REQUESTS_KEPT: usize = 4096;
const FRAMES_KEPT: usize = 10_000;

pub(super) struct How<'a> {
    pub(super) program: &'a Path,
    pub(super) work: &'a WorkFolder,
    pub(super) confine: &'a Confine,
    pub(super) profiles: &'a Path,
    pub(super) env: Vec<(String, String)>,
    pub(super) total: Duration,
    pub(super) waits: Waits,
    pub(super) as_root: bool,
    pub(super) cpus: usize,
    pub(super) card: bool,
    pub(super) devices: Vec<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct Looked {
    pub(crate) report: PageReport,
    pub(crate) png: Option<Vec<u8>>,
}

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

#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().create(path)
}

async fn remove_profile(profile: PathBuf) {
    // WHY: the folder is in a temp folder, private to this user; a failure leaves bytes there, not state.
    tokio::task::spawn_blocking(move || std::fs::remove_dir_all(profile).ok())
        .await
        .ok();
}

pub(super) fn row_start(profile: &Path) -> usize {
    let digits = profile
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(NAME_LEAD))
        .unwrap_or_default();
    // WHY: the name was made by `random_name`, hex digits; a name that is not is the first row, which holds the same.
    u64::from_str_radix(digits, 16)
        .ok()
        .and_then(|digits| usize::try_from(digits).ok())
        .unwrap_or(0)
}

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

pub(super) fn narrowed(confine: &Confine, profile: &Path, devices: Vec<PathBuf>) -> Confine {
    match confine {
        Confine::Work(work) => Confine::Work(Arc::new(
            work.only(profile.to_owned()).with_devices(devices),
        )),
        Confine::Unconfined => Confine::Unconfined,
    }
}

async fn watch(
    how: &How<'_>,
    target: &Target,
    profile: &Path,
    started: Instant,
) -> Result<Looked, PageError> {
    let mut env = how.env.clone();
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
    // WHY: what the browser wrote is kept only for a browser that did not start.
    session.wire.end(Instant::now() + how.waits.close).await;
    report.took = elapsed(started);
    Ok(Looked { report, png })
}

fn stopped(why: String, stderr: &[u8]) -> PageError {
    let stderr = String::from_utf8_lossy(stderr).trim().to_owned();
    if stderr.contains(NO_SANDBOX) {
        PageError::NoSandbox { stderr }
    } else {
        PageError::NoAnswer { why, stderr }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Late,
    Closed,
    Exited(String),
    Refused(String),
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

#[derive(Default)]
struct Seen {
    errors: Listed<PageFault>,
    failed: Listed<FailedRequest>,
    requests: BTreeMap<String, String>,
    refused: BTreeSet<String>,
    asked: bool,
    frames: Vec<Instant>,
    loaded: Option<Instant>,
    said: Option<(String, u64)>,
    crashed: bool,
}

struct Session<'a> {
    wire: Wire,
    answers: Answers,
    work: &'a WorkFolder,
    page: Option<String>,
    base: String,
    seen: Seen,
    end: Instant,
    waits: Waits,
    card: bool,
}

impl Session<'_> {
    fn past_end(&self) -> bool {
        Instant::now() >= self.end
    }

    fn by(&self, wait: Duration) -> Instant {
        (Instant::now() + wait).min(self.end)
    }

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

    async fn answer(&mut self, id: u64, deadline: Instant) -> Result<Value, Step> {
        loop {
            if let Some(answer) = self.answers.take(id) {
                return answer.map_err(Step::Refused);
            }
            self.pump(deadline).await?;
        }
    }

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

    async fn until(&mut self, deadline: Instant, done: impl Fn(&Seen) -> bool) {
        while !done(&self.seen) {
            if self.pump(deadline).await.is_err() {
                return;
            }
        }
    }

    async fn steps(&mut self, address: &str, report: &mut PageReport) -> Option<Vec<u8>> {
        // WHY: a browser that will not deny downloads still runs the page; the profile folder is where a download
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
        self.until_picture_is_due(window_start, window_end).await;
        let shot = PictureAsk::ask(self, &page, window_end).await;
        self.until(window_end, |_| false).await;
        report.frames = self.frames(window_start, Instant::now().min(window_end));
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

    async fn until_picture_is_due(&mut self, start: Instant, end: Instant) {
        loop {
            let due = picture_due(&self.seen.frames, start, end, SHOT_LEAD);
            if Instant::now() >= due || self.pump(due).await.is_err() {
                return;
            }
        }
    }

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

    async fn decide(&mut self, params: &Value, session: Option<&str>) {
        let Some(request) = params.get("requestId").and_then(Value::as_str) else {
            return;
        };
        let address = params
            .pointer("/request/url")
            .and_then(Value::as_str)
            .unwrap_or_default();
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
        // WHY: the answer to this command is not waited for; a browser that is gone ends the look at the next read.
        self.wire.send(method, answer, session).await.ok();
    }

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

struct PictureAsk {
    asked: Option<u64>,
    at: Instant,
    by: Instant,
}

impl PictureAsk {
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
    let midpoint = last + end.saturating_duration_since(last) / 2;
    let after_longest = end.checked_sub(longest).unwrap_or(start);
    let earliest = end.checked_sub(lead).unwrap_or(start);
    earliest.max(after_longest.min(midpoint)).max(start)
}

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

fn said_of(value: Option<&Value>) -> Option<(String, u64)> {
    let value = value?;
    let title = value.get("title").and_then(Value::as_str)?.to_owned();
    let text = value.get("text").and_then(Value::as_u64)?;
    Some((title, text))
}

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

fn millis(duration: Duration) -> Millis {
    Millis::new(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}

fn elapsed(start: Instant) -> Millis {
    millis(start.elapsed())
}
