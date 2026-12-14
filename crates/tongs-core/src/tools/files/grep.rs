use std::io::{self, Read as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use memchr::memmem;
use regex::RegexBuilder;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::tree::{Flow, Found, Kind, Walker};
use super::{builtin_name, plural};
use crate::tools::cx::{FileLimits, ToolCx};
use crate::tools::error::ToolError;
use crate::tools::glob::{GlobOverride, Match};
use crate::tools::output::ToolOutput;
use crate::tools::plan::{Effect, Plan};
use crate::tools::registry::Tool;
use crate::tools::seam::{BoxFuture, Bytes};
use crate::tools::spec::ToolSpec;
use crate::tools::support::{Stop, blocking, io_error, parse_args, push_fmt, special_file};
use crate::workfolder::beneath::Dir;
use crate::workfolder::{Opened, WorkPath};

const DESCRIPTION: &str = "Search the lines of the files under a path for a regular expression and list each matching line as path:line: text. Files that .gitignore hides, the .git folder and binary files are skipped, and the result says how many. Set literal to search for the text as written. Long matching lines are cut to a window around the match; read shows them whole.";

const SCHEMA: &str = r#"{"type":"object","properties":{"pattern":{"type":"string","description":"What to search for: a regular expression, or plain text with literal set."},"path":{"type":"string","description":"A file or folder to search. Default: the work folder."},"glob":{"type":"string","description":"Only search files whose path matches this glob, for example *.rs or src/**/*.toml."},"literal":{"type":"boolean","description":"Search for the pattern as plain text. Default false."},"ignore_case":{"type":"boolean","description":"Match letters of either case. Default false."}},"required":["pattern"],"additionalProperties":false}"#;

// PIN(2026-12-09): design value; the same look git takes for its binary test is 8000 bytes [u: git `buffer_is_binary`].
const BINARY_PROBE_BYTES: usize = 8192;

// PIN(2026-12-13): design value; 256 files balances work-stealing granularity against early-stop overhead on hit bounds.
const BATCH_SIZE: usize = 256;

// PIN(2026-12-13): design value; avoids thread-spawn cost on single-directory searches.
const PARALLEL_MIN: usize = 16;

// PIN(2026-12-13): design value; caps descriptor and memory fan-out on high-core hosts.
const MAX_WORKERS: usize = 8;

// PIN(2026-12-13): design value; covers typical source files without pinning 8 MiB per worker.
const MAX_REUSED_BUF: usize = 256 * 1024;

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

pub struct GrepTool {
    spec: ToolSpec,
}

impl GrepTool {
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("grep")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }
}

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

#[derive(Clone, Copy)]
enum Count {
    Listing,
    Beyond(usize),
    Bounded(usize),
}

impl Count {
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

    const fn done(self) -> bool {
        matches!(self, Self::Bounded(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skip {
    Binary,
    Large,
    Link,
    Special,
    Unreadable,
}

fn has_regex_meta(pattern: &str) -> bool {
    pattern.bytes().any(|b| {
        matches!(
            b,
            b'\\'
                | b'.'
                | b'+'
                | b'*'
                | b'?'
                | b'('
                | b')'
                | b'|'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b'^'
                | b'$'
                | b'\n'
                | b'\r'
        )
    })
}

enum Prefilter {
    Literal(Box<memmem::Finder<'static>>),
    WholeText(regex::Regex),
    LineOnly,
}

struct Matcher {
    regex: regex::Regex,
    prefilter: Prefilter,
}

impl Matcher {
    fn compile(args: &Args) -> Result<Self, ToolError> {
        let regex = compile(args)?;
        let is_plain_literal = (args.literal || !has_regex_meta(&args.pattern))
            && !args.ignore_case
            && !args.pattern.is_empty()
            && !args.pattern.contains('\n')
            && !args.pattern.contains('\r');
        let prefilter = if is_plain_literal {
            Prefilter::Literal(Box::new(
                memmem::Finder::new(args.pattern.as_bytes()).into_owned(),
            ))
        } else if !args.pattern.is_empty()
            && !args.pattern.contains("\\A")
            && !args.pattern.contains("\\z")
            && !args.pattern.contains("(?")
            && !args.pattern.contains('$')
        {
            let pattern = if args.literal {
                regex::escape(&args.pattern)
            } else {
                args.pattern.clone()
            };
            // WHY: no `.crlf(true)`, so `.` matches a bare `\r` as per-line matching does; a pattern with `$` stays on
            // `LineOnly` so CRLF endings keep exact `$` semantics.
            RegexBuilder::new(&pattern)
                .case_insensitive(args.ignore_case)
                .multi_line(true)
                .build()
                .map_or(Prefilter::LineOnly, Prefilter::WholeText)
        } else {
            Prefilter::LineOnly
        };
        Ok(Self { regex, prefilter })
    }

    fn may_match(&self, text: &str) -> bool {
        match &self.prefilter {
            Prefilter::Literal(finder) => finder.find(text.as_bytes()).is_some(),
            Prefilter::WholeText(whole) => whole.is_match(text),
            Prefilter::LineOnly => true,
        }
    }

    fn find_line(&self, line: &str) -> Option<(usize, usize)> {
        match &self.prefilter {
            Prefilter::Literal(finder) => finder
                .find(line.as_bytes())
                .map(|start| (start, start + finder.needle().len())),
            Prefilter::WholeText(_) | Prefilter::LineOnly => {
                self.regex.find(line).map(|m| (m.start(), m.end()))
            }
        }
    }
}

enum Pending {
    File {
        dir: Arc<Dir>,
        name: String,
        shown: String,
    },
    Skipped(Skip),
}

enum FileOutcome {
    Clean,
    Matched { hits: Vec<String>, extra: usize },
    Skipped(Skip),
}

#[derive(Clone, Copy)]
struct BatchBounds {
    file_bytes: u64,
    line_bytes: usize,
    list_cap: usize,
    total_cap: usize,
}

#[derive(Default)]
struct Skipped {
    binary: usize,
    large: usize,
    links: usize,
    special: usize,
    unreadable: usize,
}

impl Skipped {
    fn add(&mut self, skip: Skip) {
        let count = match skip {
            Skip::Binary => &mut self.binary,
            Skip::Large => &mut self.large,
            Skip::Link => &mut self.links,
            Skip::Special => &mut self.special,
            Skip::Unreadable => &mut self.unreadable,
        };
        *count = count.saturating_add(1);
    }
}

impl Tool for GrepTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        compile(&args)?;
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
                return Err(plan.foreign());
            };
            let work = cx.work().clone();
            let planned = planned.clone();
            let limits = cx.files().clone();
            blocking(cancel, move |stop| {
                let matcher = Matcher::compile(&args)?;
                let start = work.recheck(&planned)?;
                let opened = start
                    .open_file()
                    .map_err(|error| io_error("grep", &start, &error))?;
                let glob = args.glob.as_deref().map(compile_glob).transpose()?;
                let mut search = Search::new(matcher, glob, &start, &limits, stop);
                let mut walker = Walker::new(&start, stop).without_sizes();
                match opened {
                    Opened::Dir => {
                        let held = start
                            .open_dir()
                            .map_err(|error| io_error("grep", &start, &error))?;
                        walker.walk_in(&Arc::new(held), usize::MAX, &mut |dir, name, found| {
                            search.visit(dir, name, found)
                        })?;
                        search.finish_walk()?;
                    }
                    Opened::File { .. } => {
                        let shown = start.shown().to_owned();
                        search.single_file(Ok(opened), &shown)?;
                    }
                    Opened::Special(what) => return Err(special_file(&start, what)),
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

struct Search<'a> {
    matcher: Matcher,
    glob: Option<GlobOverride>,
    base: String,
    limits: &'a FileLimits,
    stop: &'a Stop,
    hits: Vec<String>,
    files_with_hits: usize,
    skipped: Skipped,
    count: Count,
    pending: Vec<Pending>,
    scratch: Vec<u8>,
    failure: Option<ToolError>,
}

impl<'a> Search<'a> {
    fn new(
        matcher: Matcher,
        glob: Option<GlobOverride>,
        start: &WorkPath,
        limits: &'a FileLimits,
        stop: &'a Stop,
    ) -> Self {
        Self {
            matcher,
            glob,
            base: start.shown().to_owned(),
            limits,
            stop,
            hits: Vec::new(),
            files_with_hits: 0,
            skipped: Skipped::default(),
            count: Count::Listing,
            pending: Vec::with_capacity(BATCH_SIZE),
            scratch: Vec::new(),
            failure: None,
        }
    }

    fn visit(&mut self, dir: &Arc<Dir>, name: &str, found: Found) -> Flow {
        let item = match found.kind {
            Kind::Dir => return Flow::Continue,
            Kind::Link => Pending::Skipped(Skip::Link),
            Kind::Special(_) => Pending::Skipped(Skip::Special),
            Kind::File(_) => {
                if let Some(rules) = &self.glob
                    && rules.matched_rel(&found.rel, false) != Match::Whitelist
                {
                    return Flow::Continue;
                }
                let shown = if self.base == "." {
                    found.rel
                } else {
                    format!("{}/{}", self.base, found.rel)
                };
                Pending::File {
                    dir: Arc::clone(dir),
                    name: name.to_owned(),
                    shown,
                }
            }
        };
        self.pending.push(item);
        if self.pending.len() >= BATCH_SIZE {
            match self.flush_batch() {
                Ok(flow) => flow,
                Err(error) => {
                    self.failure = Some(error);
                    Flow::Stop
                }
            }
        } else {
            Flow::Continue
        }
    }

    fn finish_walk(&mut self) -> Result<(), ToolError> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        if !self.count.done() && !self.pending.is_empty() {
            self.flush_batch()?;
        }
        Ok(())
    }

    fn single_file(&mut self, opened: io::Result<Opened>, shown: &str) -> Result<(), ToolError> {
        let bounds = self.batch_bounds();
        let outcome = scan_opened(
            opened,
            shown,
            &self.matcher,
            bounds,
            self.stop,
            &mut self.scratch,
        )?;
        let _ = self.fold_outcome(outcome);
        Ok(())
    }

    fn batch_bounds(&self) -> BatchBounds {
        let list_cap = self.limits.grep_matches.saturating_sub(self.hits.len());
        let beyond = match self.count {
            Count::Listing => 0,
            Count::Beyond(n) | Count::Bounded(n) => n,
        };
        let room = self
            .limits
            .grep_count
            .saturating_sub(self.limits.grep_matches)
            .max(1);
        let remaining_beyond = room.saturating_sub(beyond);
        BatchBounds {
            file_bytes: self.limits.grep_file_bytes.get(),
            line_bytes: usize::try_from(self.limits.grep_line_bytes.get()).unwrap_or(usize::MAX),
            list_cap,
            total_cap: list_cap.saturating_add(remaining_beyond),
        }
    }

    fn flush_batch(&mut self) -> Result<Flow, ToolError> {
        let batch = std::mem::take(&mut self.pending);
        if batch.is_empty() {
            return Ok(Flow::Continue);
        }
        let bounds = self.batch_bounds();
        let file_count = batch
            .iter()
            .filter(|item| matches!(item, Pending::File { .. }))
            .count();
        let workers = worker_count(file_count);
        if workers <= 1 {
            for item in batch {
                let outcome = match item {
                    Pending::Skipped(skip) => FileOutcome::Skipped(skip),
                    Pending::File { dir, name, shown } => scan_opened(
                        dir.open(&[name.as_str()]),
                        &shown,
                        &self.matcher,
                        bounds,
                        self.stop,
                        &mut self.scratch,
                    )?,
                };
                if self.fold_outcome(outcome) == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
            return Ok(Flow::Continue);
        }

        let outcomes = scan_parallel(&batch, &self.matcher, bounds, self.stop, workers);
        for outcome in outcomes {
            if self.fold_outcome(outcome?) == Flow::Stop {
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }

    fn fold_outcome(&mut self, outcome: FileOutcome) -> Flow {
        match outcome {
            FileOutcome::Clean => Flow::Continue,
            FileOutcome::Skipped(skip) => {
                self.skipped.add(skip);
                Flow::Continue
            }
            FileOutcome::Matched { hits, extra } => {
                let before = self.hits.len();
                let mut overflow = extra;
                for hit in hits {
                    if self.hits.len() < self.limits.grep_matches {
                        self.hits.push(hit);
                    } else {
                        overflow = overflow.saturating_add(1);
                    }
                }
                if self.hits.len() > before {
                    self.files_with_hits += 1;
                }
                if overflow > 0 {
                    let room = self
                        .limits
                        .grep_count
                        .saturating_sub(self.hits.len())
                        .max(1);
                    for _ in 0..overflow {
                        self.count = self.count.then(room);
                        if self.count.done() {
                            return Flow::Stop;
                        }
                    }
                }
                Flow::Continue
            }
        }
    }
}

fn worker_count(file_count: usize) -> usize {
    if file_count < PARALLEL_MIN {
        return 1;
    }
    let available = thread::available_parallelism().map_or(1, usize::from);
    available.min(MAX_WORKERS).min(file_count)
}

fn scan_parallel(
    batch: &[Pending],
    matcher: &Matcher,
    bounds: BatchBounds,
    stop: &Stop,
    workers: usize,
) -> Vec<Result<FileOutcome, ToolError>> {
    let cursor = AtomicUsize::new(0);
    let partial: Vec<Vec<(usize, Result<FileOutcome, ToolError>)>> = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let cursor = &cursor;
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                let mut buf = Vec::new();
                loop {
                    let index = cursor.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = batch.get(index) else {
                        break;
                    };
                    let result = match item {
                        Pending::Skipped(skip) => Ok(FileOutcome::Skipped(*skip)),
                        Pending::File { dir, name, shown } => scan_opened(
                            dir.open(&[name.as_str()]),
                            shown,
                            matcher,
                            bounds,
                            stop,
                            &mut buf,
                        ),
                    };
                    local.push((index, result));
                }
                local
            }));
        }
        // WHY: workers run R2-clean code that does not panic; a panicked thread's missing slots map to Unreadable below.
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    });
    let mut ordered: Vec<Option<Result<FileOutcome, ToolError>>> =
        (0..batch.len()).map(|_| None).collect();
    for chunk in partial {
        for (index, result) in chunk {
            if let Some(slot) = ordered.get_mut(index) {
                *slot = Some(result);
            }
        }
    }
    // WHY: every index 0..batch.len() is claimed once by `cursor`; `None` is only possible if a worker panicked.
    ordered
        .into_iter()
        .map(|slot| slot.unwrap_or(Ok(FileOutcome::Skipped(Skip::Unreadable))))
        .collect()
}

fn scan_opened(
    opened: io::Result<Opened>,
    shown: &str,
    matcher: &Matcher,
    bounds: BatchBounds,
    stop: &Stop,
    bytes: &mut Vec<u8>,
) -> Result<FileOutcome, ToolError> {
    stop.check()?;
    let (mut file, len) = match opened {
        Ok(Opened::File { file, len }) => (file, len),
        Ok(Opened::Special(_)) => return Ok(FileOutcome::Skipped(Skip::Special)),
        Ok(Opened::Dir) | Err(_) => return Ok(FileOutcome::Skipped(Skip::Unreadable)),
    };
    if len > bounds.file_bytes {
        return Ok(FileOutcome::Skipped(Skip::Large));
    }
    if bytes.capacity() > MAX_REUSED_BUF {
        *bytes = Vec::new();
    } else {
        bytes.clear();
    }
    let reserve = usize::try_from(len).unwrap_or(0).min(MAX_REUSED_BUF);
    if bytes.capacity() < reserve {
        bytes.reserve(reserve - bytes.capacity());
    }
    if (&mut file)
        .take(bounds.file_bytes.saturating_add(1))
        .read_to_end(bytes)
        .is_err()
    {
        return Ok(FileOutcome::Skipped(Skip::Unreadable));
    }
    if Bytes::of_len(bytes.len()).get() > bounds.file_bytes {
        return Ok(FileOutcome::Skipped(Skip::Large));
    }
    let probe = bytes
        .get(..BINARY_PROBE_BYTES.min(bytes.len()))
        .unwrap_or(&[]);
    if memchr::memchr(0, probe).is_some() {
        return Ok(FileOutcome::Skipped(Skip::Binary));
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(FileOutcome::Skipped(Skip::Binary));
    };
    if text.is_empty() || !matcher.may_match(text) {
        return Ok(FileOutcome::Clean);
    }
    let mut hits = Vec::new();
    let mut extra = 0_usize;
    for (index, line) in text.lines().enumerate() {
        let Some((start, end)) = matcher.find_line(line) else {
            continue;
        };
        if hits.len() < bounds.list_cap {
            let window = Window::of(line, start, end, bounds.line_bytes);
            hits.push(format!(
                "{shown}:{}: {}",
                index + 1,
                window.text_with_marks()
            ));
        } else {
            extra = extra.saturating_add(1);
            if hits.len().saturating_add(extra) >= bounds.total_cap {
                break;
            }
        }
    }
    if hits.is_empty() && extra == 0 {
        Ok(FileOutcome::Clean)
    } else {
        Ok(FileOutcome::Matched { hits, extra })
    }
}

struct Window<'a> {
    text: &'a str,
    before: usize,
    after: usize,
}

impl<'a> Window<'a> {
    fn of(line: &'a str, start: usize, end: usize, cap: usize) -> Self {
        if line.len() <= cap {
            return Self {
                text: line,
                before: 0,
                after: 0,
            };
        }
        let room = cap.saturating_sub(end - start);
        let from = char_start_at_or_after(line, start.saturating_sub(room / 2));
        let to = line.floor_char_boundary((from + cap).min(line.len()));
        // WHY: `from` and `to` are starts of characters within `line` (`from` at most the match's own start), so
        // the three slices exist, and an empty one is a window of zero bytes, which a cap of 0 asks for.
        Self {
            text: line.get(from..to).unwrap_or(""),
            before: line.get(..from).unwrap_or("").chars().count(),
            after: line.get(to..).unwrap_or("").chars().count(),
        }
    }

    fn text_with_marks(&self) -> String {
        let mut out = String::new();
        if self.before > 0 {
            push_fmt(
                &mut out,
                format_args!(
                    "…[{} {}] ",
                    self.before,
                    plural(self.before, "char", "chars")
                ),
            );
        }
        out.push_str(self.text);
        if self.after > 0 {
            push_fmt(
                &mut out,
                format_args!(" …[{} {}]", self.after, plural(self.after, "char", "chars")),
            );
        }
        out
    }
}

fn char_start_at_or_after(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

fn compile_glob(text: &str) -> Result<GlobOverride, ToolError> {
    GlobOverride::parse(text).map_err(|error| ToolError::BadArguments {
        tool: "grep".to_owned(),
        detail: format!("glob {text:?} is not valid ({error})"),
    })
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
    let Skipped {
        binary,
        large,
        links,
        special,
        unreadable,
    } = &search.skipped;
    let mut left: Vec<String> = Vec::new();
    if *binary > 0 {
        left.push(format!(
            "{} binary or non-UTF-8 {}",
            binary,
            plural(*binary, "file", "files")
        ));
    }
    if *large > 0 {
        left.push(format!(
            "{} {} over the size limit",
            large,
            plural(*large, "file", "files")
        ));
    }
    if *links > 0 {
        left.push(format!(
            "{} symbolic {}",
            links,
            plural(*links, "link", "links")
        ));
    }
    if *special > 0 {
        left.push(format!(
            "{} special {} (named pipe, socket or device)",
            special,
            plural(*special, "file", "files")
        ));
    }
    if *unreadable > 0 {
        left.push(format!(
            "{} {} that could not be read",
            unreadable,
            plural(*unreadable, "file", "files")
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

#[cfg(test)]
mod tests {
    use super::*;

    fn found(pattern: &str, line: &str) -> (usize, usize) {
        let m = RegexBuilder::new(pattern)
            .build()
            .expect("the pattern compiles")
            .find(line)
            .expect("the line matches");
        (m.start(), m.end())
    }

    fn window(pattern: &str, line: &str, cap: usize) -> String {
        let (start, end) = found(pattern, line);
        Window::of(line, start, end, cap).text_with_marks()
    }

    #[test]
    fn a_line_within_the_cap_is_the_whole_line() {
        assert_eq!(window("b", "ab", 2), "ab", "as long as the cap: whole");
        assert_eq!(
            window("b", "abc", 4),
            "abc",
            "under it: whole, byte for byte"
        );
    }

    #[test]
    fn a_wider_line_is_a_window_around_the_first_match_that_names_what_it_left_out() {
        let line = format!("{}NEEDLE{}", "a".repeat(10), "b".repeat(44));
        assert_eq!(
            window("NEEDLE", &line, 20),
            "…[3 chars] aaaaaaaNEEDLEbbbbbbb …[37 chars]",
            "7 bytes of room before the match and 7 after it"
        );
        assert_eq!(
            window("NEEDLE", &format!("NEEDLE{}", "b".repeat(44)), 20),
            "NEEDLEbbbbbbbbbbbbbb …[30 chars]",
            "nothing is before the match: no left marker, and the room goes after it"
        );
        assert_eq!(
            window("NEEDLE", &format!("{}NEEDLE", "a".repeat(44)), 20),
            "…[37 chars] aaaaaaaNEEDLE",
            "nothing is after the match: no right marker"
        );
        assert_eq!(
            window(
                "z+",
                &format!("{}zzzzzz{}", "a".repeat(10), "b".repeat(10)),
                4
            ),
            "…[10 chars] zzzz …[12 chars]",
            "the window is the match's first four bytes"
        );
    }

    #[test]
    fn the_window_never_splits_a_character_and_counts_what_it_left_out_in_characters() {
        let line = format!("{}NEEDLE{}", "가".repeat(5), "나".repeat(10));
        let (start, end) = found("NEEDLE", &line);
        let shown = Window::of(&line, start, end, 20);
        assert_eq!(
            shown.text_with_marks(),
            "…[3 chars] 가가NEEDLE나나 …[8 chars]",
            "7 bytes of room on the left would begin inside a character: the window begins at the next one"
        );
        assert!(
            shown.text.len() <= 20,
            "at most the cap in bytes: {}",
            shown.text.len()
        );
        assert_eq!(
            window("NEEDLE", &format!("{}NEEDLE", "한".repeat(10)), 20),
            "…[8 chars] 한한NEEDLE",
            "the far end falls inside a character and is rounded down to its start"
        );
    }

    #[test]
    fn a_marker_names_one_character_in_the_singular() {
        assert_eq!(
            window("b", "ab", 1),
            "…[1 char] b",
            "a window of one byte holds the match alone: one character before it, none after"
        );
        assert_eq!(
            window("b", &format!("{}b", "a".repeat(30)), 4),
            "…[29 chars] ab",
            "one byte of the room goes before the match"
        );
        assert_eq!(
            window("a", &format!("a{}", "b".repeat(30)), 4),
            "abbb …[27 chars]",
            "the match is the line's first byte: all the room goes after it"
        );
    }
}
