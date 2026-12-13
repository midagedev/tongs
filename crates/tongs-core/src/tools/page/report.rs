//! What opening a page showed, as types: each observation is a value of its own, and only some of them are findings, the
//! things a person opening the page would notice as wrong ([`PageReport::findings`]). A frame rate is never a finding:
//! in a browser that draws in software it is the machine's as much as the page's, so it is reported and never judged.
//! Nor is a picture that did not come in time, when the page loaded with nothing wrong: nothing was seen, so nothing was
//! found, and the report comes to [`Verdict::Slow`] ([`PageReport::verdict`]), which hands nothing back.

use std::fmt;

use super::cpus::Cpus;
use crate::units::Millis;

/// How many items of a list a report shows; the rest are counted.
// PIN(2026-12-12): design value: a page that fails usually fails at its first error, and five fit in a few lines.
pub(crate) const SHOWN: usize = 5;

/// The most characters of one error text, one failed address or the title a report shows.
// PIN(2026-12-12): design value: a stack's first line and a CDN address fit; a page cannot fill a result with one line.
pub(crate) const LINE_CHARS: usize = 200;

/// The share of the screen, in thousandths, under which a screen that holds no visible text is called blank.
// PIN(2026-12-12): [m: the round's probe on three saved pages] a throwing WebGL page drew 9 thousandths (its HUD text) and
// a working one 193; one thousandth is a cursor-sized mark on 1280×800, so under it nothing was drawn.
pub(crate) const BLANK_UNDER: u32 = 1;

/// A place in a script: its address and its line and column, counted from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The file's name as the report shows it: the last part of its address.
    pub file: String,
    /// The line, from 1.
    pub line: u32,
    /// The column, from 1.
    pub column: u32,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

/// Where an error came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// An exception nothing caught.
    Uncaught,
    /// `console.error` (or `console.assert` that failed).
    Console,
    /// An error the browser logged itself: a blocked request, a policy, a script that did not parse.
    Browser,
}

impl ErrorKind {
    /// The word a report uses.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Uncaught => "uncaught",
            Self::Console => "console.error",
            Self::Browser => "browser",
        }
    }
}

/// One error the page raised.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageFault {
    /// Its kind.
    pub kind: ErrorKind,
    /// Its first line, cut at `LINE_CHARS`.
    pub text: String,
    /// Where it was thrown, when the browser said.
    pub at: Option<Place>,
    /// The first place on its stack that is in the page's own files, when it differs from `at`: the line the page can
    /// change.
    pub from: Option<Place>,
}

/// A request the page made that did not succeed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedRequest {
    /// The address, cut at `LINE_CHARS`.
    pub url: String,
    /// Why: an HTTP status, the browser's error, or tongs's refusal of a file outside the work folder.
    pub why: String,
}

/// A list a report shows the first items of, and how many there were.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed<T> {
    /// The first `SHOWN` items.
    pub first: Vec<T>,
    /// How many there were in all.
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
    /// Adds `item`: kept while fewer than `SHOWN` are, counted always.
    pub fn push(&mut self, item: T) {
        if self.first.len() < SHOWN {
            self.first.push(item);
        }
        self.total = self.total.saturating_add(1);
    }

    /// Whether nothing was added.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total == 0
    }
}

/// Whether and when the page's load event came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    /// It came this long after the page was asked for.
    At(Millis),
    /// It had not come when the wait ended.
    NotIn(Millis),
    /// The browser refused to open the page at all (the address is not there, the server did not answer).
    Refused,
}

/// What the page drew over the frame window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frames {
    /// The page never asked for a frame (`requestAnimationFrame`): a page that does not animate.
    NotAsked,
    /// The page asked for frames, and this many were drawn in `window`, with the longest stretch without one.
    Drawn {
        /// Frames drawn in the window.
        frames: u32,
        /// The window, from the load event (or the end of the wait for it).
        window: Millis,
        /// The longest stretch of the window with no frame.
        longest_gap: Millis,
    },
}

/// What the screen showed at the end, read from a screenshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// A picture was taken and read.
    Shot(Shot),
    /// The page painted no frame for the picture within `waited`: nothing new reached the screen.
    NotPainted {
        /// How long the picture was waited for.
        waited: Millis,
    },
    /// A picture was taken and could not be read (the helper page did not answer).
    Unread {
        /// Its size, width then height.
        size: (u32, u32),
    },
}

/// A screenshot and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shot {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The most common colour, `#rrggbb` (each channel read to 4 bits).
    pub main: String,
    /// The share of the screen, in thousandths, whose colour is not the most common one.
    pub other_per_mille: u32,
    /// How many colours it holds, each channel read to 4 bits (at most 4096).
    pub colours: u32,
}

/// How the browser draws WebGL, from its renderer string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rendering {
    /// On a graphics card.
    Hardware(String),
    /// In software: a low frame count may be the machine and not the page.
    Software(String),
    /// The browser offers no WebGL here.
    NoWebGl,
    /// The browser did not say.
    Unknown,
}

impl Rendering {
    /// The rendering a renderer string names: software for the known software rasterisers.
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

/// What asking the browser for the machine's graphics card came to in this look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Card {
    /// The look did not ask: the setting is off, this is not Linux, or an earlier look of the run found that the browser
    /// draws in software here.
    NotAsked,
    /// It asked, and the browser drew on a card (the `webgl:` line names it).
    Used,
    /// It asked, and the card was not used.
    NotUsed(NotUsed),
}

/// Why the card was not used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotUsed {
    /// The browser drew in software anyway: this machine has no card the browser can use.
    DrewInSoftware,
    /// The browser did not answer with the request; the look was run again without it.
    NoAnswer,
    /// The browser crashed with the request; the look was run again without it.
    Crashed,
    /// The browser had no WebGL with the request, or named no renderer; the look was run again without it.
    NoRenderer,
    /// The sandbox confines the browser and no graphics device node was found for it to open, so the card was not asked
    /// for and the look drew in software.
    NoNode,
}

impl Card {
    /// The line the report says it in, when there is something to say: asking and not getting the card is never silent.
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

/// Whether the browser's own sandbox held the page's scripts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnSandbox {
    /// It did.
    On,
    /// It was turned off because tongs runs as root, where Chromium refuses to start with it (`--no-sandbox`).
    OffAsRoot,
}

/// What opening a page showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageReport {
    /// The page as the report names it: the path in the work folder, or the address.
    pub target: String,
    /// The browser's own name and version, as it says them (`HeadlessChrome/131.0.6778.85`).
    pub browser: String,
    /// Whether its own sandbox held the page.
    pub own_sandbox: OwnSandbox,
    /// The load event.
    pub load: Load,
    /// The browser's error text when it refused to open the page (`net::ERR_FILE_NOT_FOUND`).
    pub refused: Option<String>,
    /// The errors, in the order they came.
    pub errors: Listed<PageFault>,
    /// The requests that failed.
    pub failed: Listed<FailedRequest>,
    /// The frames.
    pub frames: Frames,
    /// The screen.
    pub screen: Screen,
    /// How the browser draws WebGL.
    pub rendering: Rendering,
    /// The CPUs the browser was held to.
    pub cpus: Cpus,
    /// What asking for the graphics card came to.
    pub card: Card,
    /// The page's title, cut at `LINE_CHARS`; `None` when the page did not say.
    pub title: Option<String>,
    /// How many characters of text the page shows; `None` when the page did not say.
    pub text_chars: Option<u64>,
    /// Whether the renderer of the page crashed.
    pub crashed: bool,
    /// Whether the whole open stopped at its time bound before every step was done.
    pub cut: bool,
    /// How long the whole open took.
    pub took: Millis,
}

/// Something a person opening the page would notice as wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    /// The browser could not open it.
    Refused(String),
    /// It did not finish loading in time.
    NotLoaded(Millis),
    /// Its renderer crashed.
    Crashed,
    /// It raised errors.
    Errors(u32),
    /// Requests it made failed.
    Failed(u32),
    /// Nothing was drawn and no text shows.
    Blank,
}

/// What a report comes to: the one reading the stop check acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The page loaded, showed nothing wrong, and was pictured.
    Clean,
    /// The page loaded with no error and no frame reached the screen in this long, so no picture was taken: nothing is
    /// known of what it shows, and nothing is found. A browser that draws in software, a heavy page, a loaded machine:
    /// the look cannot tell them apart from a page that draws nothing, so it does not call the page failing.
    Slow(Millis),
    /// The page showed these things a person would notice as wrong, in the order they are met.
    Failing(Vec<Finding>),
}

impl Verdict {
    /// Whether the page is failing: the one case the stop check hands back to the model.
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

/// A duration as a report writes it: seconds with one decimal.
#[derive(Clone, Copy, Debug)]
pub struct Seconds(pub Millis);

impl fmt::Display for Seconds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Rounded to the nearest tenth: 5.98 s is 6.0 s, not 5.9 s.
        let tenths = self.0.get().saturating_add(50) / 100;
        write!(f, "{}.{} s", tenths / 10, tenths % 10)
    }
}

impl PageReport {
    /// The findings, in the order a person meets them. Empty: nothing was found, whether or not the page was pictured
    /// ([`Self::verdict`] tells a page that could not be pictured from a clean one).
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

    /// How long the picture was waited for in vain, when it was and the page was not refused: the browser said nothing
    /// of a page it refused, so no picture says nothing of it.
    const fn unpainted(&self) -> Option<Millis> {
        match (&self.screen, &self.refused) {
            (Screen::NotPainted { waited }, None) => Some(*waited),
            _ => None,
        }
    }

    /// What the report comes to: failing on its findings, else slow when the picture did not come, else clean. A page
    /// with findings is failing whether or not the picture came, and the picture's wait is still said ([`Self::line`]).
    #[must_use]
    pub fn verdict(&self) -> Verdict {
        let findings = self.findings();
        if !findings.is_empty() {
            return Verdict::Failing(findings);
        }
        self.unpainted().map_or(Verdict::Clean, Verdict::Slow)
    }

    /// The report the model reads as the tool's result: what was seen, one fact a line, the page's own words quoted.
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

    /// The errors, one a line, the page's words quoted.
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

    /// The failed requests, one a line.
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

    /// One line for a person: what was opened, in what, and what it showed.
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

    /// The browser's name and major version, as a person calls it: `HeadlessChrome/131.0.6778.85` is `Chrome 131`.
    fn browser_name(&self) -> String {
        let (name, version) = self.browser.split_once('/').unwrap_or((&self.browser, ""));
        let name = name.strip_prefix("Headless").unwrap_or(name);
        match version.split('.').next().filter(|major| !major.is_empty()) {
            Some(major) => format!("{name} {major}"),
            None => name.to_owned(),
        }
    }
}

/// The words for a picture that did not come: no frame reached the screen in `waited`.
fn no_frame(waited: Millis) -> String {
    format!("no frame reached the screen in {}", Seconds(waited))
}

/// A share in thousandths, as a report writes it: a percentage with one decimal.
struct PerMille(u32);

impl fmt::Display for PerMille {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{} %", self.0 / 10, self.0 % 10)
    }
}

/// How many items `items` holds, as a count a report compares with a total.
fn count<T>(items: &[T]) -> u32 {
    u32::try_from(items.len()).unwrap_or(u32::MAX)
}

/// `text`'s first line, at most `chars` characters, with `…` where it was cut.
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
