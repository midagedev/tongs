//! `page`: open a page in a headless browser and say what a person opening it would see: the errors it raised, the
//! requests that failed, whether it drew anything and kept drawing, and, when the engine takes images, the picture.
//!
//! The browser is one of the Chromium family the host found ([`Search`]), driven over its debugging pipe (`wire`), with
//! a fresh profile in the session's temp folder that is removed after the look. The page runs in the browser's own
//! sandbox (off only where tongs runs as root, and the result says so); on Linux, under a sandboxed session, the browser
//! itself is started under the session's Landlock rules, so it writes only in the work folder and the temp folder. A
//! page may load files of the work folder and nothing outside it: every `file://` request is decided against the work
//! folder before the browser reads it.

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

/// The look's bound when the host names none, from the browser's first answer (its start has [`Waits::start`]).
// PIN(2026-12-12): design value: the steps' own bounds ([`Waits`]) fit a page that loads, draws and is pictured in 20 s
// [m: the round's probe: 3.5 to 6.0 s for pages that answered, 9.7 s for one that drew a frame in 11 s]; a page that
// takes longer is reported as what was seen by then.
pub(crate) const DEFAULT_TOTAL: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

/// Whether tongs runs as root, where a Chromium browser starts only without its own sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunsAs {
    /// Another user: the browser's sandbox stays on.
    #[default]
    User,
    /// Root: the browser is started with `--no-sandbox`, and every result says so.
    Root,
}

/// Whether the harness opens the pages a session changed before it accepts the end of a turn (design §7.10, the stop
/// check).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageCheck {
    /// It does: the default.
    #[default]
    BeforeEnd,
    /// It does not (`page_check = false`, `--no-page-check`): the model's own `page` calls still work.
    Off,
}

/// What `page` needs from the host: the browser it found, where a profile is made when the session has no temp folder,
/// and the bounds. The host builds it from its environment and its config (R18); the default found no browser.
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
    /// No browser: every call says none was looked for.
    fn default() -> Self {
        Self::new(Browsers::Missing(Missing::default()), PathBuf::new())
    }
}

impl PageSeat {
    /// A seat with `browsers` as the host found them; a profile is made below `profiles`, or below `/tmp` when a profile
    /// there would be too deep for the browser's socket.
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

    /// This seat with `folder` as where the graphics device nodes are listed from when a look asks for the card (the host's
    /// `/dev` unless a host says another).
    #[must_use]
    pub fn with_device_folder(mut self, folder: PathBuf) -> Self {
        self.device_folder = folder;
        self
    }

    /// This seat with `cpus` as the most CPUs the browser is started on (Linux): the count is of the CPUs this process
    /// may use, so a machine with no more has none held.
    #[must_use]
    pub const fn with_cpus(mut self, cpus: usize) -> Self {
        self.cpus = cpus;
        self
    }

    /// This seat with `graphics` deciding whether looks ask the browser for the machine's graphics card. What the first
    /// look finds is kept for every look of the seat and its clones, which is the run.
    #[must_use]
    pub fn with_graphics(mut self, graphics: Graphics) -> Self {
        self.graphics = graphics;
        self
    }

    /// This seat with the stop check of pages set to `check`.
    #[must_use]
    pub const fn with_check(mut self, check: PageCheck) -> Self {
        self.check = check;
        self
    }

    /// Whether the harness opens changed pages before a turn ends.
    #[must_use]
    pub const fn check(&self) -> PageCheck {
        self.check
    }

    /// This seat with `total` as the look's bound, from the browser's first answer.
    #[must_use]
    pub const fn with_total(mut self, total: Duration) -> Self {
        self.total = total;
        self
    }

    /// This seat with `waits` as each step's bound.
    #[must_use]
    pub const fn with_waits(mut self, waits: Waits) -> Self {
        self.waits = waits;
        self
    }

    /// This seat for a process that runs as `runs_as`.
    #[must_use]
    pub const fn running_as(mut self, runs_as: RunsAs) -> Self {
        self.runs_as = runs_as;
        self
    }

    /// The browser, or where the host looked.
    #[must_use]
    pub const fn browsers(&self) -> &Browsers {
        &self.browsers
    }

    /// The look's bound, from the browser's first answer.
    #[must_use]
    pub const fn total(&self) -> Duration {
        self.total
    }
}

/// Why a page could not be looked at.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PageError {
    /// The address is not a file of the work folder nor a web address on this machine.
    #[error(
        "page_not_local: {address} is not a page on this machine — open an .html file of the work folder or an http://localhost address"
    )]
    NotLocal {
        /// The address as given.
        address: String,
    },
    /// The profile folder could not be made.
    #[error(
        "page_profile: the browser's profile folder could not be made ({detail}) — check that the temp folder or /tmp can be written"
    )]
    Profile {
        /// What failed.
        detail: String,
    },
    /// The browser could not be started.
    #[error(
        "browser_not_started: the browser could not be started ({detail}) — name a Chrome or Chromium program with the config key browser"
    )]
    Start {
        /// What failed.
        detail: String,
    },
    /// The browser started and did not answer its first command.
    #[error(
        "browser_no_answer: the browser started and {why}; it wrote: {stderr} — name another Chrome or Chromium program with the config key browser"
    )]
    NoAnswer {
        /// What it did instead.
        why: String,
        /// The last of what it wrote to its standard error.
        stderr: String,
    },
    /// The browser ended at start because its own sandbox cannot start on this machine.
    #[error(
        "browser_no_sandbox: the browser's own sandbox cannot start on this machine, so it ended at start; on Ubuntu 23.10 and later AppArmor keeps a program it has no profile for from making user namespaces, which the sandbox needs — give this browser an AppArmor profile that allows them (Chromium's docs/security/apparmor-userns-restrictions.md), or install its setuid sandbox helper; tongs does not start a browser with its sandbox off for you. It wrote: {stderr}"
    )]
    NoSandbox {
        /// What it wrote to its standard error.
        stderr: String,
    },
    /// The pipe to the browser failed.
    #[error("browser_pipe: the pipe to the browser failed ({detail}) — try again")]
    Pipe {
        /// What failed.
        detail: String,
    },
    /// The token fired.
    #[error("cancelled: the look was cancelled — nothing more was done")]
    Cancelled,
}

impl PageError {
    /// The stable name, the first word of its text.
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

    /// The text the model reads: what happened and what to do next.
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

/// What a page is: a file of the work folder, or a web address on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A file, placed in the work folder.
    File(WorkPath),
    /// A web address on this machine.
    Web(String),
}

impl Target {
    /// The page `requested` names: a local web address as it is, anything else a path of the work folder.
    ///
    /// # Errors
    ///
    /// [`PageError::NotLocal`] for a web address of another host; the work folder's refusal for a path outside it.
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

    /// The page as a report names it.
    #[must_use]
    pub(crate) fn shown(&self) -> &str {
        match self {
            Self::File(path) => path.shown(),
            Self::Web(address) => address,
        }
    }

    /// The address the browser is sent to.
    fn address(&self) -> String {
        match self {
            Self::File(path) => url::file_address(path.as_path()),
            Self::Web(address) => address.clone(),
        }
    }
}

/// What one look came to: the report, with the picture when one was taken, or no browser to look with.
pub(crate) enum Opened {
    /// The page was opened.
    Looked {
        /// What was seen.
        report: Box<PageReport>,
        /// The picture, png bytes, when one was taken.
        png: Option<Vec<u8>>,
    },
    /// No browser to open it in.
    NoBrowser(Missing),
}

/// Opens `target` as the session's seat and sandbox say: the one path the tool and the harness's stop check share.
///
/// # Errors
///
/// [`PageError`] when the browser cannot be started or used, or `cancel` fires.
///
/// # Cancel safety
///
/// On the token the browser's group is killed and its profile removed before this returns. Dropped, the group is killed
/// with the future; the profile is then left in the session's temp folder.
pub(crate) async fn open(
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
    // The profile goes in the host's folder for them, or in `/tmp` when that is too deep for the browser's socket
    // (`look::profile_parent`); under a session that confines its commands, the browser is held to the profile alone
    // (`look::narrowed`), wherever it is.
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
        // No node to reach the card by: the run keeps to software from here, as after any look that found it.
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
                // The run keeps to software from here: the browser did not take the request, and a second look with it
                // would end the same way.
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

/// The `page` tool.
pub struct PageTool {
    spec: ToolSpec,
}

impl PageTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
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

    /// # Cancel safety
    ///
    /// On the token the browser's process group is killed and its profile removed; nothing in the work folder changed.
    /// Dropped, the group is killed with the future.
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

/// The tool's result: the report's text, and the picture when the engine takes images.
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
