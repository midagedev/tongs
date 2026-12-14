mod base64;
mod browser;
mod cpus;
mod graphics;
mod look;
mod report;
mod script;
mod url;
mod wire;

use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub use browser::{Browser, Browsers, FoundBy, Located, Missing, Search};
pub use cpus::Cpus;
pub use graphics::Graphics;
pub use look::Waits;
pub use report::{
    Card, ErrorKind, FailedRequest, Finding, Frames, Listed, Load, NotUsed, OwnSandbox, PageFault,
    PageReport, Place, Rendering, Screen, Seconds, Shot, Verdict,
};

use super::cx::ToolCx;
use super::error::ToolError;
use super::name::ToolName;
use super::output::ToolOutput;
use super::plan::{Effect, Plan};
use super::registry::Tool;
use super::seam::BoxFuture;
use super::spec::ToolSpec;
use super::support::parse_args;
use crate::image::{CheckedImage, ImageLimits, LabeledImage};
use crate::sight::Sight;
use crate::workfolder::{WorkFolder, WorkPath};

const DESCRIPTION: &str = "Open a web page in a headless browser and report what it showed: uncaught errors and console errors with file:line, failed requests, whether anything was drawn, frames drawn after load, the title and the length of the visible text, and a screenshot when you can see images. path is an .html file in the work folder, or an http://localhost address of a server you started.";

const SCHEMA: &str = r#"{"type":"object","properties":{"path":{"type":"string","description":"An .html file in the work folder, or an http://localhost:PORT/ address."}},"required":["path"],"additionalProperties":false}"#;

// PIN(2026-12-12): design value: the steps' own bounds ([`Waits`]) fit a page that loads, draws and is pictured in 20 s
// [m: the round's probe: 3.5 to 6.0 s for pages that answered, 9.7 s for one that drew a frame in 11 s]; a page that
// takes longer is reported as what was seen by then.
pub(crate) const DEFAULT_TOTAL: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunsAs {
    #[default]
    User,
    Root,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageCheck {
    #[default]
    BeforeEnd,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageSeat {
    browsers: Browsers,
    profiles: PathBuf,
    total: Duration,
    waits: Waits,
    runs_as: RunsAs,
    check: PageCheck,
    cpus: usize,
    graphics: Graphics,
    found: graphics::Memory,
    device_folder: PathBuf,
}

impl Default for PageSeat {
    fn default() -> Self {
        Self::new(Browsers::Missing(Missing::default()), PathBuf::new())
    }
}

impl PageSeat {
    #[must_use]
    pub fn new(browsers: Browsers, profiles: PathBuf) -> Self {
        Self {
            browsers,
            profiles,
            total: DEFAULT_TOTAL,
            waits: Waits::default(),
            runs_as: RunsAs::User,
            check: PageCheck::BeforeEnd,
            cpus: cpus::BROWSER_CPUS,
            graphics: Graphics::Software,
            found: graphics::Memory::new(),
            device_folder: PathBuf::from(graphics::DEV),
        }
    }

    #[must_use]
    pub fn with_device_folder(mut self, folder: PathBuf) -> Self {
        self.device_folder = folder;
        self
    }

    #[must_use]
    pub const fn with_cpus(mut self, cpus: usize) -> Self {
        self.cpus = cpus;
        self
    }

    #[must_use]
    pub fn with_graphics(mut self, graphics: Graphics) -> Self {
        self.graphics = graphics;
        self
    }

    #[must_use]
    pub const fn with_check(mut self, check: PageCheck) -> Self {
        self.check = check;
        self
    }

    #[must_use]
    pub const fn check(&self) -> PageCheck {
        self.check
    }

    #[must_use]
    pub const fn with_total(mut self, total: Duration) -> Self {
        self.total = total;
        self
    }

    #[must_use]
    pub const fn with_waits(mut self, waits: Waits) -> Self {
        self.waits = waits;
        self
    }

    #[must_use]
    pub const fn running_as(mut self, runs_as: RunsAs) -> Self {
        self.runs_as = runs_as;
        self
    }

    #[must_use]
    pub const fn browsers(&self) -> &Browsers {
        &self.browsers
    }

    #[must_use]
    pub const fn total(&self) -> Duration {
        self.total
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PageError {
    #[error(
        "page_not_local: {address} is not a page on this machine — open an .html file of the work folder or an http://localhost address"
    )]
    NotLocal { address: String },
    #[error(
        "page_profile: the browser's profile folder could not be made ({detail}) — check that the temp folder or /tmp can be written"
    )]
    Profile { detail: String },
    #[error(
        "browser_not_started: the browser could not be started ({detail}) — name a Chrome or Chromium program with the config key browser"
    )]
    Start { detail: String },
    #[error(
        "browser_no_answer: the browser started and {why}; it wrote: {stderr} — name another Chrome or Chromium program with the config key browser"
    )]
    NoAnswer { why: String, stderr: String },
    #[error(
        "browser_no_sandbox: the browser's own sandbox cannot start on this machine, so it ended at start; on Ubuntu 23.10 and later AppArmor keeps a program it has no profile for from making user namespaces, which the sandbox needs — give this browser an AppArmor profile that allows them (Chromium's docs/security/apparmor-userns-restrictions.md), or install its setuid sandbox helper; tongs does not start a browser with its sandbox off for you. It wrote: {stderr}"
    )]
    NoSandbox { stderr: String },
    #[error("browser_pipe: the pipe to the browser failed ({detail}) — try again")]
    Pipe { detail: String },
    #[error("cancelled: the look was cancelled — nothing more was done")]
    Cancelled,
}

impl PageError {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NotLocal { .. } => "page_not_local",
            Self::Profile { .. } => "page_profile",
            Self::Start { .. } => "browser_not_started",
            Self::NoAnswer { .. } => "browser_no_answer",
            Self::NoSandbox { .. } => "browser_no_sandbox",
            Self::Pipe { .. } => "browser_pipe",
            Self::Cancelled => "cancelled",
        }
    }

    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::NotLocal { address } => format!(
                "{name}: {address} is not on this machine; page opens an .html file of the work folder or an http://localhost address."
            ),
            Self::Profile { .. }
            | Self::Start { .. }
            | Self::NoAnswer { .. }
            | Self::NoSandbox { .. }
            | Self::Pipe { .. } => {
                format!(
                    "{name}: the browser could not open the page ({self}); say that the page is not checked and why."
                )
            }
            Self::Cancelled => format!("{name}: the call was cancelled before it finished."),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    File(WorkPath),
    Web(String),
}

impl Target {
    pub(crate) fn of(requested: &str, work: &WorkFolder) -> Result<Self, ToolError> {
        let lower = requested.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return if url::is_local_web(requested) {
                Ok(Self::Web(requested.to_owned()))
            } else {
                Err(PageError::NotLocal {
                    address: requested.to_owned(),
                }
                .into())
            };
        }
        if lower.contains("://") {
            return Err(PageError::NotLocal {
                address: requested.to_owned(),
            }
            .into());
        }
        Ok(Self::File(work.resolve(requested)?))
    }

    #[must_use]
    pub(crate) fn shown(&self) -> &str {
        match self {
            Self::File(path) => path.shown(),
            Self::Web(address) => address,
        }
    }

    fn address(&self) -> String {
        match self {
            Self::File(path) => url::file_address(path.as_path()),
            Self::Web(address) => address.clone(),
        }
    }
}

pub(crate) enum Opened {
    Looked {
        report: Box<PageReport>,
        png: Option<Vec<u8>>,
    },
    NoBrowser(Missing),
}

// WHY: an `async fn` is built again in every crate that awaits it, and a boxed future is built once, here.
#[inline(never)]
pub(crate) fn open<'a>(
    target: &'a Target,
    cx: &'a ToolCx,
    cancel: &'a CancellationToken,
) -> BoxFuture<'a, Result<Opened, ToolError>> {
    Box::pin(opened(target, cx, cancel))
}

async fn opened(
    target: &Target,
    cx: &ToolCx,
    cancel: &CancellationToken,
) -> Result<Opened, ToolError> {
    let seat = cx.page();
    let browser = match &seat.browsers {
        Browsers::Found(browser) => browser,
        Browsers::Missing(missing) => return Ok(Opened::NoBrowser(missing.clone())),
    };
    let confine = cx
        .shell()
        .sandbox
        .confine(&cx.work().writable_roots())
        .map_err(|error| ToolError::Exec(super::shell::ExecError::Sandbox(error)))?;
    let profiles = seat.profiles.clone();
    let env: Vec<(String, String)> = cx
        .shell()
        .env
        .vars()
        .filter(|(name, _)| !look::PROFILE_VARS.contains(name))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let plan = graphics::plan(
        seat.graphics,
        seat.found.get(),
        matches!(confine, crate::tools::Confine::Work(_)),
        || graphics::devices(&seat.device_folder),
    );
    let asks = plan.asks;
    if plan.card != Card::NotAsked {
        seat.found.set(graphics::Found::Software);
    }
    let mut how = look::How {
        program: browser.path(),
        work: cx.work(),
        confine: &confine,
        profiles: &profiles,
        env,
        total: seat.total,
        waits: seat.waits,
        as_root: seat.runs_as == RunsAs::Root,
        cpus: seat.cpus,
        card: asks,
        devices: plan.devices,
    };
    let mut looked = look::look(&how, target, cancel).await;
    let mut card = plan.card;
    if asks {
        match graphics::judge(&looked) {
            graphics::Judged::Stands(found, kept) => {
                if found != graphics::Found::Untried {
                    seat.found.set(found);
                }
                card = kept;
            }
            graphics::Judged::Again(why) => {
                seat.found.set(graphics::Found::Software);
                how.card = false;
                how.devices.clear();
                looked = look::look(&how, target, cancel).await;
                card = Card::NotUsed(why);
            }
        }
    }
    match looked {
        Ok(look::Looked { mut report, png }) => {
            report.card = card;
            Ok(Opened::Looked {
                report: Box::new(report),
                png,
            })
        }
        Err(PageError::Cancelled) => Err(ToolError::Cancelled { partial: None }),
        Err(error) => Err(error.into()),
    }
}

pub struct PageTool {
    spec: ToolSpec,
}

impl PageTool {
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(ToolName::new("page")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }
}

impl Tool for PageTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        let target = Target::of(&args.path, cx.work())?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Browser {
                page: target.shown().to_owned(),
            }],
        ))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            let [Effect::Browser { .. }] = plan.effects() else {
                return Err(plan.foreign());
            };
            let target = Target::of(&args.path, cx.work())?;
            match open(&target, cx, cancel).await? {
                Opened::NoBrowser(missing) => Ok(ToolOutput::new(format!(
                    "{missing}. The page is not checked: say so, and how the user can open it."
                ))),
                Opened::Looked { report, png } => Ok(output(&report, png, cx.sight())),
            }
        })
    }
}

fn output(report: &PageReport, png: Option<Vec<u8>>, sight: Sight) -> ToolOutput {
    let text = report.text();
    let Some(png) = png else {
        return ToolOutput::new(text);
    };
    let Some(sees) = sight.sees() else {
        return ToolOutput::new(format!("{text}\nscreenshot: not sent ({})", sight.why()));
    };
    match CheckedImage::check(png, &ImageLimits::default()) {
        Ok(image) => {
            let label = format!(
                "Screenshot taken by page of {}: {}×{}",
                report.target,
                image.width(),
                image.height()
            );
            ToolOutput::new(format!(
                "{text}\nscreenshot: the image follows the tool results"
            ))
            .with_images(sees, vec![LabeledImage { label, image }])
        }
        Err(error) => ToolOutput::new(format!("{text}\nscreenshot: not sent ({error})")),
    }
}

#[cfg(test)]
mod tests;
