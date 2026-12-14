//! TUI rendering and snapshot tests for lifecycle hooks at 100×30 and 40×12 (dark & light palettes):
//! - Start row (`hooks: 3 (2 before tools, 1 at stop)`), no extra `session_start` context row.
//! - `/hooks` listing (name, event in words, matcher, command cut with ellipsis, `failed last run` mark).
//! - Denied tool call rendered as one single row (`⊘ shell <target> · denied by hook guard: rm forbidden`),
//!   with no second hook row and no third reason row.
//! - Sent-back `stop` row at normal tool weight (not dim, never hidden by `show.notes: false`).
//! - Failed hook rows in plain words (no internal error identifiers or raw ms), visible even with `show.notes: false`.
//! - Added-context dim row obeying `show.notes: false`.
//! - Hook-forced approval card stating `hook review asks: confirm push` on its first body line with no `always`.
//! - Hostile control characters / ANSI escapes neutralized cleanly.

use std::num::NonZeroU16;

use tongs_tui::{
    Ask, Config, Depth, Effect, Held, HookListing, HookRow, HookRowKind, Key, KeyCode, Keys, Mods,
    Mono, Motion, Msg, Reason, Show, ShowKey, State, Theme, ToolFilter, ToolOutcome, Ui, UiEvent,
    is_terminal_hazard, reduce,
};

struct Term {
    parser: vt100::Parser,
    cols: u16,
    rows: u16,
}

impl Term {
    fn new(cols: u16, rows: u16) -> Self {
        let r = NonZeroU16::new(rows).unwrap_or(NonZeroU16::MIN);
        let c = NonZeroU16::new(cols).unwrap_or(NonZeroU16::MIN);
        Self {
            parser: vt100::Parser::new(r, c, 5000),
            cols,
            rows,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    fn screen_rows(&self) -> Vec<String> {
        self.parser
            .screen()
            .rows(0, self.cols)
            .take(usize::from(self.rows))
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    fn all_lines(&mut self) -> Vec<String> {
        let back = self.parser.screen().scrollback_len();
        let mut lines = Vec::new();
        for r in 0..back {
            self.parser.screen_mut().set_scrollback(back - r);
            let row = self
                .parser
                .screen()
                .rows(0, self.cols)
                .next()
                .unwrap_or_default();
            lines.push(row.trim_end().to_owned());
        }
        self.parser.screen_mut().set_scrollback(0);
        lines.extend(self.screen_rows());
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    fn text_plane(&mut self) -> String {
        let (row, col) = self.parser.screen().cursor_position();
        let mut out = self.all_lines().join("\n");
        out.push_str("\n--\ncursor (");
        out.push_str(&col.to_string());
        out.push_str(", ");
        out.push_str(&row.to_string());
        out.push(')');
        if self.parser.screen().hide_cursor() {
            out.push_str(" hidden");
        }
        out
    }

    fn cell(&self, row: u16, col: u16) -> Option<&vt100::Cell> {
        self.parser.screen().cell(row, col)
    }
}

fn play(msgs: &[Msg], cols: u16, rows: u16, theme: Theme) -> Term {
    let mut ui = Ui::new(Config {
        cols,
        rows,
        theme,
        depth: Depth::TrueColor,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    });
    let mut term = Term::new(cols, rows);
    let init = tongs_tui::setup(Keys::Legacy);
    term.feed(&init);
    for msg in msgs {
        ui.apply(msg.clone());
        let frame = ui.render();
        term.feed(&frame);
    }
    term
}

/// Plays `msgs` in Dark and Light palettes, asserts identical text plane, and returns Dark's text plane.
fn render_both_palettes(msgs: &[Msg], cols: u16, rows: u16) -> String {
    let mut dark = play(msgs, cols, rows, Theme::Dark);
    let mut light = play(msgs, cols, rows, Theme::Light);
    let dark_text = dark.text_plane();
    let light_text = light.text_plane();
    assert_eq!(
        dark_text, light_text,
        "text plane must match across dark and light themes at {cols}x{rows}"
    );
    dark_text
}

fn ev(event: UiEvent) -> Msg {
    Msg::Event(event)
}

fn open_msgs() -> Vec<Msg> {
    vec![
        ev(UiEvent::Opened {
            model: "qwen3.8-27b".to_owned(),
            engine: "bloomery".to_owned(),
            folder: "~/src/parser".to_owned(),
            held: Held::Unknown,
        }),
        Msg::Tick { at: Mono(100) },
    ]
}

fn start_row_scene() -> Vec<Msg> {
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::Info {
        text: "hooks: 3 (2 before tools, 1 at stop)".to_owned(),
    }));
    msgs.push(Msg::Tick { at: Mono(120) });
    msgs
}

fn slash_hooks_scene() -> Vec<Msg> {
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::HooksListed {
        listing: HookListing {
            off: None,
            hooks: vec![
                HookRow {
                    name: "guard".to_owned(),
                    event: "before tools".to_owned(),
                    matcher: Some("shell(git push *)".to_owned()),
                    command: "/usr/local/bin/check-git-push --strict".to_owned(),
                    failed_last_run: false,
                    project: false,
                },
                HookRow {
                    name: "lint".to_owned(),
                    event: "after tools".to_owned(),
                    matcher: Some("write".to_owned()),
                    command: "/usr/local/bin/run-very-long-workspace-linter --check --format=json"
                        .to_owned(),
                    failed_last_run: true,
                    project: false,
                },
                HookRow {
                    name: "verify".to_owned(),
                    event: "at stop".to_owned(),
                    matcher: None,
                    command: "/usr/local/bin/verify-before-stop".to_owned(),
                    failed_last_run: false,
                    project: false,
                },
            ],
            untrusted_project: None,
        },
    }));
    msgs.push(Msg::Tick { at: Mono(120) });
    msgs
}

fn denied_call_scene() -> Vec<Msg> {
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::UserMessage {
        text: "clean the build folder".to_owned(),
    }));
    msgs.push(ev(UiEvent::TurnStarted));
    msgs.push(ev(UiEvent::ToolStarted {
        id: 1,
        name: "shell".to_owned(),
        command: Some("rm -rf build".to_owned()),
    }));
    msgs.push(ev(UiEvent::ToolFinished {
        id: 1,
        outcome: ToolOutcome::DeniedByHook {
            hook: "guard".to_owned(),
            reason: Some("rm forbidden".to_owned()),
        },
        took_ms: None,
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    }));
    msgs.push(Msg::Tick { at: Mono(200) });
    msgs
}

fn sent_back_stop_scene() -> Vec<Msg> {
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::UserMessage {
        text: "implement the parser".to_owned(),
    }));
    msgs.push(ev(UiEvent::TurnStarted));
    msgs.push(ev(UiEvent::TextDelta {
        text: "Done implementing the parser.".to_owned(),
    }));
    msgs.push(ev(UiEvent::Hooked {
        line: "hook verify sent the model back (1 of 2): run cargo test before finishing"
            .to_owned(),
        kind: HookRowKind::Action,
    }));
    msgs.push(Msg::Tick { at: Mono(200) });
    msgs
}

fn failed_hook_scene() -> Vec<Msg> {
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::UserMessage {
        text: "run checks".to_owned(),
    }));
    msgs.push(ev(UiEvent::TurnStarted));
    msgs.push(ev(UiEvent::Hooked {
        line: "hook slow timed out after 10 s (before shell)".to_owned(),
        kind: HookRowKind::Failed,
    }));
    msgs.push(ev(UiEvent::Hooked {
        line: "hook lint exited with status 1 (at stop)".to_owned(),
        kind: HookRowKind::Failed,
    }));
    msgs.push(Msg::Tick { at: Mono(200) });
    msgs
}

#[test]
fn snapshot_hooks_start_row() {
    let msgs = start_row_scene();
    for (cols, rows, suffix) in [(100, 30, "100x30"), (40, 12, "40x12")] {
        let text = render_both_palettes(&msgs, cols, rows);
        assert!(text.contains("hooks: 3 (2 before tools, 1 at stop)"));
        insta::assert_snapshot!(format!("hooks_start_row_{suffix}"), text);
    }
}

#[test]
fn snapshot_slash_hooks() {
    let msgs = slash_hooks_scene();
    for (cols, rows, suffix) in [(100, 30, "100x30"), (40, 12, "40x12")] {
        let text = render_both_palettes(&msgs, cols, rows);
        assert!(text.contains("guard") && text.contains("before tools"));
        assert!(text.contains("lint") && text.contains("failed last run"));
        assert!(text.contains("verify") && text.contains("at stop"));
        assert!(text.contains('…'), "long command must be cut with ellipsis");
        insta::assert_snapshot!(format!("hooks_slash_list_{suffix}"), text);
    }
}

#[test]
fn snapshot_denied_call_is_exactly_one_row() {
    let msgs = denied_call_scene();
    for (cols, rows, suffix) in [(100, 30, "100x30"), (40, 12, "40x12")] {
        let mut dark = play(&msgs, cols, rows, Theme::Dark);
        let lines = dark.all_lines();
        let mentioning: Vec<&String> = lines
            .iter()
            .filter(|l| {
                l.contains("denied by hook") || l.contains("guard") || l.contains("rm forbidden")
            })
            .collect();
        assert_eq!(
            mentioning.len(),
            1,
            "exactly ONE row must mention a hook denial at {cols}x{rows}: {mentioning:?}"
        );
        if cols == 100 {
            assert_eq!(
                mentioning[0],
                "⊘ shell rm -rf build · denied by hook guard: rm forbidden"
            );
        }
        let text = render_both_palettes(&msgs, cols, rows);
        insta::assert_snapshot!(format!("hooks_denied_call_{suffix}"), text);
    }
}

#[test]
fn snapshot_sent_back_stop_is_normal_weight_not_dim() {
    let msgs = sent_back_stop_scene();
    // Verify the sent-back row uses normal body text color (not dim ash).
    let dark = play(&msgs, 100, 30, Theme::Dark);
    let screen = dark.screen_rows();
    let row_idx = screen
        .iter()
        .position(|r| r.contains("hook verify sent the model back"))
        .expect("sent-back row must appear on screen");
    let row_u16 = u16::try_from(row_idx).unwrap();
    // Column 2 is `'h'` of `"hook verify..."` after `"· "`.
    let cell = dark.cell(row_u16, 2).expect("cell must exist");
    assert_eq!(cell.contents(), "h");
    assert_eq!(
        cell.fgcolor(),
        vt100::Color::Default,
        "sent-back row text must be normal body weight (Default fg), not dim ash: {:?}",
        cell.fgcolor()
    );

    for (cols, rows, suffix) in [(100, 30, "100x30"), (40, 12, "40x12")] {
        let text = render_both_palettes(&msgs, cols, rows);
        insta::assert_snapshot!(format!("hooks_sent_back_stop_{suffix}"), text);
    }
}

#[test]
fn snapshot_failed_hooks_have_no_internal_names_or_raw_ms() {
    let msgs = failed_hook_scene();
    for (cols, rows, suffix) in [(100, 30, "100x30"), (40, 12, "40x12")] {
        let text = render_both_palettes(&msgs, cols, rows);
        for forbidden in [
            "hook_timeout",
            "hook_exit",
            "pre_tool",
            "10000ms",
            "10000 ms",
        ] {
            assert!(
                !text.contains(forbidden),
                "forbidden internal string `{forbidden}` appeared at {cols}x{rows}:\n{text}"
            );
        }
        insta::assert_snapshot!(format!("hooks_failed_{suffix}"), text);
    }
}

#[test]
fn show_notes_false_hides_context_note_but_keeps_sent_back_and_failures() {
    let show = Show::default().set(ShowKey::Notes, "false").unwrap();
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::ShowIs { show }));
    msgs.push(ev(UiEvent::Hooked {
        line: "hook env added context: branch main".to_owned(),
        kind: HookRowKind::Note,
    }));
    msgs.push(ev(UiEvent::Hooked {
        line: "hook verify sent the model back (1 of 2): run cargo test before finishing"
            .to_owned(),
        kind: HookRowKind::Action,
    }));
    msgs.push(ev(UiEvent::Hooked {
        line: "hook slow timed out after 10 s (before shell)".to_owned(),
        kind: HookRowKind::Failed,
    }));
    msgs.push(Msg::Tick { at: Mono(200) });

    let text = render_both_palettes(&msgs, 100, 30);
    assert!(
        !text.contains("hook env added context"),
        "dim context note must obey show.notes: false:\n{text}"
    );
    assert!(
        text.contains("hook verify sent the model back (1 of 2): run cargo test before finishing"),
        "sent-back row must remain visible under show.notes: false:\n{text}"
    );
    assert!(
        text.contains("hook slow timed out after 10 s (before shell)"),
        "failed hook row must remain visible under show.notes: false:\n{text}"
    );
}

#[test]
fn hook_forced_approval_card_says_who_asked_in_first_line_and_has_no_always() {
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::TurnStarted));
    msgs.push(ev(UiEvent::ApprovalRequested {
        id: 1,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "git push origin main".to_owned(),
            folder: None,
        },
        always: None,
        guard: Some("hook review asks: confirm push".to_owned()),
    }));
    msgs.push(Msg::Tick { at: Mono(600) });

    let mut term = play(&msgs, 100, 30, Theme::Dark);
    let lines = term.all_lines();
    let head_at = lines
        .iter()
        .position(|l| l.starts_with("╭─ "))
        .expect("approval card header must render");
    assert_eq!(
        lines.get(head_at + 1).map(String::as_str),
        Some("│  hook review asks: confirm push"),
        "first body line of approval card must say who asked: {lines:?}"
    );
    let full = lines.join("\n");
    assert!(
        !full.contains("always"),
        "hook-forced ask must offer no always"
    );
}

#[test]
fn slash_hooks_command_emits_list_hooks_effect() {
    let mut state = State::new(Config {
        cols: 100,
        rows: 30,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    });
    for ch in "/hooks".chars() {
        drop(reduce(
            &mut state,
            Msg::Key(Key {
                code: KeyCode::Char(ch),
                mods: Mods::default(),
            }),
        ));
    }
    let effects = reduce(
        &mut state,
        Msg::Key(Key {
            code: KeyCode::Enter,
            mods: Mods::default(),
        }),
    );
    assert_eq!(effects, vec![Effect::ListHooks]);
}

#[test]
fn hostile_control_characters_are_neutralized_in_hook_rows_and_listing() {
    let hostile = "bad\x1b[31m\x07\r\n\u{202e}hook";
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::Hooked {
        line: format!("hook {hostile} added context: {hostile}"),
        kind: HookRowKind::Note,
    }));
    msgs.push(ev(UiEvent::Hooked {
        line: format!("hook {hostile} exited with status 1 (at stop)"),
        kind: HookRowKind::Failed,
    }));
    msgs.push(ev(UiEvent::HooksListed {
        listing: HookListing {
            off: None,
            hooks: vec![HookRow {
                name: hostile.to_owned(),
                event: "at stop".to_owned(),
                matcher: None,
                command: hostile.to_owned(),
                failed_last_run: true,
                project: false,
            }],
            untrusted_project: None,
        },
    }));
    msgs.push(Msg::Tick { at: Mono(200) });

    let mut term = play(&msgs, 100, 30, Theme::Dark);
    for line in term.all_lines() {
        assert!(
            !line.chars().any(is_terminal_hazard),
            "control hazard leaked into rendered line: {line:?}"
        );
    }
}

#[test]
fn filtered_tool_row_and_inspect_show_hook_and_byte_counts() {
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::UserMessage {
        text: "read the big log".to_owned(),
    }));
    msgs.push(ev(UiEvent::TurnStarted));
    msgs.push(ev(UiEvent::ToolStarted {
        id: 1,
        name: "read".to_owned(),
        command: Some("build.log".to_owned()),
    }));
    msgs.push(ev(UiEvent::ToolFiltered {
        id: 1,
        filter: ToolFilter {
            hook: "shrink".to_owned(),
            original_bytes: 48_112,
            filtered_bytes: 2_040,
        },
    }));
    msgs.push(ev(UiEvent::ToolFinished {
        id: 1,
        outcome: ToolOutcome::Done { exit: None },
        took_ms: Some(15),
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    }));
    msgs.push(ev(UiEvent::TurnEnded {
        stop: tongs_tui::Stop::Done,
    }));
    msgs.push(Msg::Tick { at: Mono(200) });

    let text = render_both_palettes(&msgs, 100, 30);
    assert!(
        text.contains("✓ read build.log · filtered by shrink"),
        "tool row must say `· filtered by <name>`:\n{text}"
    );

    // Open `/inspect` (Ctrl-X) and verify the byte-count line with commas and arrow.
    msgs.push(Msg::Key(Key::ctrl('x')));
    msgs.push(Msg::Tick { at: Mono(250) });
    let inspect_text = render_both_palettes(&msgs, 100, 30);
    assert!(
        inspect_text.contains("filtered by hook shrink: 48,112 → 2,040 bytes"),
        "`/inspect` must show filtered hook and byte counts:\n{inspect_text}"
    );
}

#[test]
fn slash_hooks_trust_and_untrust_emit_effects_and_project_badge_renders() {
    let mut state = State::new(Config {
        cols: 100,
        rows: 30,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    });
    for (typed, expected) in [
        (
            "/hooks trust",
            Effect::TrustProjectHooks { confirm_hash: None },
        ),
        (
            "/hooks trust abcdef123456",
            Effect::TrustProjectHooks {
                confirm_hash: Some("abcdef123456".to_owned()),
            },
        ),
        ("/hooks untrust", Effect::UntrustProjectHooks),
    ] {
        for ch in typed.chars() {
            drop(reduce(
                &mut state,
                Msg::Key(Key {
                    code: KeyCode::Char(ch),
                    mods: Mods::default(),
                }),
            ));
        }
        let effects = reduce(
            &mut state,
            Msg::Key(Key {
                code: KeyCode::Enter,
                mods: Mods::default(),
            }),
        );
        assert_eq!(effects, vec![expected]);
    }

    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::HooksListed {
        listing: HookListing {
            off: None,
            hooks: vec![
                HookRow {
                    name: "guard".to_owned(),
                    event: "before tools".to_owned(),
                    matcher: Some("shell".to_owned()),
                    command: "/usr/local/bin/guard".to_owned(),
                    failed_last_run: false,
                    project: true,
                },
                HookRow {
                    name: "user-stop".to_owned(),
                    event: "at stop".to_owned(),
                    matcher: None,
                    command: "/usr/local/bin/stop".to_owned(),
                    failed_last_run: false,
                    project: false,
                },
            ],
            untrusted_project: Some(tongs_tui::UntrustedProjectHooks {
                path: ".tongs/hooks.json".to_owned(),
                short_hash: "abcdef123456".to_owned(),
                hooks: vec![HookRow {
                    name: "repo-check".to_owned(),
                    event: "at stop".to_owned(),
                    matcher: None,
                    command: "/repo/bin/check-all".to_owned(),
                    failed_last_run: false,
                    project: true,
                }],
            }),
        },
    }));
    msgs.push(Msg::Tick { at: Mono(120) });
    for (cols, rows) in [(100, 30), (40, 12)] {
        let text = render_both_palettes(&msgs, cols, rows);
        assert!(
            text.contains("project"),
            "project hooks must be marked `project` at {cols}x{rows}:\n{text}"
        );
        assert!(
            text.contains("/hooks trust")
                && text.contains("abcdef123456")
                && text.contains("repo-check")
                && text.contains("/repo/bin/check"),
            "untrusted project listing must show hash, hook name, and command at {cols}x{rows}:\n{text}"
        );
    }
}

#[test]
fn rewritten_call_shows_rewritten_by_hook_on_approval_card_and_tool_row() {
    let mut msgs = open_msgs();
    msgs.push(ev(UiEvent::UserMessage {
        text: "run deploy".to_owned(),
    }));
    msgs.push(ev(UiEvent::TurnStarted));
    msgs.push(ev(UiEvent::ApprovalRequested {
        id: 1,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "echo safe-deploy".to_owned(),
            folder: None,
        },
        always: None,
        guard: Some("rewritten by hook sanitize".to_owned()),
    }));
    msgs.push(Msg::Tick { at: Mono(600) });

    let mut term = play(&msgs, 100, 30, Theme::Dark);
    let lines = term.all_lines();
    let head_at = lines
        .iter()
        .position(|l| l.starts_with("╭─ "))
        .expect("approval card header must render");
    assert_eq!(
        lines.get(head_at + 1).map(String::as_str),
        Some("│  rewritten by hook sanitize"),
        "approval card first body line must say rewritten by hook <name>: {lines:?}"
    );
    let card_text = lines.join("\n");
    assert!(
        card_text.contains("echo safe-deploy"),
        "approval card must show the rewritten target:\n{card_text}"
    );

    // Finished tool row also carries the rewritten target and `· rewritten by hook <name>`.
    let mut done_msgs = open_msgs();
    done_msgs.push(ev(UiEvent::TurnStarted));
    done_msgs.push(ev(UiEvent::ToolStarted {
        id: 2,
        name: "shell".to_owned(),
        command: Some("echo safe-deploy".to_owned()),
    }));
    done_msgs.push(ev(UiEvent::ToolRewritten {
        id: 2,
        hook: "sanitize".to_owned(),
        command: None,
    }));
    done_msgs.push(ev(UiEvent::ToolFinished {
        id: 2,
        outcome: ToolOutcome::Done { exit: Some(0) },
        took_ms: Some(12),
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    }));
    done_msgs.push(Msg::Tick { at: Mono(200) });
    let done_text = render_both_palettes(&done_msgs, 100, 30);
    assert!(
        done_text.contains("✓ shell echo safe-deploy · rewritten by hook sanitize"),
        "tool row must show rewritten target and tag:\n{done_text}"
    );
}
