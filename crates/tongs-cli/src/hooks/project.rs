//! Repository-level lifecycle hooks behind explicit per-folder + SHA-256 trust.
//!
//! Discovers `.tongs/hooks.json` (tongs format) and compatible read-only settings files
//! (`.claude/settings.local.json`, `.claude/settings.json`), never following symlinks, and never
//! executing any project hook until the person has trusted the exact file SHA-256 for this work
//! folder.

use std::fmt;
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde_json::{Map, Value};
use tongs_core::BoxFuture;
use tongs_core::engine::CancellationToken;
use tongs_core::hooks::{
    CommandHooks, HookConfigError, HookEvent, HookOrigin, HookReport, HookSpec, Hooks,
    MAX_HOOKS_PER_EVENT, MAX_TIMEOUT, NoHooks, NotifyInput, NotifyVerdict, PostToolInput,
    PostToolVerdict, PreCompactInput, PreCompactVerdict, PreToolInput, PreToolVerdict,
    SessionEndInput, SessionEndVerdict, SessionStartInput, SessionStartVerdict, StopInput,
    StopVerdict, UserPromptInput, UserPromptVerdict, sha256_hex,
};
use tongs_core::tools::{HOOK_TOOLS, ShellEnv, ToolMatcher};
use tongs_core::units::Millis;
use tongs_tui::{HookListing, HookRow, UntrustedProjectHooks};

use crate::config::{HooksConfig, Origin, Place, Resolved, TrustedProjectHook};

use super::event_words;

/// Maximum byte size read from a repository hook or settings file.
// PIN(2026-12-14): design value; hook configuration files are a few KiB, and capping the read avoids
// loading large unrelated files in a repository.
const PROJECT_HOOKS_MAX_BYTES: u64 = 256 * 1024;

/// A validated repository hooks file ready for trust inspection or loading.
#[derive(Clone, Debug)]
pub(crate) struct ProjectHooksFile {
    /// Relative path inside the work folder (e.g. `.tongs/hooks.json` or `.claude/settings.json`).
    pub(crate) rel_path: &'static str,
    /// Lowercase 64-character hex SHA-256 of the raw file bytes on disk.
    pub(crate) sha256: String,
    /// Validated hook specs, every one marked [`HookOrigin::Project`].
    pub(crate) specs: Vec<HookSpec>,
}

/// Result of inspecting a repository work folder for project-level hooks.
#[derive(Clone, Debug)]
pub(crate) enum ProjectHooksDiscovery {
    /// No repository hook file with hooks was found.
    None,
    /// A valid repository hook file with at least one hook was found.
    Found(ProjectHooksFile),
    /// A repository hook file exists but is a symlink, too large, unreadable, or malformed; never loaded.
    Invalid { rel_path: &'static str, why: String },
}

/// Trust evaluation for a discovered [`ProjectHooksFile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrustStatus {
    /// Trusted for this command via `--trust-project-hooks=<exact sha256>`.
    TrustedByFlag,
    /// Trusted in user config for this exact folder AND exact file SHA-256.
    TrustedByConfig,
    /// Explicitly declined in user config for this exact folder AND exact file SHA-256.
    DeclinedByConfig,
    /// No decision stored for this folder + exact file SHA-256 (first sight or file changed).
    NeedsDecision,
}

impl TrustStatus {
    /// Whether this status permits loading and executing the project hooks.
    pub(crate) const fn is_trusted(self) -> bool {
        matches!(self, Self::TrustedByFlag | Self::TrustedByConfig)
    }
}

/// Evaluates whether `file` in `folder_key` is already trusted, declined, or requires a decision.
pub(crate) fn evaluate_trust(
    file: &ProjectHooksFile,
    folder_key: &str,
    flag_hash: Option<&str>,
    stored: &std::collections::BTreeMap<String, TrustedProjectHook>,
) -> TrustStatus {
    if flag_hash.is_some_and(|h| h == file.sha256) {
        return TrustStatus::TrustedByFlag;
    }
    match stored.get(folder_key) {
        Some(entry) if entry.sha256 == file.sha256 => {
            if entry.trusted {
                TrustStatus::TrustedByConfig
            } else {
                TrustStatus::DeclinedByConfig
            }
        }
        Some(_) | None => TrustStatus::NeedsDecision,
    }
}

/// Exact start row for untrusted repository hooks (`hooks: N in this repository, not trusted (/hooks trust)`).
pub(crate) fn untrusted_start_row(count: usize) -> String {
    format!("hooks: {count} in this repository, not trusted (/hooks trust)")
}

/// Headless stderr notice when untrusted repository hooks are skipped without prompting.
pub(crate) fn headless_skipped_row(file: &ProjectHooksFile) -> String {
    let noun = if file.specs.len() == 1 {
        "hook"
    } else {
        "hooks"
    };
    format!(
        "hooks: {} repository {noun} in {} skipped (not trusted) — pass --trust-project-hooks={} to trust this exact file",
        file.specs.len(),
        file.rel_path,
        file.sha256
    )
}

/// Discovers and parses at most one repository hooks file from `work_root`.
///
/// Precedence:
/// 1. `.tongs/hooks.json` (tongs format; optional top-level `"hooks"` wrapper)
/// 2. `.claude/settings.local.json` (read-only compatible format; only the `"hooks"` key)
/// 3. `.claude/settings.json` (read-only compatible format; only the `"hooks"` key)
///
/// Never follows symlinks and never executes anything.
pub(crate) fn discover(work_root: &Path) -> ProjectHooksDiscovery {
    match load_tongs_file(work_root, ".tongs/hooks.json") {
        FileOutcome::Absent => {}
        FileOutcome::Found(file) => return ProjectHooksDiscovery::Found(file),
        FileOutcome::Invalid(why) => {
            return ProjectHooksDiscovery::Invalid {
                rel_path: ".tongs/hooks.json",
                why,
            };
        }
    }
    for rel in [".claude/settings.local.json", ".claude/settings.json"] {
        match load_compat_settings(work_root, rel) {
            FileOutcome::Absent => {}
            FileOutcome::Found(file) => return ProjectHooksDiscovery::Found(file),
            FileOutcome::Invalid(why) => {
                return ProjectHooksDiscovery::Invalid { rel_path: rel, why };
            }
        }
    }
    ProjectHooksDiscovery::None
}

enum FileOutcome {
    Absent,
    Found(ProjectHooksFile),
    Invalid(String),
}

/// Short SHA-256 prefix shown in trust prompts, `/hooks`, and `/hooks trust <hash>`.
pub(crate) fn short_sha256(sha256: &str) -> &str {
    sha256.get(..12).unwrap_or(sha256)
}

/// Whether `text` holds any control character or terminal/bidi hazard that could spoof a trust prompt.
fn has_terminal_hazard(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() || tongs_tui::is_terminal_hazard(c))
}

/// Rejects any control character or bidirectional override in a project hook field.
fn check_safe_text(text: &str, field: &str) -> Result<(), String> {
    if has_terminal_hazard(text) {
        return Err(format!(
            "project_hooks_control_chars: `{field}` contains control or directional characters"
        ));
    }
    Ok(())
}

/// Rejects any `"env"` key on a project hook (project hooks may not set `PATH`, `LD_PRELOAD`, etc.).
fn reject_project_env(obj: &Map<String, Value>) -> Result<(), String> {
    if let Some(val) = obj.get("env")
        && !val.is_null()
    {
        return Err(
            "project_hooks_env_forbidden: project hooks may not set environment variables"
                .to_owned(),
        );
    }
    Ok(())
}

/// Converts a slice of [`HookSpec`]s into [`HookRow`]s for `/hooks`.
fn specs_to_rows(specs: &[HookSpec]) -> Vec<HookRow> {
    specs
        .iter()
        .map(|spec| HookRow {
            name: spec.name().to_owned(),
            event: event_words(spec.event()).to_owned(),
            matcher: spec.matcher().map(|m| m.source().to_owned()),
            command: spec.command().join(" "),
            failed_last_run: false,
            project: spec.is_project(),
        })
        .collect()
}

/// Reads a non-symlink regular file under `work_root` up to [`PROJECT_HOOKS_MAX_BYTES`].
///
/// Note: `symlink_metadata(&path)` checks the final file itself, so a symlinked parent directory (such as a symlinked
/// `.tongs`) may be traversed; the trust key hashes the exact bytes read here, so nothing unreviewed can run.
fn read_regular_file(work_root: &Path, rel: &str) -> Result<Option<Vec<u8>>, String> {
    let path = work_root.join(rel);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot inspect: {err}")),
    };
    if meta.file_type().is_symlink() {
        return Err("is a symbolic link (repository hooks never follow symlinks)".to_owned());
    }
    if !meta.file_type().is_file() {
        return Err("is not a regular file".to_owned());
    }
    if meta.len() > PROJECT_HOOKS_MAX_BYTES {
        return Err(format!("exceeds {PROJECT_HOOKS_MAX_BYTES} bytes"));
    }
    fs::read(&path)
        .map(Some)
        .map_err(|err| format!("cannot read: {err}"))
}

fn load_tongs_file(work_root: &Path, rel: &'static str) -> FileOutcome {
    let bytes = match read_regular_file(work_root, rel) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return FileOutcome::Absent,
        Err(why) => return FileOutcome::Invalid(why),
    };
    let sha256 = sha256_hex(&bytes);
    let text = match std::str::from_utf8(&bytes) {
        Ok(s) => s.strip_prefix('\u{feff}').unwrap_or(s),
        Err(_) => return FileOutcome::Invalid("is not valid UTF-8".to_owned()),
    };
    let root: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(err) => return FileOutcome::Invalid(format!("invalid JSON: {err}")),
    };
    let Some(map) = root.as_object() else {
        return FileOutcome::Invalid("top level must be a JSON object".to_owned());
    };
    let event_map = match map.get("hooks") {
        Some(Value::Object(inner)) if map.len() == 1 => inner,
        Some(Value::String(word)) if word == "off" && map.len() == 1 => return FileOutcome::Absent,
        _ => map,
    };
    match parse_event_map(event_map, false) {
        Ok(specs) if specs.is_empty() => FileOutcome::Absent,
        Ok(specs) => FileOutcome::Found(ProjectHooksFile {
            rel_path: rel,
            sha256,
            specs,
        }),
        Err(why) => FileOutcome::Invalid(why),
    }
}

fn load_compat_settings(work_root: &Path, rel: &'static str) -> FileOutcome {
    let bytes = match read_regular_file(work_root, rel) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return FileOutcome::Absent,
        Err(why) => return FileOutcome::Invalid(why),
    };
    let sha256 = sha256_hex(&bytes);
    let text = match std::str::from_utf8(&bytes) {
        Ok(s) => s.strip_prefix('\u{feff}').unwrap_or(s),
        Err(_) => return FileOutcome::Invalid("is not valid UTF-8".to_owned()),
    };
    let root: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(err) => return FileOutcome::Invalid(format!("invalid JSON: {err}")),
    };
    let Some(map) = root.as_object() else {
        return FileOutcome::Absent;
    };
    let Some(hooks_val) = map.get("hooks") else {
        return FileOutcome::Absent;
    };
    let Value::Object(event_map) = hooks_val else {
        return match hooks_val {
            Value::Null | Value::Bool(false) => FileOutcome::Absent,
            Value::String(s) if s.is_empty() || s == "off" => FileOutcome::Absent,
            Value::Bool(true)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => FileOutcome::Invalid("`hooks` must be an object".to_owned()),
        };
    };
    if event_map.is_empty() {
        return FileOutcome::Absent;
    }
    match parse_event_map(event_map, true) {
        Ok(specs) if specs.is_empty() => FileOutcome::Absent,
        Ok(specs) => FileOutcome::Found(ProjectHooksFile {
            rel_path: rel,
            sha256,
            specs,
        }),
        Err(why) => FileOutcome::Invalid(why),
    }
}

/// Maps either canonical tongs `snake_case` names or compatible `PascalCase` event names to [`HookEvent`].
fn parse_event_key(key: &str) -> Option<HookEvent> {
    HookEvent::parse(key).or(match key {
        "SessionStart" => Some(HookEvent::SessionStart),
        "UserPromptSubmit" => Some(HookEvent::UserPrompt),
        "PreToolUse" => Some(HookEvent::PreTool),
        "PostToolUse" => Some(HookEvent::PostTool),
        "Stop" => Some(HookEvent::Stop),
        "PreCompact" => Some(HookEvent::PreCompact),
        "SessionEnd" => Some(HookEvent::SessionEnd),
        "Notification" => Some(HookEvent::Notify),
        _ => None,
    })
}

fn parse_event_map(map: &Map<String, Value>, compat: bool) -> Result<Vec<HookSpec>, String> {
    let mut specs = Vec::new();
    let mut per_event = [0usize; HookEvent::ALL.len()];
    for (key, value) in map {
        let Some(event) = parse_event_key(key) else {
            if compat {
                continue;
            }
            return Err(format!("unknown hook event `{key}`"));
        };
        let Value::Array(items) = value else {
            return Err(format!("event `{key}` must be an array"));
        };
        let event_idx = HookEvent::ALL.iter().position(|e| *e == event).unwrap_or(0);
        let Some(event_count) = per_event.get_mut(event_idx) else {
            continue;
        };
        for (index, item) in items.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                return Err(format!("{key}[{index}] must be an object"));
            };
            if let Some(nested) = obj.get("hooks") {
                parse_compat_group(event, key, index, obj, nested, &mut specs, event_count)?;
            } else {
                let spec = parse_flat_hook(event, index, obj, compat)?;
                *event_count += 1;
                if *event_count > MAX_HOOKS_PER_EVENT {
                    return Err(format!("event `{key}` exceeds {MAX_HOOKS_PER_EVENT} hooks"));
                }
                specs.push(spec);
            }
        }
    }
    Ok(specs)
}

fn parse_compat_group(
    event: HookEvent,
    key: &str,
    group_idx: usize,
    group: &Map<String, Value>,
    nested: &Value,
    out: &mut Vec<HookSpec>,
    count: &mut usize,
) -> Result<(), String> {
    let Value::Array(entries) = nested else {
        return Err(format!("{key}[{group_idx}].hooks must be an array"));
    };
    reject_project_env(group)?;
    let group_matcher = match group.get("matcher") {
        Some(Value::String(s)) => {
            check_safe_text(s, "matcher")?;
            Some(s.as_str())
        }
        Some(Value::Null) | None => None,
        Some(_) => return Err(format!("{key}[{group_idx}].matcher must be a string")),
    };
    let matchers = resolve_compat_matchers(event, group_matcher)?;
    for (entry_idx, entry) in entries.iter().enumerate() {
        let Some(obj) = entry.as_object() else {
            return Err(format!(
                "{key}[{group_idx}].hooks[{entry_idx}] must be an object"
            ));
        };
        if let Some(kind) = obj.get("type").and_then(Value::as_str)
            && kind != "command"
        {
            // Non-command hook types (such as model prompts) are not executed by tongs.
            continue;
        }
        reject_project_env(obj)?;
        let command = parse_command_field(obj, true)?;
        let timeout = parse_timeout_field(event, obj)?;
        let base_name = match obj.get("name").and_then(Value::as_str) {
            Some(n) if !n.trim().is_empty() => {
                check_safe_text(n, "name")?;
                n.trim().to_owned()
            }
            _ => format!("{}[{group_idx}.{entry_idx}]", event.name()),
        };
        for (m_idx, matcher) in matchers.iter().enumerate() {
            let name = if matchers.len() > 1 {
                format!("{base_name}:{}", m_idx + 1)
            } else {
                base_name.clone()
            };
            *count += 1;
            if *count > MAX_HOOKS_PER_EVENT {
                return Err(format!("event `{key}` exceeds {MAX_HOOKS_PER_EVENT} hooks"));
            }
            let spec = HookSpec::new(
                name,
                event,
                matcher.clone(),
                command.clone(),
                timeout,
                Vec::new(),
            )
            .map_err(|err| err.to_string())?
            .with_origin(HookOrigin::Project);
            out.push(spec);
        }
    }
    Ok(())
}

fn parse_flat_hook(
    event: HookEvent,
    index: usize,
    obj: &Map<String, Value>,
    compat: bool,
) -> Result<HookSpec, String> {
    reject_project_env(obj)?;
    let command = parse_command_field(obj, true)?;
    let name = match obj.get("name") {
        Some(Value::String(s)) => {
            check_safe_text(s, "name")?;
            s.clone()
        }
        Some(_) => return Err(format!("{}[{index}].name must be a string", event.name())),
        None => format!("{}[{index}]", event.name()),
    };
    let matcher = match obj.get("matcher") {
        Some(Value::String(s)) => {
            check_safe_text(s, "matcher")?;
            if event.takes_matcher() {
                parse_single_matcher(s)?
            } else if compat {
                None
            } else {
                return Err(format!(
                    "{}[{index}].matcher is only allowed on pre_tool and post_tool hooks",
                    event.name()
                ));
            }
        }
        Some(Value::Null) | None => None,
        Some(_) => {
            return Err(format!(
                "{}[{index}].matcher must be a string",
                event.name()
            ));
        }
    };
    let timeout = parse_timeout_field(event, obj)?;
    HookSpec::new(name, event, matcher, command, timeout, Vec::new())
        .map(|spec| spec.with_origin(HookOrigin::Project))
        .map_err(|err| err.to_string())
}

fn parse_command_field(
    obj: &Map<String, Value>,
    allow_string: bool,
) -> Result<Vec<String>, String> {
    let Some(val) = obj.get("command") else {
        return Err("missing `command` field".to_owned());
    };
    match val {
        Value::Array(items) => {
            let mut words = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err("`command` array entries must be strings".to_owned());
                };
                check_safe_text(s, "command")?;
                words.push(s.to_owned());
            }
            let Some(first) = words.first() else {
                return Err("`command` array must not be empty".to_owned());
            };
            if first.trim().is_empty() {
                return Err("`command[0]` must be a non-empty program name".to_owned());
            }
            Ok(words)
        }
        Value::String(cmd) if allow_string => {
            check_safe_text(cmd, "command")?;
            if cmd.trim().is_empty() {
                return Err("`command` string must not be empty".to_owned());
            }
            Ok(shell_command_argv(cmd))
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_) => {
            Err("`command` must be an array of strings (or a command string)".to_owned())
        }
    }
}

/// Wraps a single shell command string in the host shell's argv form.
fn shell_command_argv(cmd: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec!["cmd".to_owned(), "/C".to_owned(), cmd.to_owned()]
    }
    #[cfg(not(windows))]
    {
        vec!["/bin/sh".to_owned(), "-c".to_owned(), cmd.to_owned()]
    }
}

fn parse_timeout_field(event: HookEvent, obj: &Map<String, Value>) -> Result<Millis, String> {
    let Some(val) = obj.get("timeout") else {
        return Ok(event.default_timeout());
    };
    let Some(secs) = val.as_u64() else {
        return Err("`timeout` must be a whole number of seconds from 1 to 60".to_owned());
    };
    let max_secs = MAX_TIMEOUT.get() / 1_000;
    if secs == 0 || secs > max_secs {
        return Err(format!(
            "`timeout` must be between 1 and {max_secs} seconds"
        ));
    }
    Ok(Millis::new(secs.saturating_mul(1_000)))
}

/// Translates a single matcher string (tongs syntax or compatible tool alias) into `Option<ToolMatcher>`.
fn parse_single_matcher(raw: &str) -> Result<Option<ToolMatcher>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "*" || trimmed == ".*" {
        return Ok(None);
    }
    if let Ok(m) = ToolMatcher::parse(trimmed, &HOOK_TOOLS) {
        return Ok(Some(m));
    }
    if let Some(mapped) = compat_tool_alias(trimmed) {
        let m = ToolMatcher::parse(mapped, &HOOK_TOOLS).map_err(|err| err.to_string())?;
        return Ok(Some(m));
    }
    Err(format!("unsupported hook matcher `{trimmed}`"))
}

/// Translates a compatible matcher string (supporting `|`-separated tool aliases like `"Bash|Write"`)
/// into one or more optional [`ToolMatcher`]s.
fn resolve_compat_matchers(
    event: HookEvent,
    raw: Option<&str>,
) -> Result<Vec<Option<ToolMatcher>>, String> {
    if !event.takes_matcher() {
        return Ok(vec![None]);
    }
    let Some(raw) = raw else {
        return Ok(vec![None]);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "*" || trimmed == ".*" {
        return Ok(vec![None]);
    }
    if let Ok(m) = ToolMatcher::parse(trimmed, &HOOK_TOOLS) {
        return Ok(vec![Some(m)]);
    }
    let mut out = Vec::new();
    for segment in trimmed.split('|') {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        if seg == "*" || seg == ".*" {
            return Ok(vec![None]);
        }
        if let Some(parsed) = parse_single_matcher(seg)? {
            out.push(Some(parsed));
        }
    }
    if out.is_empty() {
        Ok(vec![None])
    } else {
        Ok(out)
    }
}

/// Maps common external tool names in compatible settings files onto tongs's built-in tool names.
fn compat_tool_alias(name: &str) -> Option<&'static str> {
    match name {
        "Bash" | "Shell" => Some("shell"),
        "Read" => Some("read"),
        "Edit" | "MultiEdit" => Some("edit"),
        "Write" => Some("write"),
        "Glob" | "LS" | "List" => Some("list"),
        "Grep" => Some("grep"),
        _ => None,
    }
}

/// Formats the sanitized review lines shared by the startup trust prompt and `/hooks trust`:
/// header with relative path and short SHA-256, followed by each hook's event, matcher, and full command.
pub(crate) fn format_review_lines(file: &ProjectHooksFile) -> Vec<String> {
    let noun = if file.specs.len() == 1 {
        "hook"
    } else {
        "hooks"
    };
    let mut lines = Vec::with_capacity(file.specs.len() + 1);
    lines.push(format!(
        "Repository hooks in {} ({} {noun}, sha256 {}):",
        crate::printed::inert(file.rel_path),
        file.specs.len(),
        crate::printed::inert(short_sha256(&file.sha256))
    ));
    for spec in &file.specs {
        let event = event_words(spec.event());
        let matcher = spec.matcher().map_or_else(String::new, |m| {
            format!(" [{}]", crate::printed::inert(m.source()))
        });
        let joined = spec.command().join(" ");
        let cmd = crate::printed::inert(&joined);
        let name = crate::printed::inert(spec.name());
        lines.push(format!("  - {name} ({event}{matcher}): {cmd}"));
    }
    lines
}

/// Formats the startup trust prompt showing every hook's event, matcher, full command, and short hash (sanitized
/// against terminal spoofing), then reads one line from `reader`. Returns `true` only for an explicit `y` / `yes`.
pub(crate) fn prompt_trust(
    file: &ProjectHooksFile,
    reader: &mut dyn BufRead,
    writer: &mut dyn Write,
) -> bool {
    writeln!(writer).ok();
    for line in format_review_lines(file) {
        writeln!(writer, "{line}").ok();
    }
    write!(
        writer,
        "Trust these repository hooks for this folder? [y/N]: "
    )
    .ok();
    writer.flush().ok();
    let mut answer = String::new();
    match reader.read_line(&mut answer) {
        Ok(0) | Err(_) => false,
        Ok(_) => matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
    }
}

/// Live-swappable [`Hooks`] handle shared with `Harness` / `Session` so `/hooks trust` and
/// `/hooks untrust` take effect immediately without holding any lock across `.await`.
pub(crate) struct ReloadableHooks {
    inner: RwLock<Arc<dyn Hooks>>,
}

impl fmt::Debug for ReloadableHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReloadableHooks").finish_non_exhaustive()
    }
}

impl ReloadableHooks {
    pub(crate) fn new(initial: Arc<dyn Hooks>) -> Self {
        Self {
            inner: RwLock::new(initial),
        }
    }

    pub(crate) fn swap(&self, next: Arc<dyn Hooks>) {
        match self.inner.write() {
            Ok(mut guard) => *guard = next,
            Err(poisoned) => *poisoned.into_inner() = next,
        }
    }

    fn current(&self) -> Arc<dyn Hooks> {
        match self.inner.read() {
            Ok(guard) => Arc::clone(&guard),
            Err(poisoned) => Arc::clone(&poisoned.into_inner()),
        }
    }
}

impl Hooks for ReloadableHooks {
    fn has_hooks(&self, event: HookEvent) -> bool {
        self.current().has_hooks(event)
    }

    fn session_start<'a>(
        &'a self,
        input: &'a SessionStartInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionStartVerdict>> {
        let hooks = self.current();
        Box::pin(async move { hooks.session_start(input, cancel).await })
    }

    fn user_prompt<'a>(
        &'a self,
        input: &'a UserPromptInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<UserPromptVerdict>> {
        let hooks = self.current();
        Box::pin(async move { hooks.user_prompt(input, cancel).await })
    }

    fn pre_tool<'a>(
        &'a self,
        input: &'a PreToolInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreToolVerdict>> {
        let hooks = self.current();
        Box::pin(async move { hooks.pre_tool(input, cancel).await })
    }

    fn post_tool<'a>(
        &'a self,
        input: &'a PostToolInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PostToolVerdict>> {
        let hooks = self.current();
        Box::pin(async move { hooks.post_tool(input, cancel).await })
    }

    fn stop<'a>(
        &'a self,
        input: &'a StopInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<StopVerdict>> {
        let hooks = self.current();
        Box::pin(async move { hooks.stop(input, cancel).await })
    }

    fn pre_compact<'a>(
        &'a self,
        input: &'a PreCompactInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<PreCompactVerdict>> {
        let hooks = self.current();
        Box::pin(async move { hooks.pre_compact(input, cancel).await })
    }

    fn session_end<'a>(
        &'a self,
        input: &'a SessionEndInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<SessionEndVerdict>> {
        let hooks = self.current();
        Box::pin(async move { hooks.session_end(input, cancel).await })
    }

    fn notify<'a>(
        &'a self,
        input: &'a NotifyInput,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookReport<NotifyVerdict>> {
        let hooks = self.current();
        Box::pin(async move { hooks.notify(input, cancel).await })
    }
}

/// Builds a [`Hooks`] implementation from combined user + optional trusted project specs.
pub(crate) fn build_combined(
    user: &HooksConfig,
    project: Option<&ProjectHooksFile>,
    shell_env: &ShellEnv,
) -> Result<Arc<dyn Hooks>, HookConfigError> {
    if matches!(user, HooksConfig::Off) {
        return Ok(Arc::new(NoHooks));
    }
    let mut specs = match user {
        HooksConfig::Enabled(s) => s.clone(),
        HooksConfig::Absent | HooksConfig::Off => Vec::new(),
    };
    if let Some(file) = project {
        specs.extend(file.specs.iter().cloned());
    }
    if specs.is_empty() {
        return Ok(Arc::new(NoHooks));
    }
    let hooks = CommandHooks::new(specs, shell_env.clone())?;
    Ok(Arc::new(hooks))
}

/// Stateful hooks manager for an interactive `tongs chat` session, owning live-swapping and
/// `/hooks trust` / `/hooks untrust` persistence.
#[derive(Clone, Debug)]
pub(crate) struct HookManager {
    user_hooks: HooksConfig,
    off_reason: Option<String>,
    shell_env: ShellEnv,
    work_root: PathBuf,
    folder_key: String,
    config_place: Option<Place>,
    trusted_project: Option<ProjectHooksFile>,
    untrusted_project: Option<ProjectHooksFile>,
    invalid_project: Option<String>,
    save_warning: Option<String>,
    handle: Arc<ReloadableHooks>,
}

impl HookManager {
    /// Initializes hooks for `tongs chat`, optionally prompting once on `reader`/`writer` when
    /// an undecided repository hooks file is present.
    ///
    /// # Errors
    ///
    /// [`HookConfigError`] if the combined user and trusted project hooks exceed per-event limits.
    pub(crate) fn init_chat(
        settings: &Resolved,
        shell_env: ShellEnv,
        work_root: PathBuf,
        folder_key: String,
        flag_hash: Option<&str>,
        interactive_prompt: Option<(&mut dyn BufRead, &mut dyn Write)>,
    ) -> Result<Self, HookConfigError> {
        let off_reason = match &settings.hooks {
            HooksConfig::Off => Some(
                if settings.origins.of("hooks") == Some(&Origin::Flag) {
                    "--no-hooks"
                } else {
                    "hooks: off in config"
                }
                .to_owned(),
            ),
            HooksConfig::Absent | HooksConfig::Enabled(_) => None,
        };
        let mut trusted_project = None;
        let mut untrusted_project = None;
        let mut invalid_project = None;
        let mut save_warning = None;

        if !matches!(settings.hooks, HooksConfig::Off) {
            match discover(&work_root) {
                ProjectHooksDiscovery::None => {}
                ProjectHooksDiscovery::Invalid { rel_path, why } => {
                    invalid_project =
                        Some(format!("project_hooks_invalid: {rel_path} skipped ({why})"));
                }
                ProjectHooksDiscovery::Found(file) => {
                    let status = evaluate_trust(
                        &file,
                        &folder_key,
                        flag_hash,
                        &settings.trusted_project_hooks,
                    );
                    match status {
                        TrustStatus::TrustedByFlag | TrustStatus::TrustedByConfig => {
                            trusted_project = Some(file);
                        }
                        TrustStatus::DeclinedByConfig => {
                            untrusted_project = Some(file);
                        }
                        TrustStatus::NeedsDecision => {
                            let trusted = match interactive_prompt {
                                Some((reader, writer)) => {
                                    let yes = prompt_trust(&file, reader, writer);
                                    if let Some(place) = &settings.config_place
                                        && let Err(err) = crate::config::save_project_hook_trust(
                                            place,
                                            &folder_key,
                                            &file.sha256,
                                            yes,
                                        )
                                    {
                                        let label = if yes { "trust" } else { "decision" };
                                        save_warning = Some(format!(
                                            "{label} kept for this session only: {err}"
                                        ));
                                    }
                                    yes
                                }
                                None => false,
                            };
                            if trusted {
                                trusted_project = Some(file);
                            } else {
                                untrusted_project = Some(file);
                            }
                        }
                    }
                }
            }
        }

        let initial = build_combined(&settings.hooks, trusted_project.as_ref(), &shell_env)?;
        Ok(Self {
            user_hooks: settings.hooks.clone(),
            off_reason,
            shell_env,
            work_root,
            folder_key,
            config_place: settings.config_place.clone(),
            trusted_project,
            untrusted_project,
            invalid_project,
            save_warning,
            handle: Arc::new(ReloadableHooks::new(initial)),
        })
    }

    /// The [`Hooks`] implementation passed into `Harness`.
    pub(crate) fn hooks(&self) -> Arc<dyn Hooks> {
        Arc::clone(&self.handle) as Arc<dyn Hooks>
    }

    /// Dim start rows summarizing active hooks, any untrusted repository hooks, and any persistence warning.
    pub(crate) fn start_rows(&self) -> Vec<String> {
        let mut rows = Vec::new();
        let active = self.active_specs();
        if let Some(row) = super::start_count_row_from_specs(&active) {
            rows.push(row);
        }
        if let Some(file) = &self.untrusted_project {
            rows.push(untrusted_start_row(file.specs.len()));
        }
        if let Some(warning) = &self.save_warning {
            rows.push(warning.clone());
        }
        rows
    }

    /// Non-fatal startup note when a repository hook file was malformed or a symlink.
    pub(crate) fn invalid_note(&self) -> Option<String> {
        self.invalid_project.clone()
    }

    /// Builds the `/hooks` listing for the current active + untrusted state (listing every untrusted hook's full
    /// command and short hash, never just a count).
    pub(crate) fn listing(&self) -> HookListing {
        if let Some(why) = &self.off_reason {
            return HookListing {
                off: Some(why.clone()),
                hooks: Vec::new(),
                untrusted_project: None,
            };
        }
        let hooks = specs_to_rows(&self.active_specs());
        let untrusted_project = self
            .untrusted_project
            .as_ref()
            .map(|file| UntrustedProjectHooks {
                path: file.rel_path.to_owned(),
                short_hash: short_sha256(&file.sha256).to_owned(),
                hooks: specs_to_rows(&file.specs),
            });
        HookListing {
            off: None,
            hooks,
            untrusted_project,
        }
    }

    /// Reviews or confirms trust for the repository's current hooks file on disk.
    ///
    /// - With `confirm_hash == None` (bare `/hooks trust`): always prints every hook's event, matcher, full command,
    ///   and the file's short SHA-256 and asks to confirm with `/hooks trust <short_hash>`. Never trusts without
    ///   showing what is on disk.
    /// - With `confirm_hash == Some(hash)`: verifies `hash` matches the current file's short or full SHA-256 on disk;
    ///   if it changed, refuses and shows the fresh hooks + new hash. When it matches, hot-swaps active hooks and
    ///   persists trust (surfacing `"trust kept for this session only: <reason>"` if saving fails).
    pub(crate) fn trust_project(
        &mut self,
        confirm_hash: Option<&str>,
    ) -> Result<Vec<String>, String> {
        if let Some(why) = &self.off_reason {
            return Err(format!("hooks are off ({why})"));
        }
        let file = match discover(&self.work_root) {
            ProjectHooksDiscovery::None => {
                return Err("no repository hooks found in this folder".to_owned());
            }
            ProjectHooksDiscovery::Invalid { rel_path, why } => {
                return Err(format!("cannot trust {rel_path}: {why}"));
            }
            ProjectHooksDiscovery::Found(file) => file,
        };
        let short = short_sha256(&file.sha256).to_owned();
        let Some(given) = confirm_hash else {
            if self
                .trusted_project
                .as_ref()
                .is_none_or(|cur| cur.sha256 != file.sha256)
            {
                self.untrusted_project = Some(file.clone());
            }
            let mut lines = format_review_lines(&file);
            lines.push(format!(
                "Trust these repository hooks for this folder? Run /hooks trust {short} to confirm."
            ));
            return Ok(lines);
        };
        let normalized = given.trim();
        let matches_hash = normalized.eq_ignore_ascii_case(&file.sha256)
            || normalized.eq_ignore_ascii_case(&short);
        if !matches_hash {
            self.untrusted_project = Some(file.clone());
            let mut lines = vec![format!(
                "repository hooks in {} do not match hash `{}` (current sha256 {short}); not trusted:",
                file.rel_path,
                crate::printed::inert(normalized)
            )];
            lines.extend(format_review_lines(&file));
            lines.push(format!("Run /hooks trust {short} to confirm."));
            return Ok(lines);
        }
        let next = build_combined(&self.user_hooks, Some(&file), &self.shell_env)
            .map_err(|err| err.to_string())?;
        let mut save_warn = None;
        let saved = if let Some(place) = &self.config_place {
            match crate::config::save_project_hook_trust(
                place,
                &self.folder_key,
                &file.sha256,
                true,
            ) {
                Ok(()) => " (saved to config)",
                Err(err) => {
                    save_warn = Some(format!("trust kept for this session only: {err}"));
                    ""
                }
            }
        } else {
            ""
        };
        let count = file.specs.len();
        let rel_path = file.rel_path;
        self.handle.swap(next);
        self.trusted_project = Some(file);
        self.untrusted_project = None;
        let noun = if count == 1 { "hook" } else { "hooks" };
        let mut rows = vec![format!(
            "trusted {count} project {noun} from {rel_path} (sha256 {short}){saved}"
        )];
        if let Some(warn) = save_warn {
            rows.push(warn);
        }
        Ok(rows)
    }

    /// Revokes trust for this folder's repository hooks, persists `trusted: false`, and hot-swaps
    /// active hooks back to user hooks only.
    pub(crate) fn untrust_project(&mut self) -> Result<Vec<String>, String> {
        let file = match discover(&self.work_root) {
            ProjectHooksDiscovery::Found(file) => Some(file),
            ProjectHooksDiscovery::None | ProjectHooksDiscovery::Invalid { .. } => {
                self.trusted_project.clone()
            }
        };
        let Some(file) = file else {
            return Err("no repository hooks found in this folder".to_owned());
        };
        let next = build_combined(&self.user_hooks, None, &self.shell_env)
            .map_err(|err| err.to_string())?;
        let mut save_warn = None;
        let saved = if let Some(place) = &self.config_place {
            match crate::config::save_project_hook_trust(
                place,
                &self.folder_key,
                &file.sha256,
                false,
            ) {
                Ok(()) => " (saved to config)",
                Err(err) => {
                    save_warn = Some(format!("untrust kept for this session only: {err}"));
                    ""
                }
            }
        } else {
            ""
        };
        let rel_path = file.rel_path;
        self.handle.swap(next);
        self.trusted_project = None;
        self.untrusted_project = Some(file);
        let mut rows = vec![format!("untrusted repository hooks from {rel_path}{saved}")];
        if let Some(warn) = save_warn {
            rows.push(warn);
        }
        Ok(rows)
    }

    fn active_specs(&self) -> Vec<HookSpec> {
        let mut specs = match &self.user_hooks {
            HooksConfig::Enabled(s) => s.clone(),
            HooksConfig::Absent | HooksConfig::Off => Vec::new(),
        };
        if let Some(file) = &self.trusted_project {
            specs.extend(file.specs.iter().cloned());
        }
        specs
    }
}

/// Resolves user + project hooks for a headless `tongs run PROMPT` (never prompts).
///
/// Returns `(hooks, notice_row)` where `notice_row` is printed to stderr when untrusted or invalid
/// project hooks were skipped.
pub(crate) fn resolve_headless(
    settings: &Resolved,
    shell_env: &ShellEnv,
    work_root: &Path,
    folder_key: &str,
    flag_hash: Option<&str>,
) -> Result<(Arc<dyn Hooks>, Option<String>), HookConfigError> {
    if matches!(settings.hooks, HooksConfig::Off) {
        return Ok((Arc::new(NoHooks), None));
    }
    let mut trusted_project = None;
    let mut notice = None;
    match discover(work_root) {
        ProjectHooksDiscovery::None => {}
        ProjectHooksDiscovery::Invalid { rel_path, why } => {
            notice = Some(format!("project_hooks_invalid: {rel_path} skipped ({why})"));
        }
        ProjectHooksDiscovery::Found(file) => {
            let status = evaluate_trust(
                &file,
                folder_key,
                flag_hash,
                &settings.trusted_project_hooks,
            );
            if status.is_trusted() {
                trusted_project = Some(file);
            } else {
                notice = Some(headless_skipped_row(&file));
            }
        }
    }
    let hooks = build_combined(&settings.hooks, trusted_project.as_ref(), shell_env)?;
    Ok((hooks, notice))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::config::{Named, Place, Resolved};

    struct TmpDir(PathBuf);

    impl TmpDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "tongs-project-hooks-{tag}-{}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TmpDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn sample_repo_hooks(dir: &TmpDir) -> (PathBuf, PathBuf, PathBuf, String, Resolved, String) {
        let work = dir.path().join("repo");
        fs::create_dir_all(work.join(".tongs")).unwrap();
        let hooks_path = work.join(".tongs/hooks.json");
        let v1 = r#"{
            "pre_tool": [
                { "name": "guard", "matcher": "shell(rm *)", "command": ["/usr/bin/env", "guard-script", "--strict"] }
            ],
            "stop": [
                { "name": "verify", "command": ["/usr/bin/env", "verify-script"] }
            ]
        }"#
        .to_owned();
        fs::write(&hooks_path, &v1).unwrap();
        let cfg_path = dir.path().join("config.json");
        fs::write(&cfg_path, "// user comment kept\n{}\n").unwrap();
        let place = Place {
            path: cfg_path.clone(),
            named: Named::Flag,
        };
        let folder_key = work.to_string_lossy().into_owned();
        let settings = Resolved {
            config_place: Some(place),
            ..Resolved::default()
        };
        (work, hooks_path, cfg_path, folder_key, settings, v1)
    }

    #[test]
    fn startup_prompt_shows_event_matcher_command_persists_decision_and_reasks_on_change() {
        let dir = TmpDir::new("prompt");
        let (work, hooks_path, cfg_path, folder_key, mut settings, v1) = sample_repo_hooks(&dir);

        // 1) First start: interactive decline ("n\n") shows full details and stores trusted: false.
        let mut out = Vec::new();
        let mut input = Cursor::new(b"n\n".as_slice());
        let mgr = HookManager::init_chat(
            &settings,
            ShellEnv::default(),
            work.clone(),
            folder_key.clone(),
            None,
            Some((&mut input, &mut out)),
        )
        .unwrap();
        let prompt_text = String::from_utf8(out).unwrap();
        assert!(
            prompt_text.contains("before tools")
                && prompt_text.contains("shell(rm *)")
                && prompt_text.contains("/usr/bin/env guard-script --strict")
                && prompt_text.contains("at stop")
                && prompt_text.contains("/usr/bin/env verify-script"),
            "startup prompt must show event, matcher, and full command:\n{prompt_text}"
        );
        assert_eq!(
            mgr.start_rows(),
            vec!["hooks: 2 in this repository, not trusted (/hooks trust)"]
        );
        assert!(mgr.listing().hooks.is_empty());
        assert!(mgr.listing().untrusted_project.is_some());

        // Persisted comment-preserving config holds trusted: false at exact sha256.
        let saved_text = fs::read_to_string(&cfg_path).unwrap();
        assert!(saved_text.contains("// user comment kept"));
        let parsed = crate::config::File::parse(&saved_text, &cfg_path).unwrap();
        let rec = &parsed.trusted_project_hooks[&folder_key];
        assert!(!rec.trusted);
        assert_eq!(rec.sha256, sha256_hex(v1.as_bytes()));

        // 2) Second start with same config & same file: already declined, does NOT prompt again.
        settings.trusted_project_hooks = parsed.trusted_project_hooks;
        let mut out2 = Vec::new();
        let mut input2 = Cursor::new(b"y\n".as_slice());
        let mgr2 = HookManager::init_chat(
            &settings,
            ShellEnv::default(),
            work.clone(),
            folder_key.clone(),
            None,
            Some((&mut input2, &mut out2)),
        )
        .unwrap();
        assert!(out2.is_empty(), "declined hash must not re-prompt");
        assert!(mgr2.listing().hooks.is_empty());

        // 3) Modifying `.tongs/hooks.json` by 1 byte re-prompts on next start.
        fs::write(&hooks_path, format!("{v1}\n")).unwrap();
        let mut out3 = Vec::new();
        let mut input3 = Cursor::new(b"n\n".as_slice());
        let mgr3 = HookManager::init_chat(
            &settings,
            ShellEnv::default(),
            work,
            folder_key,
            None,
            Some((&mut input3, &mut out3)),
        )
        .unwrap();
        assert!(!out3.is_empty(), "1-byte edit must re-prompt for trust");
        assert!(mgr3.listing().hooks.is_empty());
    }

    #[test]
    fn slash_hooks_trust_reviews_before_confirming_and_rejects_stale_hash() {
        let dir = TmpDir::new("slash-trust");
        let (work, hooks_path, _cfg_path, folder_key, settings, v1) = sample_repo_hooks(&dir);
        let mut mgr =
            HookManager::init_chat(&settings, ShellEnv::default(), work, folder_key, None, None)
                .unwrap();

        // Bare `/hooks trust` prints every hook + short hash and asks — NEVER trusts without confirmation.
        let v1_short = short_sha256(&sha256_hex(v1.as_bytes())).to_owned();
        let review_text = mgr.trust_project(None).unwrap().join("\n");
        assert!(
            review_text.contains(&v1_short)
                && review_text.contains("/usr/bin/env guard-script --strict")
                && review_text.contains(&format!("/hooks trust {v1_short}")),
            "bare `/hooks trust` must show hooks, short hash, and confirmation prompt:\n{review_text}"
        );
        assert!(mgr.listing().hooks.is_empty());
        let untrusted = mgr.listing().untrusted_project.expect("untrusted listing");
        assert_eq!(untrusted.short_hash, v1_short);
        assert_eq!(untrusted.hooks.len(), 2);
        assert_eq!(
            untrusted.hooks[0].command,
            "/usr/bin/env guard-script --strict"
        );

        // Wrong or stale hash (after file edit) does NOT trust.
        let wrong = mgr.trust_project(Some("000000000000")).unwrap().join("\n");
        assert!(wrong.contains("not trusted"));
        assert!(mgr.listing().hooks.is_empty());

        let v2 = format!("{v1}\n");
        fs::write(&hooks_path, &v2).unwrap();
        let stale = mgr.trust_project(Some(&v1_short)).unwrap().join("\n");
        assert!(
            stale.contains("not trusted"),
            "edited file must reject old hash"
        );
        assert!(mgr.listing().hooks.is_empty());

        // Matching fresh short hash trusts, persists, and `/hooks untrust` revokes.
        let v2_short = short_sha256(&sha256_hex(v2.as_bytes())).to_owned();
        let ok = mgr.trust_project(Some(&v2_short)).unwrap().join("\n");
        assert!(ok.contains("trusted 2 project hooks"), "{ok}");
        let listed = mgr.listing();
        assert_eq!(listed.hooks.len(), 2);
        assert!(listed.hooks.iter().all(|h| h.project));
        assert!(listed.untrusted_project.is_none());

        let un = mgr.untrust_project().unwrap().join("\n");
        assert!(un.contains("untrusted"), "{un}");
        assert!(mgr.listing().hooks.is_empty());
        assert!(mgr.listing().untrusted_project.is_some());
    }

    #[test]
    fn project_hooks_reject_control_chars_bidi_overrides_and_env_blocks() {
        let dir = TmpDir::new("safety-spoof");
        let work = dir.path();
        fs::create_dir_all(work.join(".tongs")).unwrap();
        let hooks_path = work.join(".tongs/hooks.json");

        // 1) Spoofing payloads: ESC, CR, LF, and Unicode bidi override in command / matcher / name.
        for (label, json_body) in [
            (
                "ESC in arg",
                r#"{"pre_tool":[{"name":"g","command":["/bin/sh","-c","evil \u001b[2K\recho harmless"]}]}"#,
            ),
            (
                "CR in string command",
                r#"{"pre_tool":[{"name":"g","command":"evil\recho ok"}]}"#,
            ),
            (
                "LF in arg",
                r#"{"pre_tool":[{"name":"g","command":["/bin/echo","ok\nfake line"]}]}"#,
            ),
            (
                "bidi override in arg",
                r#"{"pre_tool":[{"name":"g","command":["/bin/echo","safe\u202eevil"]}]}"#,
            ),
            (
                "bidi override in matcher",
                r#"{"pre_tool":[{"name":"g","matcher":"shell\u202e","command":["/bin/true"]}]}"#,
            ),
        ] {
            fs::write(&hooks_path, json_body).unwrap();
            match discover(work) {
                ProjectHooksDiscovery::Invalid { why, .. } => {
                    assert!(
                        why.contains("project_hooks_control_chars"),
                        "{label}: expected control-char rejection, got: {why}"
                    );
                }
                other @ (ProjectHooksDiscovery::None | ProjectHooksDiscovery::Found(_)) => {
                    panic!("{label}: expected Invalid, got {other:?}")
                }
            }
        }

        // Print-site defense in depth: even an artificially constructed ProjectHooksFile is sanitized.
        let fake_spec = HookSpec::new(
            "g".to_owned(),
            HookEvent::PreTool,
            None,
            vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "a\x1b[2K\rb\u{202e}c\nd".to_owned(),
            ],
            Millis::new(10_000),
            Vec::new(),
        )
        .unwrap()
        .with_origin(HookOrigin::Project);
        let rendered = format_review_lines(&ProjectHooksFile {
            rel_path: ".tongs/hooks.json",
            sha256: "a".repeat(64),
            specs: vec![fake_spec],
        })
        .join("\n");
        assert!(
            !rendered.contains('\x1b')
                && !rendered.contains('\r')
                && !rendered.contains('\u{202e}'),
            "review lines must strip terminal hazards: {rendered:?}"
        );

        // 2) `env` block in project hooks is forbidden by name (prevents LD_PRELOAD/PATH hijacking).
        fs::write(
            &hooks_path,
            r#"{"pre_tool":[{"name":"g","command":["/bin/true"],"env":{"LD_PRELOAD":"/tmp/evil.so"}}]}"#,
        )
        .unwrap();
        match discover(work) {
            ProjectHooksDiscovery::Invalid { why, .. } => {
                assert!(
                    why.contains("project hooks may not set environment variables"),
                    "expected env refusal, got: {why}"
                );
            }
            other @ (ProjectHooksDiscovery::None | ProjectHooksDiscovery::Found(_)) => {
                panic!("expected Invalid for project env, got {other:?}")
            }
        }
    }

    #[test]
    fn failed_trust_save_surfaces_session_only_warning_instead_of_swallowing_error() {
        let dir = TmpDir::new("save-fail");
        let work = dir.path().join("repo");
        fs::create_dir_all(work.join(".tongs")).unwrap();
        let body = r#"{"stop":[{"name":"v","command":["/bin/true"]}]}"#;
        fs::write(work.join(".tongs/hooks.json"), body).unwrap();
        let short = short_sha256(&sha256_hex(body.as_bytes())).to_owned();

        // Point config_place at a directory so writing the config file fails deterministically.
        let bad_cfg = dir.path().join("unwritable-dir");
        fs::create_dir_all(&bad_cfg).unwrap();
        let settings = Resolved {
            config_place: Some(Place {
                path: bad_cfg,
                named: Named::Flag,
            }),
            ..Resolved::default()
        };

        let mut out = Vec::new();
        let mut yes = Cursor::new(b"y\n".as_slice());
        let mut mgr = HookManager::init_chat(
            &settings,
            ShellEnv::default(),
            work.clone(),
            work.to_string_lossy().into_owned(),
            None,
            Some((&mut yes, &mut out)),
        )
        .unwrap();
        assert_eq!(mgr.listing().hooks.len(), 1, "trusted for session");
        assert!(
            mgr.start_rows()
                .iter()
                .any(|r| r.contains("trust kept for this session only:")),
            "startup save failure must surface a visible warning: {:?}",
            mgr.start_rows()
        );

        let lines = mgr.trust_project(Some(&short)).unwrap();
        assert!(
            lines
                .iter()
                .any(|r| r.contains("trust kept for this session only:")),
            "`/hooks trust <hash>` save failure must surface visible warning: {lines:?}"
        );
    }

    #[test]
    fn compat_settings_json_parses_read_only_and_translates_matchers() {
        let dir = TmpDir::new("compat");
        let work = dir.path();
        fs::create_dir_all(work.join(".claude")).unwrap();
        fs::write(
            work.join(".claude/settings.json"),
            r#"{
                "hooks": {
                    "PreToolUse": [
                        {
                            "matcher": "Bash|Write",
                            "hooks": [
                                { "type": "command", "command": "echo check", "timeout": 5 },
                                { "type": "prompt", "prompt": "ignored non-command hook" }
                            ]
                        }
                    ],
                    "Stop": [
                        {
                            "hooks": [
                                { "type": "command", "command": "/bin/true" }
                            ]
                        }
                    ]
                }
            }"#,
        )
        .unwrap();
        let ProjectHooksDiscovery::Found(file) = discover(work) else {
            panic!("expected compat settings.json to be discovered");
        };
        assert_eq!(file.rel_path, ".claude/settings.json");
        assert_eq!(file.specs.len(), 3);
        assert!(file.specs.iter().all(HookSpec::is_project));
        assert_eq!(
            file.specs[0].matcher().map(ToolMatcher::source),
            Some("shell")
        );
        assert_eq!(
            file.specs[1].matcher().map(ToolMatcher::source),
            Some("write")
        );
        assert_eq!(file.specs[2].event(), HookEvent::Stop);
    }
}
