#![cfg(test)]
#![cfg(unix)]
//! Black-box E2E contracts protecting the size-and-speed refactoring rounds.
//!
//! These tests drive the standalone `tongs` executable (`common::binary()`, which honours `TONGS_TEST_BIN` so the
//! release binary is exercised without dev-dependency feature unification) against `FakeServer`:
//!
//! - `grep`: Unicode regex properties (`\p{Hangul}`, `\w`), case-insensitive and literal modes, nested/negated
//!   `.gitignore` rules, skip counts (binary, non-UTF-8, symlinks, ignored), and deterministic byte-sorted output order;
//! - `chat` PTY: macOS NFD Hangul input normalized to NFC on the wire, plus markdown rendering (headings, inline code,
//!   HTML entities, fenced Rust code blocks, tables, nested lists) and clean terminal teardown.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::fd::OwnedFd;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::{Errno, FdFlags, fcntl_setfd};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, Winsize, tcgetattr, tcsetwinsize};
use serde_json::{Value, json};
use tongs_fake::{FakeServer, Reply, ToolCallReply};

use common::{DEADLINE, Res, Setup, Tmp, binary, tongs_with};

/// Extracts the tool message content sent back to the fake server after a single tool call.
fn first_tool_output(server: &FakeServer) -> Res<String> {
    let chats: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect();
    assert!(
        chats.len() >= 2,
        "expected a follow-up request carrying the tool result, got {} chat requests",
        chats.len()
    );
    let body: Value = serde_json::from_str(&chats[1].body)?;
    let messages = body["messages"]
        .as_array()
        .ok_or("request body missing messages array")?;
    let tool = messages
        .iter()
        .find(|message| message["role"] == "tool")
        .ok_or("follow-up request missing tool message")?;
    Ok(tool["content"]
        .as_str()
        .ok_or("tool message content is not a string")?
        .to_owned())
}

/// Runs `tongs run` in `work` with `state` against `url`, answering one `grep` call.
async fn run_grep(work: &Path, state: &Path, args: Value) -> Res<String> {
    let server = FakeServer::start(vec![
        Reply::tool_call(ToolCallReply {
            id: "g1".to_owned(),
            name: "grep".to_owned(),
            arguments: args.to_string(),
        }),
        Reply::text("done"),
    ])
    .await?;
    let state_text = state.display().to_string();
    let url = server.url();
    let words = [
        "run",
        "--endpoint",
        &url,
        "--state-dir",
        &state_text,
        "--mode",
        "plan",
        "search",
    ];
    let os_args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    let ran = tongs_with(
        DEADLINE,
        &os_args,
        &[],
        Setup {
            dir: Some(work),
            stdin: None,
        },
    )
    .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "tongs run grep must succeed; stderr:\n{}",
        ran.stderr
    );
    first_tool_output(&server)
}

/// Builds a multi-directory tree exercising gitignore negation, nesting, Unicode, symlinks, binary and non-UTF-8 files.
fn plant_grep_tree(work: &Path) -> Res<()> {
    fs::create_dir_all(work.join(".git"))?;
    fs::write(
        work.join(".git/config"),
        "한글 inside .git must be hidden\n",
    )?;

    fs::write(
        work.join(".gitignore"),
        "*.log\nignored_dir/\npartial/*\n!partial/keep.rs\n",
    )?;
    fs::write(work.join("drop.log"), "한글 ignored by *.log\n")?;
    fs::create_dir_all(work.join("ignored_dir"))?;
    fs::write(work.join("ignored_dir/secret.rs"), "한글 ignored dir\n")?;

    fs::create_dir_all(work.join("partial"))?;
    fs::write(work.join("partial/skip.rs"), "한글 skipped in partial\n")?;
    fs::write(
        work.join("partial/keep.rs"),
        "fn keep() { /* 한글_보존 */ }\n",
    )?;

    fs::create_dir_all(work.join("a"))?;
    fs::write(
        work.join("a/one.rs"),
        "line1\n// 한글_첫번째\nlet x = foo[0].bar(a+b);\n",
    )?;
    fs::write(work.join("a/one.txt"), "MixedCase_Token in txt\n")?;

    fs::create_dir_all(work.join("b/sub"))?;
    fs::write(work.join("b/sub/.gitignore"), "local.tmp\n")?;
    fs::write(work.join("b/sub/local.tmp"), "한글 nested gitignore\n")?;
    fs::write(
        work.join("b/sub/two.rs"),
        "// 두번째 한글\nlet MixedCase_Token = 1;\n",
    )?;

    fs::create_dir_all(work.join("c/deep/leaf"))?;
    fs::write(work.join("c/deep/leaf/three.rs"), "// 세번째\n")?;

    let mut bin_bytes = "한글".as_bytes().to_vec();
    bin_bytes.extend_from_slice(b"\0binary payload");
    fs::write(work.join("bin.dat"), bin_bytes)?;
    fs::write(work.join("bad_utf8.txt"), b"not utf8: \xff\xfe\n")?;
    symlink(work.join("a/one.rs"), work.join("link.rs"))?;
    Ok(())
}

#[tokio::test]
async fn grep_unicode_gitignore_skips_and_deterministic_order_hold_on_release_binary() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    plant_grep_tree(&work)?;

    // 1. Unicode script property `\p{Hangul}+` must work even without dev-dependency feature unification,
    //    return matches in strict byte-sorted path order, honour gitignore negation/nesting, and count skips.
    let out = run_grep(
        &work,
        &tmp.path().join("state-1"),
        json!({ "pattern": r"\p{Hangul}+" }),
    )
    .await?;
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines.first().copied(),
        Some(r#"4 matches in 4 files for "\\p{Hangul}+" in ."#),
        "header must report exact match and file counts:\n{out}"
    );
    let match_lines: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.contains(": ") && !line.starts_with('['))
        .collect();
    assert_eq!(
        match_lines,
        vec![
            "a/one.rs:2: // 한글_첫번째",
            "b/sub/two.rs:1: // 두번째 한글",
            "c/deep/leaf/three.rs:1: // 세번째",
            "partial/keep.rs:1: fn keep() { /* 한글_보존 */ }",
        ],
        "matches must appear in deterministic byte-sorted path order:\n{out}"
    );
    let footer = lines.last().copied().unwrap_or("");
    assert!(
        footer.contains("2 binary or non-UTF-8 files"),
        "footer must count both NUL-binary and invalid-UTF-8 files:\n{out}"
    );
    assert!(
        footer.contains("1 symbolic link"),
        "footer must count skipped symlinks:\n{out}"
    );
    assert!(
        footer.contains("4 names hidden by .gitignore"),
        "footer must count drop.log, ignored_dir, b/sub/local.tmp, partial/skip.rs:\n{out}"
    );

    // 2. Glob + case-insensitive + Unicode word class `\w+`.
    let out = run_grep(
        &work,
        &tmp.path().join("state-2"),
        json!({
            "pattern": r"mixedcase_\w+",
            "glob": "*.rs",
            "ignore_case": true
        }),
    )
    .await?;
    assert!(
        out.contains("1 match in 1 file")
            && out.contains("b/sub/two.rs:2: let MixedCase_Token = 1;"),
        "glob *.rs must exclude a/one.txt and match b/sub/two.rs case-insensitively:\n{out}"
    );

    // 3. Literal mode with regex metacharacters.
    let out = run_grep(
        &work,
        &tmp.path().join("state-3"),
        json!({
            "pattern": "foo[0].bar(a+b)",
            "literal": true
        }),
    )
    .await?;
    assert!(
        out.contains("1 match in 1 file") && out.contains("a/one.rs:3: let x = foo[0].bar(a+b);"),
        "literal mode must escape regex metacharacters:\n{out}"
    );

    Ok(())
}

#[tokio::test]
async fn grep_keeps_b1_unicode_classes_and_cargo_toml_pins_features() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    // Every kept Unicode regex class (`\w`, `\d`, `\s`, `\b`, `(?i)`, `\p{L}`, `\p{Hangul}`) works in the binary.
    fs::write(
        work.join("unicode_classes.txt"),
        "alpha_7 beta\n12 34\nFooBar\ncafé 99\n한글_끝\n",
    )?;
    for (idx, (pattern, expected_line)) in [
        (r"^\w+_\d\b", "unicode_classes.txt:1: alpha_7 beta"),
        (r"^\d+\s\d+$", "unicode_classes.txt:2: 12 34"),
        (r"(?i)^foobar$", "unicode_classes.txt:3: FooBar"),
        (r"^\p{L}+\s99$", "unicode_classes.txt:4: café 99"),
        (r"\p{Hangul}+_\p{Hangul}+", "unicode_classes.txt:5: 한글_끝"),
    ]
    .into_iter()
    .enumerate()
    {
        let out = run_grep(
            &work,
            &tmp.path().join(format!("state-kept-{idx}")),
            json!({ "pattern": pattern, "path": "unicode_classes.txt" }),
        )
        .await?;
        assert!(
            out.contains(expected_line),
            "kept Unicode class {pattern} must match `{expected_line}`:\n{out}"
        );
    }

    // Pin Cargo.toml B1 regex features so a future change cannot silently re-enable `"unicode"` or drop a kept class.
    let core_toml =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tongs-core/Cargo.toml"))?;
    let regex_line = core_toml
        .lines()
        .find(|line| line.trim_start().starts_with("regex ="))
        .ok_or("crates/tongs-core/Cargo.toml missing regex dependency line")?;
    for required in [
        "\"unicode-case\"",
        "\"unicode-gencat\"",
        "\"unicode-perl\"",
        "\"unicode-script\"",
        "\"perf-dfa\"",
        "\"perf-inline\"",
    ] {
        assert!(
            regex_line.contains(required),
            "tongs-core regex dependency must keep {required}: {regex_line}"
        );
    }
    for omitted in [
        "\"unicode\"",
        "\"unicode-age\"",
        "\"unicode-bool\"",
        "\"unicode-segment\"",
    ] {
        assert!(
            !regex_line.contains(omitted),
            "tongs-core regex dependency must omit {omitted} under B1: {regex_line}"
        );
    }

    Ok(())
}

#[tokio::test]
#[ignore = "standalone binary (cargo test --workspace unifies tongs-core dev-dep proptest -> regex-syntax/unicode); run via `cargo test -p tongs-cli --test diet_contracts -- --ignored` or with TONGS_TEST_BIN=target/release/tongs (also runs in CI via tests/smoke.rs)"]
async fn grep_dropped_unicode_classes_fail_by_name_as_bad_pattern() -> Res<()> {
    // Option B1 omits `unicode-age`, `unicode-bool`, and `unicode-segment` from `regex` (`docs/size.md`).
    // Patterns using those classes must fail explicitly as `bad_pattern`, never silently return "no matches".
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    fs::write(work.join("sample.txt"), "hello world\n")?;

    for (idx, pattern) in [
        r"\p{Age:15.0}",
        r"\p{Emoji}",
        r"\p{Grapheme_Cluster_Break:Extend}",
    ]
    .into_iter()
    .enumerate()
    {
        let out = run_grep(
            &work,
            &tmp.path().join(format!("state-dropped-{idx}")),
            json!({ "pattern": pattern }),
        )
        .await?;
        assert!(
            out.starts_with("bad_pattern:"),
            "dropped Unicode class {pattern} must fail by name as `bad_pattern` (never silently match nothing):\n{out}"
        );
        assert!(
            !out.contains("no matches"),
            "dropped Unicode class {pattern} must not report `no matches`:\n{out}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn grep_across_many_directories_returns_exact_byte_sorted_order() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;

    let mut expected = Vec::new();
    for dir_idx in (0..16).rev() {
        let dir_name = format!("dir_{dir_idx:02}");
        fs::create_dir_all(work.join(&dir_name))?;
        for file_idx in (0..8).rev() {
            let rel = format!("{dir_name}/file_{file_idx:02}.rs");
            if (dir_idx + file_idx) % 5 == 0 {
                fs::write(
                    work.join(&rel),
                    format!("// header\nconst NEEDLE_{dir_idx}_{file_idx}: u32 = 1;\n"),
                )?;
                expected.push(format!(
                    "{rel}:2: const NEEDLE_{dir_idx}_{file_idx}: u32 = 1;"
                ));
            } else {
                fs::write(work.join(&rel), "// no hit here\nfn noop() {}\n")?;
            }
        }
    }
    expected.sort();

    let out = run_grep(
        &work,
        &tmp.path().join("state"),
        json!({ "pattern": r"NEEDLE_\d+_\d+", "glob": "*.rs" }),
    )
    .await?;
    let got: Vec<&str> = out
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with('['))
        .collect();
    assert_eq!(
        got, expected,
        "multi-directory grep output must be strictly byte-sorted regardless of worker scheduling:\n{out}"
    );
    Ok(())
}

/// Minimal PTY session for black-box `tongs chat` verification.
struct PtyChat {
    child: Child,
    master: File,
    rx: mpsc::Receiver<Vec<u8>>,
    parser: vt100::Parser,
    raw: Vec<u8>,
    reader: Option<thread::JoinHandle<()>>,
}

impl PtyChat {
    fn start(url: &str, dir: &Path) -> Res<Self> {
        let master_fd: OwnedFd = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
        fcntl_setfd(&master_fd, FdFlags::CLOEXEC)?;
        grantpt(&master_fd)?;
        unlockpt(&master_fd)?;
        let slave_name = ptsname(&master_fd, Vec::new())?;
        let slave_path = std::ffi::OsStr::new(slave_name.to_str()?);
        let slave_in = OpenOptions::new().read(true).write(true).open(slave_path)?;
        let slave_out = slave_in.try_clone()?;
        let slave_err = slave_in.try_clone()?;
        tcsetwinsize(
            &master_fd,
            Winsize {
                ws_row: 32,
                ws_col: 100,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )?;

        let work = dir.join("work");
        let state = dir.join("state");
        fs::create_dir_all(&work)?;
        let mut command = Command::new(binary());
        command
            .args([
                "chat",
                "--endpoint",
                url,
                "--state-dir",
                &state.display().to_string(),
                "--no-tools",
            ])
            .current_dir(&work)
            .env_clear()
            .env("TERM", "xterm-256color")
            .env("LANG", "C.UTF-8")
            .env("TONGS_ASK_BUDGET", "off")
            .stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));
        let child = command.spawn()?;

        let master = File::from(master_fd);
        let mut read_end = master.try_clone()?;
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut buf = [0_u8; 4096];
            loop {
                let mut fds = [PollFd::new(&read_end, PollFlags::IN)];
                match poll(&mut fds, None) {
                    Ok(_) => {}
                    Err(Errno::INTR) => continue,
                    Err(_) => break,
                }
                match read_end.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        Ok(Self {
            child,
            master,
            rx,
            parser: vt100::Parser::new(
                NonZeroU16::new(32).ok_or("rows")?,
                NonZeroU16::new(100).ok_or("cols")?,
                500,
            ),
            raw: Vec::new(),
            reader: Some(reader),
        })
    }

    fn write_all(&mut self, bytes: &[u8]) -> Res<()> {
        self.master.write_all(bytes)?;
        self.master.flush()?;
        Ok(())
    }

    fn drain_until(&mut self, what: &str, pred: impl Fn(&str, &[u8]) -> bool) -> Res<()> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let text = self.screen_and_scrollback();
            if pred(&text, &self.raw) {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!("timed out waiting for {what}; screen:\n{text}").into());
            }
            match self
                .rx
                .recv_timeout(remaining.min(Duration::from_millis(200)))
            {
                Ok(chunk) => {
                    self.parser.process(&chunk);
                    self.raw.extend_from_slice(&chunk);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let text = self.screen_and_scrollback();
                    if pred(&text, &self.raw) {
                        return Ok(());
                    }
                    return Err(format!("pty closed before {what}; screen:\n{text}").into());
                }
            }
        }
    }

    fn screen_and_scrollback(&mut self) -> String {
        let mut out = String::new();
        self.parser.screen_mut().set_scrollback(500);
        let top = self.parser.screen().contents();
        self.parser.screen_mut().set_scrollback(0);
        let bottom = self.parser.screen().contents();
        out.push_str(&top);
        out.push('\n');
        out.push_str(&bottom);
        out
    }

    fn cooked(&self) -> Res<bool> {
        let attrs = tcgetattr(&self.master)?;
        Ok(attrs.local_modes.contains(LocalModes::ICANON))
    }

    fn finish(mut self) -> Res<(Option<i32>, bool, Vec<u8>)> {
        let status = self.child.wait()?;
        let cooked = self.cooked()?;
        while let Ok(chunk) = self.rx.recv_timeout(Duration::from_millis(50)) {
            self.parser.process(&chunk);
            self.raw.extend_from_slice(&chunk);
        }
        drop(self.master);
        if let Some(reader) = self.reader.take() {
            reader.join().ok();
        }
        Ok((status.code(), cooked, self.raw))
    }
}

#[test]
fn chat_pty_normalizes_nfd_hangul_and_renders_markdown_constructs() -> Res<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let markdown = concat!(
        "# Summary Title\n\n",
        "Check **bold**, `inline_code`, and &amp; &lt;tag&gt; &quot;quoted&quot;.\n\n",
        "```rust\n",
        "fn answer(x: i32) -> i32 { x + 42 }\n",
        "```\n\n",
        "| Metric | Value |\n",
        "|---|---|\n",
        "| size | 4MB |\n\n",
        "- outer item\n",
        "  - inner item\n",
    );
    let server = runtime.block_on(FakeServer::start(vec![Reply::text(markdown)]))?;
    let tmp = Tmp::new()?;
    let mut chat = PtyChat::start(&server.url(), tmp.path())?;

    // Wait for the initial synchronized frame, then answer the keyboard probe with plain DA1 so start-up completes fast.
    chat.drain_until("keyboard probe", |_, raw| {
        raw.windows(b"\x1b[c".len()).any(|w| w == b"\x1b[c")
    })?;
    chat.write_all(b"\x1b[?62;c")?;
    chat.drain_until("first frame", |_, raw| {
        raw.windows(b"\x1b[?2026h".len())
            .any(|w| w == b"\x1b[?2026h")
    })?;

    // Send macOS NFD Hangul for "한글" followed by Enter.
    let nfd_hangul = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}";
    chat.write_all(nfd_hangul.as_bytes())?;
    chat.write_all(b"\r")?;

    chat.drain_until("markdown rendered", |text, _| {
        text.contains("Summary Title")
            && text.contains("& <tag> \"quoted\"")
            && text.contains("fn answer(x: i32)")
            && text.contains("Metric")
            && text.contains("4MB")
            && text.contains("inner item")
    })?;

    // Quit cleanly with Ctrl-D and verify terminal teardown.
    chat.write_all(b"\x04")?;
    let (code, cooked, raw) = chat.finish()?;
    assert_eq!(code, Some(0), "tongs chat must exit 0 on Ctrl-D");
    assert!(cooked, "terminal must return to cooked mode on exit");
    let teardown = b"\x1b[?1004l\x1b[?2004l\x1b[?25h\x1b[0m";
    assert!(
        raw.windows(teardown.len()).any(|w| w == teardown),
        "teardown escape sequence must be written before exit"
    );

    // Verify the request sent over the wire received NFC-normalized "한글".
    let chat_req = server
        .requests()
        .into_iter()
        .find(|request| request.path.ends_with("/chat/completions"))
        .ok_or("fake server never received /chat/completions")?;
    let body: Value = serde_json::from_str(&chat_req.body)?;
    let user_content = body["messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|m| m["role"] == "user"))
        .and_then(|message| message["content"].as_str())
        .ok_or("request body missing user message content")?;
    assert!(
        user_content.contains("한글") && !user_content.contains('\u{1112}'),
        "NFD Hangul typed into the composer must be NFC-normalized on the wire: {user_content:?}"
    );
    Ok(())
}

/// Waits up to 3 seconds for the Unix process `pid` to disappear (`kill(pid, 0)` returns `ESRCH`),
/// yielding to the tokio runtime between polls so its orphan reaper collects killed children.
async fn wait_pid_gone(pid: u32) -> bool {
    let Some(raw) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return true;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if rustix::process::test_kill_process(raw).is_err() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Reads a single decimal PID from `path`, polling up to 3 seconds for the child process to write it.
async fn wait_pid_file(path: &Path) -> Res<u32> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(text) = tokio::fs::read_to_string(path).await
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return Ok(pid);
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for pid file {}", path.display()).into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn release_profile_keeps_panic_unwind_and_release_binary_carries_unwind_tables() -> Res<()> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root_toml = fs::read_to_string(manifest_dir.join("../../Cargo.toml"))?;
    let release_section = root_toml
        .split("[profile.release]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .ok_or("Cargo.toml missing [profile.release] section")?;
    assert!(
        release_section
            .lines()
            .any(|line| line.trim() == r#"panic = "unwind""#),
        "[profile.release] must keep panic = \"unwind\" so Drop guards clean up child groups and temp folders:\n{release_section}"
    );

    let bin = binary();
    let bytes = fs::read(&bin)?;
    // Check the LSDA landing-pad section (`.gcc_except_table` / `__gcc_except_tab`), which is only emitted when
    // unwinding is enabled; `.eh_frame` / `__unwind_info` are also present under `panic = "abort"`.
    #[cfg(target_os = "linux")]
    let marker: &[u8] = b".gcc_except_table";
    #[cfg(target_os = "macos")]
    let marker: &[u8] = b"__gcc_except_tab";
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let marker: &[u8] = b"";
    if !marker.is_empty() {
        assert!(
            bytes.windows(marker.len()).any(|window| window == marker),
            "binary {} lacks LSDA unwind section ({:?}); panic = \"abort\" would skip Drop cleanup",
            bin.display(),
            std::str::from_utf8(marker)
        );
    }
    Ok(())
}

#[tokio::test]
async fn panic_unwind_kills_shell_and_mcp_child_groups_and_removes_temp_folder() -> Res<()> {
    use tongs_core::engine::CancellationToken;
    use tongs_core::mcp::{self, ServerName, ServerSpec};
    use tongs_core::tools::{
        Confine, ExecEnv, ExecRequest, Executor as _, LocalExecutor, Millis, ShellEnv,
    };
    use tongs_core::workfolder::WorkFolder;

    struct TempGuard(std::path::PathBuf);
    impl Drop for TempGuard {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    let tmp = Tmp::new()?;
    let work_dir = tmp.path().join("work");
    let scratch_dir = tmp.path().join("tongs-sandbox-unwind-test");
    fs::create_dir_all(&work_dir)?;
    fs::create_dir_all(&scratch_dir)?;

    let shell_pid_file = tmp.path().join("shell.pid");
    let shell_child_file = tmp.path().join("shell.child");
    let mcp_log = tmp.path().join("fake.log");
    let mcp_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/mcp/fake-server.sh");

    let work_dir_t = work_dir;
    let scratch_t = scratch_dir.clone();
    let shell_pid_t = shell_pid_file.clone();
    let shell_child_t = shell_child_file.clone();
    let mcp_log_t = mcp_log.clone();

    let join = tokio::spawn(async move {
        let _temp_guard = TempGuard(scratch_t);
        let work = WorkFolder::new([work_dir_t.clone()]).expect("work folder");
        let cwd = work.resolve(".").expect("resolve root");
        let shell_env = ShellEnv::new([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);

        let cmd = format!(
            "printf '%s\\n' $$ > '{}'; /bin/sleep 60 & printf '%s\\n' $! > '{}'; wait",
            shell_pid_t.display(),
            shell_child_t.display()
        );
        let req = ExecRequest {
            argv: vec!["/bin/sh".to_owned(), "-c".to_owned(), cmd],
            cwd,
            env: ExecEnv::Only(shell_env.clone()),
            confine: Confine::Unconfined,
        };
        let _shell_running = LocalExecutor::new(Millis::new(200))
            .spawn(&req)
            .await
            .expect("start shell child");

        let spec = ServerSpec::new(ServerName::new("fake").expect("server name"), "/bin/sh")
            .with_args([
                mcp_script.display().to_string(),
                mcp_log_t.display().to_string(),
            ])
            .with_env([("FAKE_START".to_owned(), "grandchild".to_owned())].into())
            .with_cwd(work_dir_t);
        let _mcp_server = mcp::connect(&spec, &shell_env, &CancellationToken::new())
            .await
            .expect("connect fake mcp server");

        // Confirm all four child processes are up before triggering the panic.
        let _shell_pid = wait_pid_file(&shell_pid_t).await.expect("shell pid");
        let _shell_child = wait_pid_file(&shell_child_t).await.expect("shell child");
        let _mcp_pid = wait_pid_file(&mcp_log_t.with_extension("log.pid"))
            .await
            .expect("mcp pid");
        let _mcp_child_pid = wait_pid_file(&mcp_log_t.with_extension("log.child"))
            .await
            .expect("mcp child");

        panic!("intentional panic to verify unwind cleanup");
    })
    .await;

    let err = join.expect_err("spawned task must panic and unwind cleanly");
    assert!(
        err.is_panic(),
        "task panic must surface as JoinError::is_panic() under panic = \"unwind\""
    );

    let shell_pid = wait_pid_file(&shell_pid_file).await?;
    let shell_child_pid = wait_pid_file(&shell_child_file).await?;
    let mcp_pid = wait_pid_file(&mcp_log.with_extension("log.pid")).await?;
    let mcp_child_pid = wait_pid_file(&mcp_log.with_extension("log.child")).await?;

    assert!(
        wait_pid_gone(shell_pid).await,
        "shell child process {shell_pid} must be killed when its guard drops on panic unwind"
    );
    assert!(
        wait_pid_gone(shell_child_pid).await,
        "shell grandchild process {shell_child_pid} must be killed with its group on panic unwind"
    );
    assert!(
        wait_pid_gone(mcp_pid).await,
        "MCP server process {mcp_pid} must be killed when its handle drops on panic unwind"
    );
    assert!(
        wait_pid_gone(mcp_child_pid).await,
        "MCP grandchild process {mcp_child_pid} must be killed with its group on panic unwind"
    );
    assert!(
        !scratch_dir.exists(),
        "temp folder {} must be removed on panic unwind",
        scratch_dir.display()
    );
    Ok(())
}
