//! `grep`: a regular expression over the lines of the files below a path.

use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use ignore::Match;
use ignore::overrides::{Override, OverrideBuilder};
use regex::RegexBuilder;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::tree::{Flow, Found, Kind, Walker};
use super::{builtin_name, foreign_plan, plural, prefix_within};
use crate::tools::cx::{FileLimits, ToolCx};
use crate::tools::error::ToolError;
use crate::tools::output::ToolOutput;
use crate::tools::plan::{Effect, Plan};
use crate::tools::registry::Tool;
use crate::tools::seam::{BoxFuture, Bytes};
use crate::tools::spec::ToolSpec;
use crate::tools::support::{Stop, blocking, io_error, parse_args, push_fmt};
use crate::workfolder::WorkPath;
use crate::workfolder::beneath::Dir;

const DESCRIPTION: &str = "Search the lines of the files under a path for a regular expression and list each matching line as path:line: text. Files that .gitignore hides, the .git folder and binary files are skipped, and the result says how many. Set literal to search for the text as written.";

const SCHEMA: &str = r#"{"type":"object","properties":{"pattern":{"type":"string","description":"What to search for: a regular expression, or plain text with literal set."},"path":{"type":"string","description":"A file or folder to search. Default: the work folder."},"glob":{"type":"string","description":"Only search files whose path matches this glob, for example *.rs or src/**/*.toml."},"literal":{"type":"boolean","description":"Search for the pattern as plain text. Default false."},"ignore_case":{"type":"boolean","description":"Match letters of either case. Default false."}},"required":["pattern"],"additionalProperties":false}"#;

/// How much of a file's start is looked at for a NUL byte before the file is called binary.
// PIN(2026-12-09): design value; the same look git takes for its binary test is 8000 bytes [u: git `buffer_is_binary`].
const BINARY_PROBE_BYTES: usize = 8192;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    #[serde(default)]
    literal: bool,
    #[serde(default)]
    ignore_case: bool,
}

/// The `grep` tool.
pub struct GrepTool {
    spec: ToolSpec,
}

impl GrepTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("grep")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }
}

/// The one-line reason a pattern did not compile, from the parser's multi-line message.
fn why(error: &regex::Error) -> String {
    match error {
        regex::Error::Syntax(message) => message
            .lines()
            .find_map(|line| line.strip_prefix("error: "))
            .unwrap_or("syntax error")
            .to_owned(),
        regex::Error::CompiledTooBig(_) => "the pattern is too large".to_owned(),
        _ => "the pattern cannot be compiled".to_owned(),
    }
}

/// How far the matches have come against the list's room and the counting bound.
#[derive(Clone, Copy)]
enum Count {
    /// The list has room: every match so far is in it.
    Listing,
    /// The list is full: `beyond` more matches were counted and not listed.
    Beyond(usize),
    /// Counting reached its bound with `beyond` more matches than the list holds; there may be more.
    Bounded(usize),
}

impl Count {
    /// The count after one more match that the full list cannot hold, against `room` (the bound less the list).
    const fn then(self, room: usize) -> Self {
        let beyond = match self {
            Self::Listing => 1,
            Self::Beyond(beyond) | Self::Bounded(beyond) => beyond.saturating_add(1),
        };
        if beyond >= room {
            Self::Bounded(beyond)
        } else {
            Self::Beyond(beyond)
        }
    }

    /// Whether the walk can end: counting reached its bound.
    const fn done(self) -> bool {
        matches!(self, Self::Bounded(_))
    }
}

/// What the search skipped, for the footer.
#[derive(Default)]
struct Skipped {
    binary: usize,
    large: usize,
    links: usize,
}

impl Tool for GrepTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        compile(&args)?;
        // An empty path is the default too: some models send "" for an argument they leave out.
        let asked = args.path.as_deref().filter(|path| !path.trim().is_empty());
        let path = cx.work().resolve(asked.unwrap_or("."))?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Read(path)],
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
            let [Effect::Read(planned)] = plan.effects() else {
                return Err(foreign_plan(&plan));
            };
            let work = cx.work().clone();
            let planned = planned.clone();
            let limits = cx.files().clone();
            blocking(cancel, move |stop| {
                let regex = compile(&args)?;
                let start = work.recheck(&planned)?;
                let meta = start
                    .open_file()
                    .and_then(|file| file.metadata())
                    .map_err(|error| io_error("grep", &start, &error))?;
                let glob = args
                    .glob
                    .as_deref()
                    .map(|text| compile_glob(start.as_path(), text))
                    .transpose()?;
                let mut search = Search::new(regex, glob, &start, &limits, stop);
                let mut walker = Walker::new(&start, stop);
                if meta.is_dir() {
                    // Every file is opened below this directory, held open, with no link followed.
                    let held = start
                        .open_dir()
                        .map_err(|error| io_error("grep", &start, &error))?;
                    walker.walk(&held, usize::MAX, &mut |found| search.visit(found, &held))?;
                    if let Some(error) = search.failure.take() {
                        return Err(error);
                    }
                } else {
                    let shown = start.shown().to_owned();
                    search.file(start.open_file(), &shown)?;
                }
                Ok(ToolOutput::new(report(
                    &args.pattern,
                    start.shown(),
                    &search,
                    walker.left.ignored,
                )))
            })
            .await
        })
    }
}

/// One search in progress: the pattern, what it found and what it skipped.
struct Search<'a> {
    regex: regex::Regex,
    glob: Option<Override>,
    start: PathBuf,
    base: String,
    limits: &'a FileLimits,
    stop: &'a Stop,
    hits: Vec<String>,
    files_with_hits: usize,
    skipped: Skipped,
    count: Count,
    /// An error that ended the walk early; the walk's callback cannot return one.
    failure: Option<ToolError>,
}

impl<'a> Search<'a> {
    fn new(
        regex: regex::Regex,
        glob: Option<Override>,
        start: &WorkPath,
        limits: &'a FileLimits,
        stop: &'a Stop,
    ) -> Self {
        Self {
            regex,
            glob,
            start: start.as_path().to_path_buf(),
            base: start.shown().to_owned(),
            limits,
            stop,
            hits: Vec::new(),
            files_with_hits: 0,
            skipped: Skipped::default(),
            count: Count::Listing,
            failure: None,
        }
    }

    /// Called for each entry the walk finds, below `held`.
    fn visit(&mut self, found: Found, held: &Dir) -> Flow {
        match found.kind {
            Kind::Dir => return Flow::Continue,
            Kind::Link => {
                self.skipped.links += 1;
                return Flow::Continue;
            }
            Kind::File(_) => {}
        }
        let path = self.start.join(&found.rel);
        if let Some(rules) = &self.glob
            && !matches!(rules.matched(&path, false), Match::Whitelist(_))
        {
            return Flow::Continue;
        }
        let opened = held.open(&found.rel.split('/').collect::<Vec<_>>());
        let shown = if self.base == "." {
            found.rel
        } else {
            format!("{}/{}", self.base, found.rel)
        };
        match self.file(opened, &shown) {
            Ok(flow) => flow,
            Err(error) => {
                self.failure = Some(error);
                Flow::Stop
            }
        }
    }

    /// Searches one file, opened by the caller below a held directory; a file that cannot be opened or read, or is not
    /// text, is counted or passed over.
    fn file(&mut self, opened: io::Result<File>, shown: &str) -> Result<Flow, ToolError> {
        self.stop.check()?;
        let Ok(mut file) = opened else {
            return Ok(Flow::Continue);
        };
        let Ok(meta) = file.metadata() else {
            return Ok(Flow::Continue);
        };
        let limit = self.limits.grep_file_bytes.get();
        if meta.len() > limit {
            self.skipped.large += 1;
            return Ok(Flow::Continue);
        }
        // One byte past the limit is enough to tell a file that grew since its length was read.
        let mut bytes = Vec::new();
        if (&mut file)
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .is_err()
        {
            return Ok(Flow::Continue);
        }
        if Bytes::of_len(bytes.len()).get() > limit {
            self.skipped.large += 1;
            return Ok(Flow::Continue);
        }
        let probe = bytes
            .get(..BINARY_PROBE_BYTES.min(bytes.len()))
            .unwrap_or(&[]);
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) if !probe.contains(&0) => text,
            Ok(_) | Err(_) => {
                self.skipped.binary += 1;
                return Ok(Flow::Continue);
            }
        };
        let max_line = usize::try_from(self.limits.grep_line_bytes.get()).unwrap_or(usize::MAX);
        let before = self.hits.len();
        for (index, line) in text.lines().enumerate() {
            if !self.regex.is_match(line) {
                continue;
            }
            if self.hits.len() >= self.limits.grep_matches {
                // The list is full: the line is counted, not listed, until the count's bound.
                let room = self
                    .limits
                    .grep_count
                    .saturating_sub(self.hits.len())
                    .max(1);
                self.count = self.count.then(room);
                if self.count.done() {
                    break;
                }
                continue;
            }
            let shown_line = prefix_within(line, max_line);
            let cut = if shown_line.len() < line.len() {
                "…"
            } else {
                ""
            };
            self.hits
                .push(format!("{shown}:{}: {shown_line}{cut}", index + 1));
        }
        if self.hits.len() > before {
            self.files_with_hits += 1;
        }
        Ok(if self.count.done() {
            Flow::Stop
        } else {
            Flow::Continue
        })
    }
}

fn compile_glob(start: &Path, text: &str) -> Result<Override, ToolError> {
    let bad = |error: &ignore::Error| ToolError::BadArguments {
        tool: "grep".to_owned(),
        detail: format!("glob {text:?} is not valid ({error})"),
    };
    let mut builder = OverrideBuilder::new(start);
    builder.add(text).map_err(|error| bad(&error))?;
    builder.build().map_err(|error| bad(&error))
}

fn compile(args: &Args) -> Result<regex::Regex, ToolError> {
    let pattern = if args.literal {
        regex::escape(&args.pattern)
    } else {
        args.pattern.clone()
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(args.ignore_case)
        .build()
        .map_err(|error| ToolError::BadPattern {
            detail: why(&error),
        })
}

/// The result text: a header, the matching lines, and a footer for each thing left out.
fn report(pattern: &str, base: &str, search: &Search<'_>, ignored: usize) -> String {
    let hits = &search.hits;
    let mut out = if hits.is_empty() {
        format!("no matches for {pattern:?} in {base}\n")
    } else {
        format!(
            "{} {} in {} {} for {pattern:?} in {base}\n",
            hits.len(),
            plural(hits.len(), "match", "matches"),
            search.files_with_hits,
            plural(search.files_with_hits, "file", "files")
        )
    };
    for hit in hits {
        out.push_str(hit);
        out.push('\n');
    }
    let listed = hits.len();
    match search.count {
        Count::Listing => {}
        Count::Beyond(beyond) => push_fmt(
            &mut out,
            format_args!(
                "[{listed} of {} matches shown; narrow the pattern or the path to see the rest]\n",
                listed.saturating_add(beyond)
            ),
        ),
        Count::Bounded(beyond) => {
            let bound = listed.saturating_add(beyond);
            push_fmt(
                &mut out,
                format_args!(
                    "[{listed} of at least {bound} matches shown (counting stops at {bound}); narrow the pattern or the path to see the rest]\n"
                ),
            );
        }
    }
    let skipped = &search.skipped;
    let mut left: Vec<String> = Vec::new();
    if skipped.binary > 0 {
        left.push(format!(
            "{} binary or non-UTF-8 {}",
            skipped.binary,
            plural(skipped.binary, "file", "files")
        ));
    }
    if skipped.large > 0 {
        left.push(format!(
            "{} {} over the size limit",
            skipped.large,
            plural(skipped.large, "file", "files")
        ));
    }
    if skipped.links > 0 {
        left.push(format!(
            "{} symbolic {}",
            skipped.links,
            plural(skipped.links, "link", "links")
        ));
    }
    if ignored > 0 {
        left.push(format!(
            "{ignored} {} hidden by .gitignore",
            plural(ignored, "name", "names")
        ));
    }
    if !left.is_empty() {
        push_fmt(&mut out, format_args!("[skipped: {}]\n", left.join(", ")));
    }
    out.pop();
    out
}
