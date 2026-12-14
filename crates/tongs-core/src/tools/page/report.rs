use std::fmt;

use super::cpus::Cpus;
use crate::units::Millis;

// PIN(2026-12-12): design value: a page that fails usually fails at its first error, and five fit in a few lines.
pub(crate) const SHOWN: usize = 5;

// PIN(2026-12-12): design value: a stack's first line and a CDN address fit; a page cannot fill a result with one line.
pub(crate) const LINE_CHARS: usize = 200;

// PIN(2026-12-12): [m: the round's probe on three saved pages] a throwing WebGL page drew 9 thousandths (its HUD text) and
// a working one 193; one thousandth is a cursor-sized mark on 1280×800, so under it nothing was drawn.
pub(crate) const BLANK_UNDER: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Uncaught,
    Console,
    Browser,
}

impl ErrorKind {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Uncaught => "uncaught",
            Self::Console => "console.error",
            Self::Browser => "browser",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageFault {
    pub kind: ErrorKind,
    pub text: String,
    pub at: Option<Place>,
    pub from: Option<Place>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedRequest {
    pub url: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed<T> {
    pub first: Vec<T>,
    pub total: u32,
}

impl<T> Default for Listed<T> {
    fn default() -> Self {
        Self {
            first: Vec::new(),
            total: 0,
        }
    }
}

impl<T> Listed<T> {
    pub fn push(&mut self, item: T) {
        if self.first.len() < SHOWN {
            self.first.push(item);
        }
        self.total = self.total.saturating_add(1);
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    At(Millis),
    NotIn(Millis),
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frames {
    NotAsked,
    Drawn {
        frames: u32,
        window: Millis,
        longest_gap: Millis,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Shot(Shot),
    NotPainted { waited: Millis },
    Unread { size: (u32, u32) },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub main: String,
    pub other_per_mille: u32,
    pub colours: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rendering {
    Hardware(String),
    Software(String),
    NoWebGl,
    Unknown,
}

impl Rendering {
    #[must_use]
    pub fn of(renderer: Option<&str>) -> Self {
        let Some(renderer) = renderer else {
            return Self::NoWebGl;
        };
        let lower = renderer.to_ascii_lowercase();
        let software = [
            "swiftshader",
            "llvmpipe",
            "softpipe",
            "software",
            "basic render",
        ]
        .iter()
        .any(|word| lower.contains(word));
        let named = cut(renderer, LINE_CHARS);
        if software {
            Self::Software(named)
        } else {
            Self::Hardware(named)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Card {
    NotAsked,
    Used,
    NotUsed(NotUsed),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotUsed {
    DrewInSoftware,
    NoAnswer,
    Crashed,
    NoRenderer,
    NoNode,
}

impl Card {
    fn line(self) -> Option<&'static str> {
        match self {
            Self::NotAsked | Self::Used => None,
            Self::NotUsed(NotUsed::DrewInSoftware) => Some(
                "graphics: the graphics card was asked for and the browser drew in software on this machine; later looks of this run do not ask",
            ),
            Self::NotUsed(NotUsed::NoAnswer) => Some(
                "graphics: the graphics card was asked for and the browser did not answer with it, so this look was run again in software; later looks of this run do not ask",
            ),
            Self::NotUsed(NotUsed::NoNode) => Some(
                "graphics: the graphics card was asked for and no graphics device node was found for the browser to open under the sandbox, so this look drew in software; later looks of this run do not ask",
            ),
            Self::NotUsed(NotUsed::NoRenderer) => Some(
                "graphics: the graphics card was asked for and the browser had no WebGL with it, so this look was run again in software; later looks of this run do not ask",
            ),
            Self::NotUsed(NotUsed::Crashed) => Some(
                "graphics: the graphics card was asked for and the browser crashed with it, so this look was run again in software; later looks of this run do not ask",
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnSandbox {
    On,
    OffAsRoot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageReport {
    pub target: String,
    pub browser: String,
    pub own_sandbox: OwnSandbox,
    pub load: Load,
    pub refused: Option<String>,
    pub errors: Listed<PageFault>,
    pub failed: Listed<FailedRequest>,
    pub frames: Frames,
    pub screen: Screen,
    pub rendering: Rendering,
    pub cpus: Cpus,
    pub card: Card,
    pub title: Option<String>,
    pub text_chars: Option<u64>,
    pub crashed: bool,
    pub cut: bool,
    pub took: Millis,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    Refused(String),
    NotLoaded(Millis),
    Crashed,
    Errors(u32),
    Failed(u32),
    Blank,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Slow(Millis),
    Failing(Vec<Finding>),
}

impl Verdict {
    #[must_use]
    pub const fn is_failing(&self) -> bool {
        match self {
            Self::Failing(_) => true,
            Self::Clean | Self::Slow(_) => false,
        }
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) => write!(f, "the browser could not open it ({why})"),
            Self::NotLoaded(waited) => {
                write!(f, "it did not finish loading in {}", Seconds(*waited))
            }
            Self::Crashed => f.write_str("its page crashed"),
            Self::Errors(1) => f.write_str("1 error"),
            Self::Errors(count) => write!(f, "{count} errors"),
            Self::Failed(1) => f.write_str("1 failed request"),
            Self::Failed(count) => write!(f, "{count} failed requests"),
            Self::Blank => f.write_str("the screen is blank"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Seconds(pub Millis);

impl fmt::Display for Seconds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tenths = self.0.get().saturating_add(50) / 100;
        write!(f, "{}.{} s", tenths / 10, tenths % 10)
    }
}

impl PageReport {
    #[must_use]
    pub fn findings(&self) -> Vec<Finding> {
        let mut findings = Vec::new();
        if let Some(why) = &self.refused {
            findings.push(Finding::Refused(why.clone()));
        }
        if let Load::NotIn(waited) = self.load {
            findings.push(Finding::NotLoaded(waited));
        }
        if self.crashed {
            findings.push(Finding::Crashed);
        }
        if !self.errors.is_empty() {
            findings.push(Finding::Errors(self.errors.total));
        }
        if !self.failed.is_empty() {
            findings.push(Finding::Failed(self.failed.total));
        }
        if let Screen::Shot(shot) = &self.screen
            && shot.other_per_mille < BLANK_UNDER
            && self.text_chars.unwrap_or(0) == 0
        {
            findings.push(Finding::Blank);
        }
        findings
    }

    const fn unpainted(&self) -> Option<Millis> {
        match (&self.screen, &self.refused) {
            (Screen::NotPainted { waited }, None) => Some(*waited),
            _ => None,
        }
    }

    #[must_use]
    pub fn verdict(&self) -> Verdict {
        let findings = self.findings();
        if !findings.is_empty() {
            return Verdict::Failing(findings);
        }
        self.unpainted().map_or(Verdict::Clean, Verdict::Slow)
    }

    #[must_use]
    pub fn text(&self) -> String {
        let sandbox = match self.own_sandbox {
            OwnSandbox::On => "",
            OwnSandbox::OffAsRoot => ", its sandbox off as tongs runs as root",
        };
        let mut lines = vec![format!(
            "page {}: opened in {} (headless{sandbox}) in {}",
            self.target,
            self.browser,
            Seconds(self.took)
        )];
        lines.push(match (&self.refused, self.load) {
            (Some(why), _) => format!("load: refused by the browser ({why})"),
            (None, Load::At(at)) => format!("load: done {} after opening", Seconds(at)),
            (None, Load::NotIn(waited)) => format!("load: not done after {}", Seconds(waited)),
            (None, Load::Refused) => "load: refused by the browser".to_owned(),
        });
        if self.crashed {
            lines.push("crash: the page's renderer crashed".to_owned());
        }
        lines.extend(self.error_lines());
        lines.extend(self.failed_lines());
        lines.push(match self.frames {
            Frames::NotAsked => "frames: the page asked for none (it does not animate)".to_owned(),
            Frames::Drawn {
                frames,
                window,
                longest_gap,
            } => format!(
                "frames: {frames} drawn in the {} after load; the longest stretch without one {}{}",
                Seconds(window),
                Seconds(longest_gap),
                if matches!(self.rendering, Rendering::Software(_)) {
                    "; this browser draws in software on this machine, so the count is this machine's speed and not the page's speed on a person's graphics card, and is no finding about the page"
                } else {
                    ""
                }
            ),
        });
        lines.push(match &self.screen {
            Screen::Shot(shot) if shot.colours <= 1 => format!(
                "screen: {}×{}, all one colour ({})",
                shot.width, shot.height, shot.main
            ),
            Screen::Shot(shot) => format!(
                "screen: {}×{}, {} differs from its main colour {}; {} colours",
                shot.width,
                shot.height,
                PerMille(shot.other_per_mille),
                shot.main,
                shot.colours
            ),
            Screen::NotPainted { waited } => format!(
                "screen: no picture: the page painted no frame in {}",
                Seconds(*waited)
            ),
            Screen::Unread {
                size: (width, height),
            } => format!("screen: {width}×{height}, not read"),
        });
        if let Verdict::Slow(waited) = self.verdict() {
            lines.push(format!(
                "slow: the page loaded with no error, and {}; what it shows was not seen, so this is no finding and no pass",
                no_frame(waited)
            ));
        }
        lines.push(match &self.rendering {
            Rendering::Hardware(renderer) => format!("webgl: {renderer}"),
            Rendering::Software(renderer) => format!(
                "webgl: in software ({renderer}): a low frame count may be this machine, not the page"
            ),
            Rendering::NoWebGl => "webgl: not available in this browser".to_owned(),
            Rendering::Unknown => "webgl: the browser did not say".to_owned(),
        });
        lines.extend(self.card.line().map(str::to_owned));
        if self.cpus == Cpus::Refused {
            lines.push(format!(
                "cpus: {}; the browser's CPU time may be several times what it needs",
                self.cpus
            ));
        }
        let title = self
            .title
            .as_deref()
            .map_or_else(|| "not known".to_owned(), |title| format!("{title:?}"));
        let text = self.text_chars.map_or_else(
            || "not known".to_owned(),
            |chars| format!("{chars} characters"),
        );
        lines.push(format!("title: {title}; visible text: {text}"));
        if self.cut {
            lines.push(
                "stopped at the time bound: the lines above are what was seen by then".to_owned(),
            );
        }
        lines.join("\n")
    }

    fn error_lines(&self) -> Vec<String> {
        if self.errors.is_empty() {
            return vec!["errors: none".to_owned()];
        }
        let mut lines = vec![format!("errors: {}", self.errors.total)];
        for fault in &self.errors.first {
            let at = match (&fault.at, &fault.from) {
                (Some(at), Some(from)) => format!(" at {at}, from {from}"),
                (Some(at), None) => format!(" at {at}"),
                (None, Some(from)) => format!(" from {from}"),
                (None, None) => String::new(),
            };
            lines.push(format!("- {}: {:?}{at}", fault.kind.word(), fault.text));
        }
        let more = self.errors.total.saturating_sub(count(&self.errors.first));
        if more > 0 {
            lines.push(format!("- and {more} more"));
        }
        lines
    }

    fn failed_lines(&self) -> Vec<String> {
        if self.failed.is_empty() {
            return vec!["failed requests: none".to_owned()];
        }
        let mut lines = vec![format!("failed requests: {}", self.failed.total)];
        for failed in &self.failed.first {
            lines.push(format!("- {} ({})", failed.url, failed.why));
        }
        let more = self.failed.total.saturating_sub(count(&self.failed.first));
        if more > 0 {
            lines.push(format!("- and {more} more"));
        }
        lines
    }

    #[must_use]
    pub fn line(&self) -> String {
        let verdict = self.verdict();
        let seen = match &verdict {
            Verdict::Failing(findings) => {
                let mut parts: Vec<String> = findings.iter().map(ToString::to_string).collect();
                parts.extend(self.unpainted().map(no_frame));
                parts.join(", ")
            }
            Verdict::Clean | Verdict::Slow(_) => {
                let mut parts = vec!["no errors".to_owned()];
                if let Frames::Drawn { frames, window, .. } = self.frames {
                    parts.push(format!("{frames} frames in {}", Seconds(window)));
                }
                if let Verdict::Slow(waited) = verdict {
                    parts.push(format!("slow: {}", no_frame(waited)));
                }
                if let Rendering::Software(_) = self.rendering {
                    parts.push(
                        "software rendering: the frame count is this machine's speed, not the page's"
                            .to_owned(),
                    );
                }
                parts.join(", ")
            }
        };
        format!(
            "{} opened in {} headless: {seen}",
            self.target,
            self.browser_name()
        )
    }

    fn browser_name(&self) -> String {
        let (name, version) = self.browser.split_once('/').unwrap_or((&self.browser, ""));
        let name = name.strip_prefix("Headless").unwrap_or(name);
        match version.split('.').next().filter(|major| !major.is_empty()) {
            Some(major) => format!("{name} {major}"),
            None => name.to_owned(),
        }
    }
}

fn no_frame(waited: Millis) -> String {
    format!("no frame reached the screen in {}", Seconds(waited))
}

struct PerMille(u32);

impl fmt::Display for PerMille {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{} %", self.0 / 10, self.0 % 10)
    }
}

fn count<T>(items: &[T]) -> u32 {
    u32::try_from(items.len()).unwrap_or(u32::MAX)
}

#[must_use]
pub(crate) fn cut(text: &str, chars: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let mut kept: String = line.chars().take(chars).collect();
    if line.chars().nth(chars).is_some() {
        kept.push('…');
    }
    kept
}

#[cfg(test)]
mod tests;
