use std::fmt::Write as _;

use tongs_tui::{
    ApprovalMode, Ask, Cut, Engine, FileListing, Held, KeptTurn, Key, KeyCode, LeftOut, Mark, Mono,
    MoveKind, Msg, NodeId, Price, Reason, SessionCard, SessionId, ShadowedSkillRow, ShellEnd, Show,
    ShowKey, SkillListing, SkillRow, SkippedSkillRow, Stop, TodoChange, TodoItem, TodoList,
    TodoSwitch, Tokens, ToolOutcome, TreeNode, TreeSnapshot, UiEvent, UiImage, UiVerdict, WaitKind,
};

pub(crate) struct Script {
    pub(crate) msgs: Vec<Msg>,
    t: u64,
}

impl Script {
    pub(crate) fn new() -> Script {
        Script {
            msgs: Vec::new(),
            t: 0,
        }
    }

    fn metered() -> Script {
        let mut s = Script::new();
        s.ev(UiEvent::ShowIs {
            show: Show::default()
                .set(ShowKey::Meter, "true")
                .unwrap_or_default(),
        });
        s
    }

    pub(crate) fn now(&self) -> u64 {
        self.t
    }

    pub(crate) fn wait(&mut self, ms: u64) -> &mut Script {
        let end = self.t + ms;
        while self.t + 80 <= end {
            self.t += 80;
            self.msgs.push(Msg::Tick { at: Mono(self.t) });
        }
        if self.t < end {
            self.t = end;
            self.msgs.push(Msg::Tick { at: Mono(self.t) });
        }
        self
    }

    pub(crate) fn ev(&mut self, event: UiEvent) -> &mut Script {
        self.msgs.push(Msg::Event(event));
        self
    }

    pub(crate) fn text(&mut self, text: &str) -> &mut Script {
        self.ev(UiEvent::TextDelta {
            text: text.to_owned(),
        })
    }

    pub(crate) fn think(&mut self, text: &str) -> &mut Script {
        self.ev(UiEvent::ReasoningDelta {
            text: text.to_owned(),
        })
    }

    pub(crate) fn typed(&mut self, text: &str) -> &mut Script {
        for c in text.chars() {
            self.msgs.push(Msg::Key(Key::char(c)));
        }
        self
    }

    pub(crate) fn typing(&mut self, text: &str, per_char: u64) -> &mut Script {
        for c in text.chars() {
            self.msgs.push(Msg::Key(Key::char(c)));
            self.wait(per_char);
        }
        self
    }

    pub(crate) fn key(&mut self, key: Key) -> &mut Script {
        self.msgs.push(Msg::Key(key));
        self
    }

    pub(crate) fn code(&mut self, code: KeyCode) -> &mut Script {
        self.key(Key::plain(code))
    }

    pub(crate) fn enter(&mut self) -> &mut Script {
        self.code(KeyCode::Enter)
    }

    pub(crate) fn paste(&mut self, text: &str) -> &mut Script {
        self.msgs.push(Msg::Paste {
            text: text.to_owned(),
        });
        self
    }

    pub(crate) fn stream(&mut self, text: &str, per_word: u64) -> &mut Script {
        for piece in text.split_inclusive(' ') {
            self.text(piece).wait(per_word);
        }
        self
    }

    fn usage(&mut self, reused: u64, reread: u64, verdict: UiVerdict) -> &mut Script {
        self.ev(UiEvent::Usage {
            reused: Some(Tokens(reused)),
            reread: Some(Tokens(reread)),
            verdict: Some(verdict),
        })
    }

    fn ended(&mut self, stop: Stop) -> &mut Script {
        self.ev(UiEvent::TurnEnded { stop })
    }
}

const SETTLED_MS: u64 = 1_200;

const ANSWER: &str = "The parser fails on the **empty input** case.\n\n\
- `parse(\"\")` returns `Err` before the loop starts\n\
- the test expects `Ok(vec![])`\n\n\
Here is the fix:\n\n\
```rust\nfn parse(src: &str) -> Result<Vec<Item>, Error> {\n    if src.is_empty() {\n        return Ok(Vec::new());\n    }\n    scan(src)\n}\n```\n\n\
그래서 빈 입력은 이제 빈 목록을 돌려줍니다.";

const DIFF: &str = "@@ -12,6 +12,9 @@\n fn parse(src: &str) -> Result<Vec<Item>, Error> {\n+    if src.is_empty() {\n+        return Ok(Vec::new());\n+    }\n     scan(src)\n }";

fn node(id: u64, parent: Option<u64>, label: &str, turn: u32, reread: u64) -> TreeNode {
    TreeNode {
        id: NodeId(id),
        parent: parent.map(NodeId),
        label: label.to_owned(),
        turn,
        tokens: Some(Tokens(u64::from(turn) * 4_400)),
        price: Price {
            reread: Some(Tokens(reread)),
            kept: None,
            seconds: (reread > 0).then_some(3),
        },
        prompt: Some(format!("{label}, please")),
    }
}

fn tree() -> TreeSnapshot {
    TreeSnapshot {
        nodes: vec![
            node(1, None, "start", 1, 0),
            node(2, Some(1), "fix parser", 2, 0),
            node(3, Some(2), "add test", 3, 6_200),
            node(4, Some(1), "try nom", 2, 14_000),
        ],
        active: NodeId(3),
    }
}

fn opened(s: &mut Script) -> &mut Script {
    opened_holding(s, Held::Empty)
}

fn opened_holding(s: &mut Script, held: Held) -> &mut Script {
    s.ev(UiEvent::Opened {
        model: "qwen3.8-27b q4".to_owned(),
        engine: "bloomery".to_owned(),
        folder: "~/src/parser".to_owned(),
        held,
    })
}

fn session(
    id: u64,
    title: &str,
    turns: u32,
    tokens: u64,
    age_secs: u64,
    reread: u64,
) -> SessionCard {
    SessionCard {
        id: SessionId(id),
        title: title.to_owned(),
        folder: "~/src/parser".to_owned(),
        model: "qwen3.8-27b q4".to_owned(),
        age_secs,
        turns,
        tokens: Some(Tokens(tokens)),
        price: Price {
            reread: Some(Tokens(reread)),
            kept: None,
            seconds: (reread > 0).then_some(u32::try_from(reread / 2_300).unwrap_or(u32::MAX)),
        },
    }
}

fn sessions_list() -> Vec<SessionCard> {
    vec![
        session(41, "fix the empty-input parse", 3, 36_000, 300, 0),
        session(40, "port the lexer to nom", 7, 18_000, 3 * 3_600, 18_000),
        session(37, "벤치마크 정리", 5, 9_600, 26 * 3_600, 9_600),
        session(33, "README pass", 2, 4_100, 4 * 86_400, 4_100),
    ]
}

pub(crate) fn idle() -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn header() -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(400);
    s.msgs
}

pub(crate) fn header_warm() -> Vec<Msg> {
    let mut s = Script::new();
    opened_holding(&mut s, Held::Warm).wait(400);
    s.msgs
}

pub(crate) fn header_cold() -> Vec<Msg> {
    let mut s = Script::new();
    opened_holding(&mut s, Held::Cold).wait(400);
    s.msgs
}

pub(crate) fn header_unknown() -> Vec<Msg> {
    let mut s = Script::new();
    opened_holding(&mut s, Held::Unknown).wait(400);
    s.msgs
}

pub(crate) fn typing_korean() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("한글 입력 테스트")
        .wait(160)
        .paste("첫 줄\n둘째 줄 with latin\r\n셋째 줄")
        .wait(80);
    s.msgs
}

pub(crate) fn streaming_markdown() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(240);
    s.ev(UiEvent::Wait {
        kind: WaitKind::FirstToken,
        since: Mono(0),
    })
    .wait(480);
    let mid = ANSWER
        .char_indices()
        .map(|(i, _)| i)
        .rev()
        .nth(24)
        .unwrap_or(0);
    s.stream(ANSWER.get(..mid).unwrap_or(ANSWER), 40);
    s.msgs
}

const LONG_THOUGHT: &str = "Look at the failing test first.\n\
It calls parse with an empty string, and the test expects Ok(vec![]) for it.\n\
The parser fails on the empty input case: the loop starts before anything checks the source.\n\
So parse(\"\") returns the error the scanner makes of an empty source, Err before the loop starts.\n\
Let me check the scanner: it reads the first grapheme and errors when there is none.\n\
The fix is an early return for an empty source, before the scanner is asked for anything.\n\
I will read the parser, then run the test to see the failure as the test prints it.\n\
Then the answer says what the parser returned, what the test expected, and the fix with its code.\n\
The docs of the chat also say the test expects Ok for the empty input, so the test is right.\n\
Nothing else calls parse with an empty source, so the early return changes no other caller.\n\
Let me look at the test file too, to be sure the empty case is the one that fails and not a second one.\n\
The second case in the file is a single item, and it passes, so the empty case is the one to fix.";

pub(crate) fn thinking() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.think(LONG_THOUGHT).wait(2_400);
    s.msgs
}

fn thinking_for(ms: u64) -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    let lines: Vec<&str> = LONG_THOUGHT.split_inclusive('\n').collect();
    let step = ms / u64::try_from(lines.len()).unwrap_or(1);
    for line in lines {
        s.think(line).wait(step);
    }
    s.msgs
}

pub(crate) fn thinking_0s() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.think("Look at the failing test first.\n");
    s.msgs
}

pub(crate) fn thinking_12s() -> Vec<Msg> {
    thinking_for(12_000)
}

pub(crate) fn thinking_75s() -> Vec<Msg> {
    thinking_for(75_000)
}

pub(crate) fn thinking_all() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.think(LONG_THOUGHT).wait(2_400);
    s.key(Key::ctrl('e')).wait(400);
    s.msgs
}

pub(crate) fn thinking_line() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::ShowIs {
        show: Show::default().thinking_cycled().thinking_cycled(),
    });
    s.typed("why does the parser test fail?").enter().wait(160);
    s.think("Look at the failing test first.\nIt calls parse with an empty str")
        .wait(2_400);
    s.msgs
}

pub(crate) fn thought_done() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.think(LONG_THOUGHT).wait(3_000);
    s.ev(UiEvent::ToolStarted {
        id: 1,
        name: "shell".to_owned(),
        command: Some("cargo test parser".to_owned()),
    })
    .wait(1_200);
    s.ev(UiEvent::ToolFinished {
        id: 1,
        outcome: ToolOutcome::Done { exit: Some(101) },
        took_ms: None,
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    })
    .wait(80);
    s.msgs
}

fn turn(s: &mut Script) -> &mut Script {
    s.typed("why does the parser test fail?").enter().wait(160);
    s.think("Look at the failing test first.\nIt calls parse with an empty string.")
        .wait(320);
    s.ev(UiEvent::ToolStarted {
        id: 1,
        name: "shell".to_owned(),
        command: Some("cargo test parser".to_owned()),
    })
    .wait(1_200);
    s.ev(UiEvent::ToolFinished {
        id: 1,
        outcome: ToolOutcome::Done { exit: Some(101) },
        took_ms: None,
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    })
    .wait(80);
    s.stream(ANSWER, 40)
}

pub(crate) fn turn_done() -> Vec<Msg> {
    let mut s = Script::new();
    turn(&mut s)
        .usage(
            8_800,
            1_200,
            UiVerdict::Displaced {
                why: "branch switch".to_owned(),
            },
        )
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn meter_good() -> Vec<Msg> {
    let mut s = Script::metered();
    s.typed("and the docs?").enter().wait(160);
    s.stream("Updated the docs to say so.", 40)
        .usage(41_200, 312, UiVerdict::Met)
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn meter_switch() -> Vec<Msg> {
    let mut s = Script::metered();
    s.typed("and the docs?").enter().wait(160);
    s.ev(UiEvent::Wait {
        kind: WaitKind::Engine {
            reread: Tokens(14_000),
        },
        since: Mono(160),
    })
    .wait(2_400);
    s.stream("Updated the docs to say so.", 40)
        .usage(
            30_000,
            14_000,
            UiVerdict::Displaced {
                why: "branch switch".to_owned(),
            },
        )
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn meter_move() -> Vec<Msg> {
    let mut s = Script::metered();
    s.typed("and the tests?").enter().wait(160);
    s.usage(3_163, 21, UiVerdict::Met);
    s.ev(UiEvent::MoveRead {
        what: MoveKind::Switch,
        reread: Tokens(21),
        quoted: Some(Tokens(874)),
    });
    for id in 1..=2 {
        s.ev(UiEvent::ToolStarted {
            id,
            name: "read".to_owned(),
            command: Some("tests/parse.rs".to_owned()),
        })
        .wait(40);
        s.ev(UiEvent::ToolFinished {
            id,
            outcome: ToolOutcome::Done { exit: None },
            took_ms: Some(3),
            images: Vec::new(),
            reason: Reason::Unsaid,
            change: None,
            read: None,
        });
        s.usage(3_700 + 100 * id, 128, UiVerdict::Met);
    }
    s.stream("The tests cover the empty input now.", 40)
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn waiting_engine() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("continue").enter().wait(160);
    s.ev(UiEvent::Wait {
        kind: WaitKind::Engine {
            reread: Tokens(14_000),
        },
        since: Mono(160),
    })
    .wait(6_400);
    s.msgs
}

pub(crate) fn refusal() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("one more thing").enter().wait(160);
    s.ev(UiEvent::Refusal {
        reason: "context_full".to_owned(),
        next_step: "branch from an earlier turn or compact".to_owned(),
    })
    .wait(80);
    s.msgs
}

pub(crate) fn approval() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("clean the build").enter().wait(160);
    s.think("The target directory is stale.").wait(160);
    s.ev(UiEvent::ToolStarted {
        id: 1,
        name: "read".to_owned(),
        command: Some("Cargo.toml".to_owned()),
    })
    .wait(240);
    s.ev(UiEvent::ApprovalRequested {
        id: 2,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "rm -rf target && cargo build --release".to_owned(),
            folder: Some("~/src/parser".to_owned()),
        },
        always: Some("this exact command".to_owned()),
        guard: None,
    })
    .wait(2_000);
    s.typed("qx").wait(80);
    s.msgs
}

pub(crate) fn approval_mcp() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("find it").enter().wait(160);
    s.ev(UiEvent::ApprovalRequested {
        id: 4,
        tool: "mcp__files__search".to_owned(),
        ask: Ask::Mcp {
            server: "files".to_owned(),
            arguments: r#"{"query":"error recovery after an unclosed bracket in the lexer","paths":["src/lexer.rs","src/parser.rs","tests/recovery.rs"],"max_results":50,"include_hidden":false}"#.to_owned(),
        },
        always: Some("any call of this tool".to_owned()),
        guard: None,
    })
    .wait(2_000);
    s.msgs
}

pub(crate) fn approval_hooked() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("file it").enter().wait(160);
    s.ev(UiEvent::ApprovalRequested {
        id: 4,
        tool: "mcp__github__create_issue".to_owned(),
        ask: Ask::Mcp {
            server: "github".to_owned(),
            arguments: r#"{"owner":"acme","repo":"parser","title":"error recovery after an unclosed bracket","body":"The lexer stops at the first one."}"#.to_owned(),
        },
        always: None,
        guard: Some("hook `release-guard` asks: this repository is public, so an issue made here is read by everyone; say yes only when the text names no customer and no host".to_owned()),
    })
    .wait(2_000);
    s.msgs
}

pub(crate) fn approval_diff() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("fix it").enter().wait(160);
    s.ev(UiEvent::ApprovalRequested {
        id: 3,
        tool: "edit".to_owned(),
        ask: Ask::Diff {
            path: "src/parse.rs".to_owned(),
            diff: DIFF.to_owned(),
        },
        always: Some("edits under src/".to_owned()),
        guard: None,
    })
    .wait(800);
    s.code(KeyCode::Right).wait(80);
    s.msgs
}

pub(crate) fn approval_protected() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("set the hook up").enter().wait(160);
    s.ev(UiEvent::ApprovalRequested {
        id: 3,
        tool: "write".to_owned(),
        ask: Ask::Diff {
            path: ".git/hooks/pre-commit".to_owned(),
            diff: "@@ -0,0 +1,2 @@\n+#!/bin/sh\n+exit 0".to_owned(),
        },
        always: None,
        guard: Some("protected: .git".to_owned()),
    })
    .wait(800);
    s.msgs
}

fn long_diff() -> String {
    let mut diff = String::from(
        "@@ -40,8 +40,46 @@ impl Lexer {\n fn next_token(&mut self) -> Option<Token> {\n",
    );
    diff.push_str(
        &(0..36)
            .map(|i| format!("+    let t{i} = self.take_while(|c| c.is_alphanumeric());\n"))
            .collect::<Vec<_>>()
            .concat(),
    );
    diff.push_str("+    // A comment long enough to be wider than any screen this card is drawn on, so the whole view wraps it whole.\n");
    diff.push_str("-    todo!()\n-    unreachable!()\n }");
    diff
}

fn long_approval(s: &mut Script) -> &mut Script {
    s.typed("tokenize everything").enter().wait(160);
    s.ev(UiEvent::ApprovalRequested {
        id: 4,
        tool: "edit".to_owned(),
        ask: Ask::Diff {
            path: "src/lexer.rs".to_owned(),
            diff: long_diff(),
        },
        always: Some("edits under src/".to_owned()),
        guard: None,
    })
    .wait(800)
}

pub(crate) fn approval_long() -> Vec<Msg> {
    let mut s = Script::new();
    long_approval(&mut s);
    s.msgs
}

pub(crate) fn approval_whole() -> Vec<Msg> {
    let mut s = Script::new();
    long_approval(&mut s);
    s.code(KeyCode::Char('v')).wait(240);
    s.code(KeyCode::PageDown).wait(240);
    s.msgs
}

// RE-PIN(2026-12-11): the resume card of this scene and of `restored` says both numbers whatever the word (`N tokens
// kept · re-read up to M`), and its word is `Price::held`'s: warm while the engine keeps at least what it may read
// again. The snapshots `resume_fork_*` and `restored_*` were written again by hand (no test writes files on the machine
// the suite runs on): the whole line at 100 and 80 cells, the short word at 40 (`cold · 0 kept · re-read up to 14k`),
// the word alone at 20 where no pair of numbers fits. Derivation: 2 + 11 + 44 = 57 cells for the long cold line, 2 + 4
// + 29 = 35 for the short one. FAIL-first: the card's test and the rule's boundary test were red against the rule they
// replace (`kept > 0` read `Warm` for 21 kept against 22).
pub(crate) fn resume_fork() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::Resumed {
        turns: 12,
        warm: Some(Tokens(0)),
        will_reread: Some(Tokens(14_000)),
        seconds: Some(6),
    });
    s.ev(UiEvent::TreeChanged { tree: tree() }).wait(80);
    s.ev(UiEvent::Forked {
        from_turn: 2,
        kept_tokens: Some(Tokens(12_400)),
    })
    .wait(80);
    s.typed("try a different approach").wait(80);
    s.msgs
}

pub(crate) fn tree_overlay() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::TreeChanged { tree: tree() }).wait(80);
    s.key(Key::ctrl('t')).code(KeyCode::Down).wait(80);
    s.msgs
}

pub(crate) fn sessions() -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(SETTLED_MS);
    s.key(Key::ctrl('o')).wait(80);
    s.ev(UiEvent::SessionsListed {
        sessions: sessions_list(),
        left_out: LeftOut::default(),
    })
    .wait(80);
    s.code(KeyCode::Down).wait(80);
    s.msgs
}

fn editing_start(s: &mut Script) -> &mut Script {
    s.ev(UiEvent::TreeChanged { tree: tree() }).wait(80);
    s.key(Key::ctrl('t')).code(KeyCode::Up).wait(80);
    s.typed("e").wait(80);
    s.typed(" with nom").wait(80)
}

pub(crate) fn editing() -> Vec<Msg> {
    let mut s = Script::new();
    editing_start(&mut s);
    s.msgs
}

pub(crate) fn fork_edit() -> Vec<Msg> {
    let mut s = Script::new();
    editing_start(&mut s).enter().wait(160);
    s.ev(UiEvent::Forked {
        from_turn: 1,
        kept_tokens: Some(Tokens(4_400)),
    })
    .wait(240);
    s.msgs
}

fn stream_then_stop(s: &mut Script) -> &mut Script {
    s.typed("now add a fuzz test").enter().wait(160);
    s.stream(
        "Here is a fuzz target that feeds `parse` random bytes and checks it never panics:\n\n```rust\nfuzz_target!(|data: &[u8]| {\n    if let Ok(src) = ",
        40,
    );
    s.code(KeyCode::Esc).wait(240)
}

pub(crate) fn stopping() -> Vec<Msg> {
    let mut s = Script::new();
    stream_then_stop(&mut s);
    s.msgs
}

pub(crate) fn cancel() -> Vec<Msg> {
    let mut s = Script::new();
    stream_then_stop(&mut s).ended(Stop::Cancelled).wait(80);
    s.msgs
}

// RE-PIN(2026-12-12): the status rule's lead is Gleed's eyes and a space, three cells, from 41 columns up, where it was
// the ember's glyph and a space or the quiet clock's two blanks, two; below 41 the rule has no lead. 121 existing
// snapshots changed and 25 were added (the five `gleed_*` scenes below at the four sizes, and their `nocolor_gleed_*`
// forms). The suite wrote them again (`INSTA_UPDATE=new INSTA_FORCE_PASS=1`; the `assertion_line` line a new file
// carries was taken out, as no other file has one) after each new file was compared cell by cell with the one it
// replaced. The text plane differs in the rule's row alone, the row over the composer's, and the style planes in that
// row alone (in none under `NO_COLOR`, where the eyes have no style): 61 files from 41 columns up, 30 at 100x30 and 31
// at 80x24 (`nocolor_approval_80x24` with them), and 60 below, 30 at each of 40x12 and 20x3. From 41 up, in all 61 the
// row's first two cells become the eyes and a space, every cell after them stands one cell further right, in text and
// in style, in both palettes, and the rule gives up one cell (the ticks after a turn, where the row was a lead and a
// rule alone, are the same: the eyes take the lead's cell and the cell after it, and the rule gives up its last). At 40
// and below the row has no lead: the words stand two cells further left and the rule is two cells longer. The eyes
// start at 41 and not at 40, the opening's width, since at 40 their three cells leave the breadcrumb's path seven cells
// where it needs eight. In `waiting_engine_20x3` alone the room goes to a word (`engine (6s)` became `waiting: engine
// (6s)`, nineteen cells). The working scenes show the eyes at the frame their clock reads, the wink's second frame.
// FAIL-first: the tests that read the lead (`status.rs`'s `wait_and_refusal_grammar`, `view.rs`'s rule tests,
// `state.rs`'s and `ui.rs`'s rows) were red against the old lead, and against a lead of the eyes with no space; the row
// tests at 40 and 41 columns were red against the eyes from 40. RE-PIN 2026-12-12, the other cards' ambiguous glyphs:
// two became narrow ones of the same meaning, one cell for one. The price's "about" mark `≈` is `~` (`re-read up to 14k
// ~ 6 s`), and the whole view's range reads `22-42 of 45`. 14 existing snapshots changed: `approval_whole_100x30`,
// `approval_whole_80x24`, `resume_fork_100x30`, `resume_fork_80x24`, `sessions_100x30`, `sessions_80x24`,
// `sessions_40x12`, `sessions_unknown_100x30`, `sessions_unknown_80x24`, `sessions_unknown_40x12`,
// `tree_overlay_100x30`, `tree_overlay_80x24`, `nocolor_sessions_80x24` and `nocolor_tree_overlay_80x24`, 26 rows in
// all, written again as above and compared cell by cell: each row differs from the one it replaced in those cells
// alone, so no style plane changed. FAIL-first: the six tests that read the two glyphs and
// `no_card_draws_an_ambiguous_or_wide_glyph_it_has_not_named` were red while the old glyphs were still drawn.

// RE-PIN(2026-12-13): the menus. 21 existing snapshots changed, written again by the suite (`INSTA_UPDATE=new
// INSTA_FORCE_PASS=1`; the `assertion_line` line a new file carries was taken out, as no other file has one) after each
// new file was compared with the one it replaced, text and style planes. Four things changed, each in the rows it names
// alone. (1) While `/mode`'s menu is open and the input is empty, the hint row is the menu's keys (`↑↓ move ⏎ choose
// esc close`) where it was the composer's: `slash_mode_{100x30,80x24,40x12}` and `short_slash_mode_{80x8,40x8}`; the
// status line at its right then also fits the session's title, which it shows only beside every key, as the row has
// three keys to name and not four. (2) `/model` with the config's three engines is a menu (title, `▸ fast`, `local`,
// `zai`) where it was a wrapped sentence of rows: `slash_model_{100x30,80x24,40x12,20x3}`, and the hint row as in (1).
// (3) An answer with rows above the top of the screen has the dim line `↑ N lines above` over the status rule, until
// the next key: `slash_help_{40x12,20x3}` and the 20x3 snapshots of `shell_refused`, `slash_unknown`,
// `slash_mode_refused`, `slash_model_{unknown,busy,already,switched}` and `tool_blind_image`, where the line takes the
// row the last row of the answer (a blank one) had. (4) The session list with more cards than rows says how many it
// hides: `sessions_40x12` and `sessions_unknown_40x12` have `… 1 more` in the row after the third card, where the row
// was blank. No other row of any of the 21 differs. FAIL-first: `state/tests/menu.rs`, `layout/tests.rs` and
// `tests/ui/short.rs` read each of the four and were red against the commit before (no menu keys, no `Cell`, no note).

pub(crate) fn gleed_working() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(400);
    s.msgs
}

pub(crate) fn gleed_waiting() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("clean the build").enter().wait(160);
    s.ev(UiEvent::ApprovalRequested {
        id: 1,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "rm -rf target".to_owned(),
            folder: Some("~/src/parser".to_owned()),
        },
        always: None,
        guard: None,
    })
    .wait(2_000);
    s.msgs
}

pub(crate) fn gleed_failed() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("explain the parser")
        .enter()
        .wait(160)
        .code(KeyCode::Esc)
        .wait(240);
    s.msgs
}

pub(crate) fn gleed_idle() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.ev(UiEvent::ToolStarted {
        id: 1,
        name: "shell".to_owned(),
        command: Some("cargo test parser".to_owned()),
    })
    .wait(2_400);
    s.msgs
}

pub(crate) fn gleed_done() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("and the docs?").enter().wait(1_000);
    s.text("Updated the docs to say so.");
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn all() -> Vec<(&'static str, Vec<Msg>)> {
    vec![
        ("idle", idle()),
        ("header", header()),
        ("header_warm", header_warm()),
        ("header_cold", header_cold()),
        ("header_unknown", header_unknown()),
        ("typing_korean", typing_korean()),
        ("streaming_markdown", streaming_markdown()),
        ("thinking", thinking()),
        ("thinking_0s", thinking_0s()),
        ("thinking_12s", thinking_12s()),
        ("thinking_75s", thinking_75s()),
        ("thinking_line", thinking_line()),
        ("thinking_all", thinking_all()),
        ("thought_done", thought_done()),
        ("turn_done", turn_done()),
        ("meter_good", meter_good()),
        ("meter_switch", meter_switch()),
        ("meter_move", meter_move()),
        ("waiting_engine", waiting_engine()),
        ("refusal", refusal()),
        ("approval", approval()),
        ("approval_diff", approval_diff()),
        ("approval_protected", approval_protected()),
        ("approval_hooked", approval_hooked()),
        ("approval_mcp", approval_mcp()),
        ("approval_long", approval_long()),
        ("approval_whole", approval_whole()),
        ("resume_fork", resume_fork()),
        ("tree_overlay", tree_overlay()),
        ("sessions", sessions()),
        ("editing", editing()),
        ("fork_edit", fork_edit()),
        ("stopping", stopping()),
        ("cancel", cancel()),
        ("gleed_working", gleed_working()),
        ("gleed_waiting", gleed_waiting()),
        ("gleed_failed", gleed_failed()),
        ("gleed_idle", gleed_idle()),
        ("gleed_done", gleed_done()),
        ("cut_short", cut_short()),
        ("queued", queued()),
        ("tool_outcomes", tool_outcomes()),
        ("tool_failed_reason", tool_failed_reason()),
        ("tool_sandbox_refusal", tool_sandbox_refusal()),
        ("tool_failed_edit", tool_failed_edit()),
        ("check_passed", check_passed()),
        ("check_failed", check_failed()),
        ("tool_mcp", tool_mcp()),
        ("tool_image", tool_image()),
        ("tool_blind_image", tool_blind_image()),
        ("rhythm", rhythm()),
        ("usage_no_counts", usage_no_counts()),
        ("open_markers", open_markers()),
        ("restored", restored()),
        ("prices_unknown", prices_unknown()),
        ("tree_unknown", tree_unknown()),
        ("sessions_unknown", sessions_unknown()),
        ("slash_help", slash_help()),
        ("keys_card", keys_card()),
        ("slash_model", slash_model()),
        ("slash_model_unknown", slash_model_unknown()),
        ("slash_model_connecting", slash_model_connecting()),
        ("slash_model_switched", slash_model_switched()),
        ("slash_model_failed", slash_model_failed()),
        ("slash_model_already", slash_model_already()),
        ("slash_model_busy", slash_model_busy()),
        ("slash_unknown", slash_unknown()),
        ("slash_complete_one", slash_complete_one()),
        ("slash_complete_several", slash_complete_several()),
        ("slash_complete_near", slash_complete_near()),
        ("compact_waiting", compact_waiting()),
        ("compaction", compaction()),
        ("compaction_unfinished", compaction_unfinished()),
        ("compaction_stopped", compaction_stopped()),
        ("meter_no_window", meter_no_window()),
        ("mention_walking", mention_walking()),
        ("mention_matches", mention_matches()),
        ("mention_cut", mention_cut()),
        ("mention_no_match", mention_no_match()),
        ("history_search", history_search()),
        ("history_search_none", history_search_none()),
        ("earlier_reading", earlier_reading()),
        ("mode_ask", mode_idle(ApprovalMode::Ask)),
        ("mode_edits", mode_idle(ApprovalMode::Edits)),
        ("mode_plan", mode_idle(ApprovalMode::Plan)),
        ("mode_all", mode_idle(ApprovalMode::All)),
        ("mode_running", mode_running()),
        ("mode_question_on_the_rule", mode_question()),
        ("mode_barred_rows", mode_barred_rows()),
        ("slash_mode", slash_mode()),
        ("slash_mode_refused", slash_mode_refused()),
        ("mode_shell_running", mode_shell_running()),
        ("mode_connecting", mode_connecting()),
        ("shell_ran", shell_ran()),
        ("shell_failed_long", shell_failed_long()),
        ("shell_running", shell_running()),
        ("shell_cancelled", shell_cancelled()),
        ("shell_queued", shell_queued()),
        ("shell_hint", shell_hint()),
        ("shell_refused", shell_refused()),
        ("shell_not_recorded", shell_not_recorded()),
        ("todo_live", todo_live()),
        ("todo_stopped", todo_stopped()),
        ("todo_left", todo_left()),
        ("todo_carried", todo_carried()),
        ("todo_all_done", todo_all_done()),
        ("todo_slash", todo_slash()),
        ("fold", fold()),
        ("edit_after", edit_after()),
    ]
    .into_iter()
    .chain(command_scenes())
    .collect()
}

fn command_scenes() -> Vec<(&'static str, Vec<Msg>)> {
    vec![
        ("tool_shell_heredoc", tool_shell_heredoc()),
        ("tool_shell_long", tool_shell_long()),
        ("tool_shell_one_line", tool_shell_one_line()),
        ("tool_shell_wide", tool_shell_wide()),
        ("tool_shell_interrupted", tool_shell_interrupted()),
        ("tool_running_0s", tool_running_0s()),
        ("tool_running_1s", tool_running_1s()),
        ("tool_running_75s", tool_running_75s()),
        ("tool_running_other", tool_running_other()),
        ("tool_running_lines", tool_running_lines()),
        ("queued_counting", queued_counting()),
        ("approval_shell_lines", approval_shell_lines()),
        ("approval_shell_lines_whole", approval_shell_lines_whole()),
    ]
}

const TODO_FOUR: [(&str, Mark); 4] = [
    ("read the parser", Mark::Done),
    ("fix the bound", Mark::Doing),
    ("run the tests", Mark::Pending),
    ("write the docs", Mark::Pending),
];

fn todo_list(items: &[(&str, Mark)]) -> TodoList {
    TodoList::try_from(
        items
            .iter()
            .map(|(text, state)| TodoItem {
                text: (*text).to_owned(),
                state: *state,
            })
            .collect::<Vec<_>>(),
    )
    .expect("the model's list holds one doing item at most")
}

fn todo_session(s: &mut Script) {
    opened(s);
    s.ev(UiEvent::Todo {
        change: TodoChange::Is {
            switch: TodoSwitch::On,
        },
    });
    s.ev(UiEvent::Context {
        used: Tokens(44_000),
        window: Some(Tokens(131_072)),
        images: 0,
    });
    s.ev(UiEvent::SessionTitled {
        title: "parser".to_owned(),
    });
    s.wait(SETTLED_MS);
}

fn todo_run(s: &mut Script) -> &mut Script {
    s.typing("fix the empty-input case, step by step", 40)
        .enter()
        .wait(200);
    s.ev(UiEvent::TurnStarted).wait(480);
    s.ev(UiEvent::Todo {
        change: TodoChange::Written {
            list: todo_list(&TODO_FOUR),
        },
    });
    s.wait(640)
}

pub(crate) fn todo_live() -> Vec<Msg> {
    let mut s = Script::new();
    todo_session(&mut s);
    todo_run(&mut s).wait(1_600);
    s.msgs
}

pub(crate) fn todo_stopped() -> Vec<Msg> {
    let mut s = Script::new();
    todo_session(&mut s);
    todo_run(&mut s);
    s.stream(
        "The bound check in `scan()` skips the last byte, so an empty input reads past ",
        40,
    );
    s.code(KeyCode::Esc).wait(240);
    s.ended(Stop::Cancelled).wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn todo_left() -> Vec<Msg> {
    let mut s = Script::new();
    todo_session(&mut s);
    todo_run(&mut s);
    s.stream(
        "The parser returns `Ok(vec![])` for an empty input now. I'll run the tests and update the docs next.",
        40,
    )
    .usage(41_200, 312, UiVerdict::Met)
    .ended(Stop::Done)
    .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn todo_carried() -> Vec<Msg> {
    let mut s = Script::new();
    todo_session(&mut s);
    s.ev(UiEvent::Todo {
        change: TodoChange::Now {
            list: todo_list(&TODO_FOUR),
        },
    });
    s.typing("and the docs?", 60)
        .enter()
        .wait(200)
        .ev(UiEvent::TurnStarted)
        .wait(480);
    s.stream(
        "The docs already describe the empty case; I'll add the test next. ",
        40,
    );
    s.wait(1_200);
    s.msgs
}

pub(crate) fn todo_all_done() -> Vec<Msg> {
    let mut s = Script::new();
    todo_session(&mut s);
    todo_run(&mut s);
    s.stream("Fixed, tested and documented. ", 40).wait(200);
    s.ev(UiEvent::Todo {
        change: TodoChange::Written {
            list: todo_list(&TODO_FOUR.map(|(text, _)| (text, Mark::Done))),
        },
    });
    s.usage(41_200, 312, UiVerdict::Met)
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn todo_slash() -> Vec<Msg> {
    let mut s = Script::new();
    todo_session(&mut s);
    s.ev(UiEvent::Todo {
        change: TodoChange::Now {
            list: todo_list(&TODO_FOUR),
        },
    });
    s.typed("/todo").enter().wait(160);
    s.msgs
}

fn slash_session(s: &mut Script) {
    opened(s).wait(SETTLED_MS);
    s.ev(UiEvent::Context {
        used: Tokens(44_000),
        window: Some(Tokens(131_072)),
        images: 0,
    });
    s.ev(UiEvent::SessionTitled {
        title: "parser".to_owned(),
    });
}

// RE-PIN(2026-12-16): the answers' heads and the price the engine did not state. 22 existing snapshots changed, written
// again by the suite (`INSTA_UPDATE=new INSTA_FORCE_PASS=1`, the `assertion_line` line taken out) and read against the
// files they replace, text plane by text plane; no style plane changed. (1) `/help`, `/skills` and `/hooks` open with a
// head row, `/help · the commands you can type`, the command alone from 40 columns down where the words do not fit:
// `slash_help_*`, `short_help_*`, `slash_skills_{100x30,40x12}` and `hooks_ui__hooks_slash_list_*`; an answer taller
// than the screen says one more row above. (2) A price the engine did not state is not said, where the rows said
// `? price unknown`, `re-read ?` and `price ?`, and a count it did not state is left out: `sessions_unknown_*`,
// `tree_unknown_*`, `prices_unknown_*`. No other row of the 22 differs. FAIL-first: these snapshot tests,
// `short::the_row_over_the_rule_says_how_many_rows_of_an_answer_are_above_until_the_next_key` and the tests in
// `slash/tests.rs`, `sessions.rs` and `tree.rs` that read the heads, the words and the blank price were red against
// the code before.
//
// RE-PIN(2026-12-16, finishing round): 71 existing snapshots changed, written again by `INSTA_UPDATE=always` on the
// build host and read against the files they replace, row by row. (1) The session's title leaves the hint row (it is the
// tab's title and `/sessions`'s): the gauge ends at the right edge without `· parser`, the style columns of the row move
// with it: every snapshot that draws the hint row (`mode_*`, `mention_*`, `shell_*`, `history_search_*`, `todo_*`,
// `slash_*`, `compaction*`, `compact_waiting_*`, `earlier_reading_*`, `short_slash_*`, `prices_unknown_*`). (2) Under the
// echo of its command a card's head is its words alone, `the commands you can type`, `skills loaded for this session`
// (cut at a word with `…` where they do not fit: `slash_help_20x3`): `slash_help_*`, `slash_skills_{100x30,40x12}`.
// (3) A resumed session with no reuse rule says no `engine state unknown`: `prices_unknown_*`, one row fewer.
// (4) A note says its words first and ends with its name, dim, where it led with `refused: cannot_see:`:
// `tool_blind_image_*`, where a row fewer moves the screen by one at 40x12. (5) The approval card's `always` row keeps
// the tail of a path that does not fit (`in …rser` where `in ~/sr…` was): `approval_40x12`, `short_approval_40x8`. No
// other row differs. FAIL-first: these snapshot tests, and the tests that read the heads, the notes and the path in
// `state/tests/way_out.rs`, `slash/tests.rs`, `status.rs`, `approval.rs` and `width.rs`, were red against the code before.
//
// RE-PIN(2026-12-16, review fix): 2 existing snapshots changed, written again by `INSTA_UPDATE=always` on the build host
// and read against the files they replace: the approval card's `always` row says `in …` where the last folder does not
// fit, where it said `in …rser` (the end of a name): `approval_40x12`, `short_approval_40x8`, and in the first the style
// columns of that row end 4 cells earlier. 4 are new, `keys_card_{100x30,80x24,40x12,20x3}`: `?` on an empty composer
// opens the key card, not the command card. FAIL-first: `approval.rs` and `width.rs` tests of the path, and
// `state/tests/way_out.rs` for the card, were red against the code before.

pub(crate) fn slash_help() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("/help").enter().wait(160);
    s.msgs
}

pub(crate) fn keys_card() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("?").wait(160);
    s.msgs
}

pub(crate) fn slash_model() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.ev(UiEvent::Engines {
        engines: config_engines(),
        chosen: Some("fast".to_owned()),
    });
    s.typed("/model").enter().wait(160);
    s.msgs
}

pub(crate) const MANY_ENGINES: [&str; 12] = [
    "fast", "local", "zai", "glm", "qwen", "kimi", "llama", "gemma", "mistral", "granite", "phi",
    "nemo",
];

pub(crate) fn model_menu(downs: usize) -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.ev(UiEvent::Engines {
        engines: MANY_ENGINES.into_iter().map(Engine::named).collect(),
        chosen: None,
    });
    s.typed("/model").enter().wait(160);
    for _ in 0..downs {
        s.code(KeyCode::Down).wait(80);
    }
    s.msgs
}

pub(crate) fn tree_many(ups: usize) -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::TreeChanged {
        tree: TreeSnapshot {
            nodes: (1..=60)
                .map(|id| {
                    node(
                        id,
                        (id > 1).then(|| id - 1),
                        &format!("turn {id} of sixty"),
                        u32::try_from(id).unwrap_or(u32::MAX),
                        0,
                    )
                })
                .collect(),
            active: NodeId(60),
        },
    })
    .wait(80);
    s.key(Key::ctrl('t')).wait(80);
    for _ in 0..ups {
        s.code(KeyCode::Up).wait(80);
    }
    s.msgs
}

pub(crate) fn sessions_many(downs: usize) -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(SETTLED_MS);
    s.key(Key::ctrl('o')).wait(80);
    s.ev(UiEvent::SessionsListed {
        sessions: (1..=50)
            .map(|id| {
                session(
                    id,
                    &format!("session {id} of fifty"),
                    3,
                    9_000 + id * 100,
                    id * 3_600,
                    0,
                )
            })
            .collect(),
        left_out: LeftOut::default(),
    })
    .wait(80);
    for _ in 0..downs {
        s.code(KeyCode::Down).wait(80);
    }
    s.msgs
}

fn config_engines() -> Vec<Engine> {
    [
        ("fast", "qwen3.8-27b q4", "127.0.0.1:8080"),
        ("local", "qwen3.8-4b", "127.0.0.1:8081"),
        ("zai", "glm-4.6", "api.example.com"),
    ]
    .into_iter()
    .map(|(name, model, host)| Engine {
        model: Some(model.to_owned()),
        host: Some(host.to_owned()),
        ..Engine::named(name)
    })
    .collect()
}

fn model_session(s: &mut Script) {
    slash_session(s);
    s.ev(UiEvent::Engines {
        engines: config_engines(),
        chosen: Some("fast".to_owned()),
    });
}

pub(crate) fn slash_model_unknown() -> Vec<Msg> {
    let mut s = Script::new();
    model_session(&mut s);
    s.typed("/model zia").enter().wait(160);
    s.msgs
}

pub(crate) fn slash_model_connecting() -> Vec<Msg> {
    let mut s = Script::new();
    model_session(&mut s);
    s.typed("/model zai").enter().wait(1_600);
    s.msgs
}

pub(crate) fn slash_model_switched() -> Vec<Msg> {
    let mut s = Script::new();
    model_session(&mut s);
    s.typed("/model zai").enter().wait(800);
    s.ev(UiEvent::EngineSwitched {
        name: "zai".to_owned(),
        model: "glm-4.6".to_owned(),
        engine: "api.z.ai".to_owned(),
    });
    s.ended(Stop::Done).wait(160);
    s.msgs
}

pub(crate) fn slash_model_failed() -> Vec<Msg> {
    let mut s = Script::new();
    model_session(&mut s);
    s.typed("/model zai").enter().wait(800);
    s.ev(UiEvent::Refusal {
        reason: "connect_failed: zai: connection refused".to_owned(),
        next_step: "the chat stays on fast; check the engine's address and that it is running, then run /model zai again"
            .to_owned(),
    });
    s.wait(160);
    s.msgs
}

pub(crate) fn slash_model_already() -> Vec<Msg> {
    let mut s = Script::new();
    model_session(&mut s);
    s.typed("/model fast").enter().wait(160);
    s.msgs
}

pub(crate) fn slash_model_busy() -> Vec<Msg> {
    let mut s = Script::new();
    model_session(&mut s);
    s.typed("explain the parser").enter().wait(400);
    s.typed("/model zai").enter().wait(160);
    s.msgs
}

pub(crate) fn slash_unknown() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("/sesions").enter().wait(160);
    s.msgs
}

pub(crate) fn slash_complete_one() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("/ses").wait(160);
    s.msgs
}

pub(crate) fn slash_complete_several() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("/").wait(160);
    s.msgs
}

pub(crate) fn slash_complete_near() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("/sesions").code(KeyCode::Tab).wait(160);
    s.msgs
}

pub(crate) fn mention_walking() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("see @").wait(160);
    s.msgs
}

fn mention_files(cut: Cut) -> UiEvent {
    UiEvent::FilesListed {
        listing: FileListing {
            files: [
                "src/main.rs",
                "src/lib.rs",
                "docs/main.md",
                "문서/설명서/최종본.md",
                "my notes/main plan.md",
            ]
            .iter()
            .map(|f| (*f).to_owned())
            .collect(),
            cut,
            left_out: 0,
        },
    }
}

pub(crate) fn mention_matches() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("read @ma").ev(mention_files(Cut::Whole));
    s.key(Key::ctrl('n')).wait(160);
    s.msgs
}

pub(crate) fn mention_cut() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("@lib").ev(mention_files(Cut::Cut)).wait(160);
    s.msgs
}

pub(crate) fn mention_no_match() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("ask @zzz").ev(mention_files(Cut::Whole)).wait(160);
    s.msgs
}

pub(crate) fn history_search() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    for line in ["fix the parser", "run cargo test", "fix the lexer"] {
        s.typed(line)
            .enter()
            .ev(UiEvent::TurnEnded { stop: Stop::Done });
    }
    s.typed("half a thought")
        .key(Key::ctrl('r'))
        .typed("fix")
        .wait(160);
    s.msgs
}

pub(crate) fn history_search_none() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("one")
        .enter()
        .ev(UiEvent::TurnEnded { stop: Stop::Done });
    s.typed("draft").key(Key::ctrl('r')).typed("zzz").wait(160);
    s.msgs
}

pub(crate) fn earlier_reading() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.ev(UiEvent::HistoryReading);
    s.key(Key::plain(KeyCode::Up)).wait(160);
    s.msgs
}

pub(crate) fn cut_short() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("now add a fuzz test").enter().wait(160);
    s.stream(
        "Here is a fuzz target that feeds `parse` random bytes and checks it never panics. It runs",
        40,
    );
    s.wait(1_400).ended(Stop::Cut {
        why: "length limit".to_owned(),
    });
    s.wait(80);
    s.msgs
}

pub(crate) fn queued() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.stream("The parser fails on the **empty input** case.", 40);
    s.typed("and update the docs").enter().wait(120);
    s.typed("then run clippy on the whole workspace please")
        .enter()
        .wait(120);
    s.typed("also").wait(80);
    s.msgs
}

fn tool<'a>(s: &'a mut Script, id: u64, name: &str, command: &str) -> &'a mut Script {
    s.ev(UiEvent::ToolStarted {
        id,
        name: name.to_owned(),
        command: Some(command.to_owned()),
    })
}

fn finished(s: &mut Script, id: u64, outcome: ToolOutcome, took_ms: Option<u64>) -> &mut Script {
    s.ev(UiEvent::ToolFinished {
        id,
        outcome,
        took_ms,
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    })
}

pub(crate) fn tool_outcomes() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("tidy the crate").enter().wait(160);
    let calls = [
        (
            1,
            "read",
            "src/lib.rs",
            ToolOutcome::Done { exit: None },
            Some(12),
        ),
        (
            2,
            "shell",
            "cargo fmt --check",
            ToolOutcome::Done { exit: Some(1) },
            Some(840),
        ),
        (
            3,
            "fetch",
            "docs.rs/nom",
            ToolOutcome::Failed {
                name: "timeout".to_owned(),
            },
            Some(30_000),
        ),
        (4, "shell", "rm -rf target", ToolOutcome::Rejected, None),
        (
            5,
            "shell",
            "cargo build",
            ToolOutcome::Cancelled,
            Some(2_300),
        ),
        (6, "edit", "src/lib.rs", ToolOutcome::NotRun, None),
    ];
    for (id, name, command, outcome, took) in calls {
        tool(&mut s, id, name, command).wait(240);
        finished(&mut s, id, outcome, took).wait(80);
    }
    tool(&mut s, 7, "shell", "cargo test").wait(1_600);
    s.code(KeyCode::Esc).wait(160);
    s.ended(Stop::Cancelled).wait(80);
    s.msgs
}

fn finished_saying(
    s: &mut Script,
    id: u64,
    outcome: ToolOutcome,
    took_ms: Option<u64>,
    reason: Reason,
) -> &mut Script {
    s.ev(UiEvent::ToolFinished {
        id,
        outcome,
        took_ms,
        images: Vec::new(),
        reason,
        change: None,
        read: None,
    })
}

const SANDBOX_SHORT: &str = "sandbox: commands can write only in the work folder and $TMPDIR";
const SANDBOX_SHORTER: &str = "sandbox: commands can write only in the work folder";

pub(crate) fn tool_failed_reason() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("ship the build").enter().wait(160);
    tool(&mut s, 1, "shell", "ls dist").wait(240);
    finished(&mut s, 1, ToolOutcome::Done { exit: Some(0) }, Some(12)).wait(80);
    tool(&mut s, 2, "shell", "cp -r dist /srv/www").wait(240);
    finished_saying(
        &mut s,
        2,
        ToolOutcome::Done { exit: Some(1) },
        Some(840),
        Reason::Said {
            line: "cp: cannot create directory '/srv/www/dist': No such file or directory"
                .to_owned(),
        },
    )
    .wait(160);
    tool(&mut s, 3, "shell", "cargo test parser").wait(240);
    finished_saying(
        &mut s,
        3,
        ToolOutcome::Done { exit: Some(101) },
        Some(2_100),
        Reason::Said {
            line: "test one ... ok\ntest empty ... FAILED\n  left: 1\n right: 0\n\
                   test result: FAILED. 1 passed; 1 failed"
                .to_owned(),
        },
    )
    .wait(160);
    s.text("The folder is missing.");
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn tool_sandbox_refusal() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("save to home").enter().wait(160);
    tool(&mut s, 1, "shell", "cp notes.md ~/notes.md").wait(240);
    finished_saying(
        &mut s,
        1,
        ToolOutcome::Done { exit: Some(1) },
        Some(30),
        Reason::Sandbox {
            short: SANDBOX_SHORT.to_owned(),
            shorter: SANDBOX_SHORTER.to_owned(),
        },
    )
    .wait(160);
    s.text("The sandbox does not let me write there.");
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn tool_failed_edit() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("rename parser").enter().wait(160);
    tool(&mut s, 1, "edit", "src/parse.rs").wait(240);
    finished_saying(
        &mut s,
        1,
        ToolOutcome::Failed {
            name: "no_match".to_owned(),
        },
        Some(4),
        Reason::Said {
            line: "the text to replace is not in src/parse.rs (no_match)".to_owned(),
        },
    )
    .wait(160);
    tool(&mut s, 2, "edit", "src/parse.rs").wait(240);
    finished_saying(
        &mut s,
        2,
        ToolOutcome::Failed {
            name: "outside_work_folder".to_owned(),
        },
        Some(2),
        Reason::Said {
            line: "/etc/hosts is outside the work folder (outside_work_folder)".to_owned(),
        },
    )
    .wait(160);
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn check_passed() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("fix the parser").enter().wait(160);
    s.text("The parser is fixed.").wait(80);
    s.ev(UiEvent::Checked {
        line: "checked: test (cargo test) exited 0 in 12.3 s".to_owned(),
    })
    .wait(160);
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn check_failed() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("fix the parser").enter().wait(160);
    s.text("The parser is fixed.").wait(80);
    s.ev(UiEvent::Checked {
        line: "failing: test (cargo test) exited 101 in 3.2 s".to_owned(),
    })
    .wait(160);
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn tool_image() -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(SETTLED_MS);
    s.ev(UiEvent::Context {
        used: Tokens(12_400),
        window: Some(Tokens(131_072)),
        images: 0,
    });
    s.typed("what does the build screenshot show?")
        .enter()
        .wait(160);
    tool(&mut s, 1, "read", "shot.png").wait(240);
    s.ev(UiEvent::ToolFinished {
        id: 1,
        outcome: ToolOutcome::Done { exit: None },
        took_ms: Some(9),
        images: vec![UiImage {
            media: "png".to_owned(),
            width: 1280,
            height: 800,
            size: "94 KiB".to_owned(),
        }],
        reason: Reason::Unsaid,
        change: None,
        read: None,
    })
    .wait(80);
    s.ev(UiEvent::Context {
        used: Tokens(12_400),
        window: Some(Tokens(131_072)),
        images: 1,
    })
    .wait(160);
    s.msgs
}

pub(crate) fn tool_blind_image() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("what does the build screenshot show?")
        .enter()
        .wait(160);
    tool(&mut s, 1, "read", "shot.png").wait(240);
    finished(
        &mut s,
        1,
        ToolOutcome::Failed {
            name: "cannot_see".to_owned(),
        },
        Some(3),
    )
    .wait(80);
    s.ev(UiEvent::Note {
        id: Some("cannot_see".to_owned()),
        reason: "shot.png is a png image, 1280×800, 94 KiB; this engine takes no images (vision false, declared by /props)".to_owned(),
        next_step: "ask for an engine that takes images, or work from the file's name and size".to_owned(),
    })
    .wait(160);
    s.msgs
}

pub(crate) fn tool_mcp() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("find it").enter().wait(160);
    tool(
        &mut s,
        1,
        "mcp__files__search",
        r#"{"query":"error recovery after an unclosed bracket in the lexer","paths":["src/lexer.rs","src/parser.rs"],"max_results":50}"#,
    )
    .wait(240);
    finished(&mut s, 1, ToolOutcome::Done { exit: None }, Some(420)).wait(80);
    tool(&mut s, 2, "mcp__files__stat", r#"{"path":"src/lexer.rs"}"#).wait(240);
    finished(&mut s, 2, ToolOutcome::Done { exit: None }, Some(12)).wait(80);
    s.msgs
}

pub(crate) fn rhythm() -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(SETTLED_MS);
    s.ev(UiEvent::Context {
        used: Tokens(44_000),
        window: Some(Tokens(131_072)),
        images: 0,
    });
    s.ev(UiEvent::SessionTitled {
        title: "parser".to_owned(),
    });
    s.typed("why does the parser test fail?").enter().wait(160);
    s.think("Look at the failing test first.").wait(320);
    s.ev(UiEvent::Usage {
        reused: Some(Tokens(4_000)),
        reread: Some(Tokens(9_000)),
        verdict: None,
    });
    tool(&mut s, 1, "read", "tests/parse.rs").wait(160);
    finished(&mut s, 1, ToolOutcome::Done { exit: None }, Some(12)).wait(80);
    tool(&mut s, 2, "shell", "cargo test parser").wait(1_200);
    finished(
        &mut s,
        2,
        ToolOutcome::Done { exit: Some(101) },
        Some(1_180),
    )
    .wait(80);
    s.ev(UiEvent::Usage {
        reused: Some(Tokens(13_000)),
        reread: Some(Tokens(400)),
        verdict: None,
    });
    s.stream(
        "The parser fails on the **empty input** case: `parse(\"\")` returns `Err` before the loop starts.",
        40,
    );
    s.ev(UiEvent::Usage {
        reused: Some(Tokens(30_000)),
        reread: Some(Tokens(14_000)),
        verdict: None,
    })
    .ended(Stop::Done)
    .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn usage_no_counts() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("and the docs?").enter().wait(160);
    s.stream("Updated the docs to say so.", 40)
        .ev(UiEvent::Usage {
            reused: None,
            reread: None,
            verdict: None,
        })
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn open_markers() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("what goes wrong?").enter().wait(160);
    s.stream(
        "Three things:\n\n1. the loop\n2. the error\n3. **`\"\".parse::",
        40,
    );
    s.msgs
}

pub(crate) fn restored() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::Resumed {
        turns: 2,
        warm: Some(Tokens(9_200)),
        will_reread: Some(Tokens(0)),
        seconds: None,
    });
    s.ev(UiEvent::UserMessage {
        text: "why does the parser test fail?".to_owned(),
    });
    s.ev(UiEvent::TurnRestored);
    s.text("The parser fails on the **empty input** case.");
    s.ended(Stop::Done);
    s.ev(UiEvent::UserMessage {
        text: "and the docs?".to_owned(),
    });
    s.ev(UiEvent::TurnRestored);
    s.text("Updated the docs to say so.");
    s.ended(Stop::Done).wait(80);
    s.msgs
}

fn unpriced(mut node: TreeNode) -> TreeNode {
    node.price.reread = None;
    node.price.seconds = None;
    node
}

fn tree_with_unknown(active: u64) -> TreeSnapshot {
    TreeSnapshot {
        nodes: vec![
            node(1, None, "start", 1, 0),
            node(2, Some(1), "fix parser", 2, 0),
            node(3, Some(2), "add test", 3, 6_200),
            unpriced(node(4, Some(1), "try nom", 2, 0)),
        ],
        active: NodeId(active),
    }
}

pub(crate) fn prices_unknown() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::Resumed {
        turns: 12,
        warm: None,
        will_reread: None,
        seconds: None,
    });
    s.ev(UiEvent::TreeChanged {
        tree: tree_with_unknown(3),
    })
    .wait(80);
    s.ev(UiEvent::Forked {
        from_turn: 2,
        kept_tokens: None,
    })
    .wait(80);
    s.ev(UiEvent::TreeChanged {
        tree: tree_with_unknown(4),
    })
    .wait(80);
    s.msgs
}

pub(crate) fn tree_unknown() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::TreeChanged {
        tree: tree_with_unknown(3),
    })
    .wait(80);
    s.key(Key::ctrl('t')).code(KeyCode::Down).wait(80);
    s.msgs
}

pub(crate) fn sessions_unknown() -> Vec<Msg> {
    let mut s = Script::new();
    let mut list = sessions_list();
    if let Some(card) = list.get_mut(1) {
        card.price.reread = None;
        card.price.seconds = None;
    }
    s.key(Key::ctrl('o')).wait(80);
    s.ev(UiEvent::SessionsListed {
        sessions: list,
        left_out: LeftOut::default(),
    })
    .wait(80);
    s.code(KeyCode::Down).wait(80);
    s.msgs
}

type DemoNode = (u64, Option<u64>, &'static str, u32, u64, &'static str);

fn demo_tree(step: u8) -> TreeSnapshot {
    let all: [DemoNode; 8] = [
        (
            1,
            None,
            "map the lexer",
            1,
            12_400,
            "map how the lexer feeds the parser",
        ),
        (
            2,
            Some(1),
            "nom spike",
            2,
            19_000,
            "sketch a nom version of scan()",
        ),
        (
            3,
            Some(1),
            "error type",
            2,
            30_000,
            "give the parser a real error type",
        ),
        (
            4,
            Some(3),
            "wire errors",
            3,
            36_000,
            "wire the new errors through main",
        ),
        (
            5,
            Some(4),
            "파서 테스트 실패",
            4,
            44_000,
            "파서 테스트가 왜 실패하나요? why does the parser test fail?",
        ),
        (
            6,
            Some(3),
            "no unwraps",
            3,
            33_000,
            "wire the new errors through main, and no unwraps",
        ),
        (7, Some(5), "and the docs", 5, 45_000, "and the docs?"),
        (8, Some(7), "fuzz test", 6, 45_900, "now add a fuzz test"),
    ];
    let (count, active) = match step {
        0 => (4, 4),
        1 => (5, 5),
        2 => (6, 6),
        3 => (6, 5),
        4 => (7, 7),
        _ => (8, 8),
    };
    let nodes = &all[..count];
    let parent_of = |id: u64| nodes.iter().find(|n| n.0 == id).and_then(|n| n.1);
    let mut path = vec![active];
    while let Some(parent) = path.last().copied().and_then(parent_of) {
        path.push(parent);
    }
    let tokens_of = |id: u64| nodes.iter().find(|n| n.0 == id).map_or(0, |n| n.4);
    let shared = |id: u64| {
        let mut at = Some(id);
        while let Some(node) = at {
            if path.contains(&node) {
                return tokens_of(node);
            }
            at = parent_of(node);
        }
        0
    };
    TreeSnapshot {
        nodes: nodes
            .iter()
            .map(|&(id, parent, label, turn, tokens, prompt)| {
                let reread = tokens - shared(id);
                TreeNode {
                    id: NodeId(id),
                    parent: parent.map(NodeId),
                    label: label.to_owned(),
                    turn,
                    tokens: Some(Tokens(tokens)),
                    price: Price {
                        reread: Some(Tokens(reread)),
                        kept: None,
                        seconds: (reread > 0)
                            .then(|| u32::try_from(reread.div_ceil(2_300)).unwrap_or(u32::MAX)),
                    },
                    prompt: Some(prompt.to_owned()),
                }
            })
            .collect(),
        active: NodeId(active),
    }
}

const TYPE_MS: u64 = 45;

const EXPLAIN: &str = "`parse(\"\")` returns `Err(Empty)` before the scan loop starts, and the new test expects `Ok(vec![])`. \
The guard belongs in `parse`, not in `scan`:\n\n";

const FIXED: &str = "All 14 parser tests pass. 빈 입력은 이제 빈 목록을 돌려줍니다.";

pub(crate) fn demo() -> Vec<Msg> {
    let mut s = Script::new();
    demo_open(&mut s);
    demo_turn(&mut s);
    demo_branch(&mut s);
    demo_stop(&mut s);
    s.msgs
}

fn demo_open(s: &mut Script) {
    opened(s).wait(1_500);
    s.key(Key::ctrl('o')).wait(160);
    s.ev(UiEvent::SessionsListed {
        sessions: sessions_list(),
        left_out: LeftOut::default(),
    })
    .wait(1_400);
    s.code(KeyCode::Down).wait(600);
    s.code(KeyCode::Up).wait(700);
    s.enter().wait(160);
    opened_holding(s, Held::Warm);
    s.ev(UiEvent::UserMessage {
        text: "wire the new errors through main".to_owned(),
    });
    s.ev(UiEvent::TurnRestored);
    s.text("Done: `main` now returns `Result<(), ParseError>`.");
    s.usage(35_400, 600, UiVerdict::Met);
    s.ended(Stop::Done);
    s.ev(UiEvent::Resumed {
        turns: 3,
        warm: Some(Tokens(36_000)),
        will_reread: Some(Tokens(0)),
        seconds: None,
    });
    s.ev(UiEvent::TreeChanged { tree: demo_tree(0) });
    s.ev(UiEvent::SessionTitled {
        title: "fix the empty-input parse".to_owned(),
    });
    context(s, 36_000).wait(900);
}

fn context(s: &mut Script, used: u64) -> &mut Script {
    s.ev(UiEvent::Context {
        used: Tokens(used),
        window: Some(Tokens(131_072)),
        images: 0,
    })
}

fn request(s: &mut Script, reused: u64, reread: u64) -> &mut Script {
    s.usage(reused, reread, UiVerdict::Met)
}

fn demo_turn(s: &mut Script) {
    s.typing(
        "파서 테스트가 왜 실패하나요? why does the parser test fail?",
        TYPE_MS,
    )
    .wait(300)
    .enter()
    .wait(80);
    s.ev(UiEvent::TreeChanged { tree: demo_tree(1) });
    let since = Mono(s.now());
    s.ev(UiEvent::Wait {
        kind: WaitKind::FirstToken,
        since,
    })
    .wait(500);
    for piece in LONG_THOUGHT.split_inclusive('\n') {
        s.think(piece).wait(240);
    }
    s.key(Key::ctrl('e')).wait(900);
    s.key(Key::ctrl('e')).wait(300);
    s.ev(UiEvent::ToolStarted {
        id: 1,
        name: "shell".to_owned(),
        command: Some("cargo test parser".to_owned()),
    })
    .wait(1_400);
    s.ev(UiEvent::ToolFinished {
        id: 1,
        outcome: ToolOutcome::Done { exit: Some(101) },
        took_ms: Some(1_380),
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    })
    .wait(160);
    request(s, 36_000, 0);
    s.stream(EXPLAIN, 45);
    s.ev(UiEvent::ApprovalRequested {
        id: 2,
        tool: "edit".to_owned(),
        ask: Ask::Diff {
            path: "src/parse.rs".to_owned(),
            diff: DIFF.to_owned(),
        },
        always: Some("edits under src/".to_owned()),
        guard: None,
    })
    .wait(1_400);
    s.code(KeyCode::Right).wait(500);
    s.code(KeyCode::Left).wait(500);
    s.typed("y").wait(160);
    s.ev(UiEvent::ToolStarted {
        id: 2,
        name: "edit".to_owned(),
        command: Some("src/parse.rs".to_owned()),
    })
    .wait(240);
    s.ev(UiEvent::ToolFinished {
        id: 2,
        outcome: ToolOutcome::Done { exit: None },
        took_ms: Some(38),
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    })
    .wait(80);
    request(s, 36_000, 0);
    s.ev(UiEvent::ToolStarted {
        id: 3,
        name: "shell".to_owned(),
        command: Some("cargo test parser".to_owned()),
    })
    .wait(1_100);
    s.ev(UiEvent::ToolFinished {
        id: 3,
        outcome: ToolOutcome::Done { exit: Some(0) },
        took_ms: Some(1_060),
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: None,
        read: None,
    })
    .wait(80);
    request(s, 36_000, 0);
    s.stream(FIXED, 60);
    s.usage(36_000, 312, UiVerdict::Met).ended(Stop::Done);
    context(s, 44_000).wait(2_200);
}

fn demo_branch(s: &mut Script) {
    s.key(Key::ctrl('t')).wait(1_400);
    s.code(KeyCode::Up).wait(900);
    s.code(KeyCode::Up).wait(700);
    s.code(KeyCode::Down).wait(700);
    s.typed("e").wait(900);
    s.typing(", and no unwraps", TYPE_MS).wait(700);
    s.enter().wait(160);
    s.ev(UiEvent::Forked {
        from_turn: 2,
        kept_tokens: Some(Tokens(30_000)),
    });
    s.ev(UiEvent::TreeChanged { tree: demo_tree(2) }).wait(400);
    s.stream(
        "Done: `main` now returns `Result<(), ParseError>` and the three `unwrap()` calls are `?`.",
        50,
    );
    s.usage(30_000, 0, UiVerdict::Met).ended(Stop::Done);
    context(s, 33_000).wait(1_800);
    s.key(Key::ctrl('t')).wait(900);
    s.code(KeyCode::Up).wait(1_300);
    s.enter().wait(160);
    s.ev(UiEvent::TreeChanged { tree: demo_tree(3) });
    s.typing("and the docs?", TYPE_MS)
        .wait(200)
        .enter()
        .wait(80);
    s.ev(UiEvent::TreeChanged { tree: demo_tree(4) });
    let since = Mono(s.now());
    s.ev(UiEvent::Wait {
        kind: WaitKind::Engine {
            reread: Tokens(14_000),
        },
        since,
    })
    .wait(2_300);
    s.ev(UiEvent::WaitEnded).wait(300);
    s.stream(
        "Updated `docs/parser.md`: empty input is an empty list.",
        50,
    );
    s.usage(
        30_000,
        14_000,
        UiVerdict::Displaced {
            why: "branch switch".to_owned(),
        },
    )
    .ended(Stop::Done);
    context(s, 45_000).wait(2_400);
}

fn demo_stop(s: &mut Script) {
    s.typing("now add a fuzz test", TYPE_MS)
        .wait(200)
        .enter()
        .wait(80);
    s.ev(UiEvent::TreeChanged { tree: demo_tree(5) }).wait(320);
    s.stream(
        "Here is a fuzz target that feeds `parse` random bytes and checks it never panics:\n\n```rust\nfuzz_target!(|data: &[u8]| {\n    if let Ok(src) = std::str::from_utf8(data) {\n        let _ = ",
        45,
    );
    s.code(KeyCode::Esc).wait(1_000);
    s.ended(Stop::Cancelled).wait(2_000);
}

fn counted_session(s: &mut Script) {
    slash_session(s);
    s.typed("and the docs?").enter().wait(160);
    s.stream("Updated the docs to say so.", 40)
        .usage(41_200, 312, UiVerdict::Met)
        .ended(Stop::Done)
        .wait(SETTLED_MS);
}

pub(crate) fn compact_waiting() -> Vec<Msg> {
    let mut s = Script::new();
    counted_session(&mut s);
    s.typed("/compact").enter().wait(160);
    s.ev(UiEvent::TurnStarted).wait(160);
    let since = Mono(s.now());
    s.ev(UiEvent::Wait {
        kind: WaitKind::Summary,
        since,
    })
    .wait(3_200);
    s.msgs
}

pub(crate) fn compaction() -> Vec<Msg> {
    let mut s = Script::new();
    counted_session(&mut s);
    s.typed("/compact").enter().wait(160);
    s.ev(UiEvent::TurnStarted).wait(160);
    let since = Mono(s.now());
    s.ev(UiEvent::Wait {
        kind: WaitKind::Summary,
        since,
    })
    .wait(3_200);
    s.ev(UiEvent::Compacted {
        turns: 9,
        summary: Some(Tokens(1_200)),
        read: Some(Tokens(41_200)),
        kept: KeptTurn::Answered,
    });
    s.ev(UiEvent::ContextUnknown);
    s.ended(Stop::Done).wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn compaction_unfinished() -> Vec<Msg> {
    let mut s = Script::new();
    counted_session(&mut s);
    s.typed("/compact").enter().wait(160);
    s.ev(UiEvent::TurnStarted).wait(160);
    let since = Mono(s.now());
    s.ev(UiEvent::Wait {
        kind: WaitKind::Summary,
        since,
    })
    .wait(3_200);
    s.ev(UiEvent::Compacted {
        turns: 9,
        summary: Some(Tokens(1_200)),
        read: Some(Tokens(41_200)),
        kept: KeptTurn::Unfinished,
    });
    s.ev(UiEvent::ContextUnknown);
    s.ended(Stop::Done).wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn compaction_stopped() -> Vec<Msg> {
    let mut s = Script::new();
    counted_session(&mut s);
    s.typed("/compact").enter().wait(160);
    s.ev(UiEvent::TurnStarted).wait(160);
    let since = Mono(s.now());
    s.ev(UiEvent::Wait {
        kind: WaitKind::Summary,
        since,
    })
    .wait(1_600);
    s.key(Key::plain(KeyCode::Esc)).wait(160);
    s.ev(UiEvent::Refusal {
        reason: "compaction_stopped: the summary request was stopped".to_owned(),
        next_step: "nothing was changed; /compact asks again".to_owned(),
    })
    .wait(SETTLED_MS);
    s.msgs
}

fn mode_idle(mode: ApprovalMode) -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.ev(UiEvent::ModeIs {
        mode,
        all_allowed: true,
    });
    s.typed("plan the change").wait(160);
    s.msgs
}

fn mode_running() -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(SETTLED_MS);
    s.ev(UiEvent::ModeIs {
        mode: ApprovalMode::Edits,
        all_allowed: true,
    });
    s.typed("why does the parser test fail?").enter().wait(160);
    s.think("Look at the failing test first.\nIt calls parse with an empty str")
        .wait(2_400);
    s.msgs
}

fn mode_question() -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(SETTLED_MS);
    s.ev(UiEvent::ModeIs {
        mode: ApprovalMode::Ask,
        all_allowed: true,
    });
    s.typed("clean the build").enter().wait(160);
    s.ev(UiEvent::ApprovalRequested {
        id: 1,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: "rm -rf target".to_owned(),
            folder: Some("~/src/parser".to_owned()),
        },
        always: None,
        guard: None,
    })
    .wait(2_000);
    s.msgs
}

fn mode_barred_rows() -> Vec<Msg> {
    let mut s = Script::new();
    opened(&mut s).wait(SETTLED_MS);
    s.ev(UiEvent::ModeIs {
        mode: ApprovalMode::Plan,
        all_allowed: true,
    });
    s.typed("remove the build output").enter().wait(160);
    tool(&mut s, 1, "shell", "rm -rf target").wait(80);
    finished(&mut s, 1, ToolOutcome::DeniedByRule, None).wait(80);
    tool(&mut s, 2, "write", "notes.md").wait(80);
    finished(&mut s, 2, ToolOutcome::PlanMode, None).wait(80);
    s.stream(
        "I can only describe the change while the chat is in plan mode.",
        40,
    )
    .ended(Stop::Done)
    .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn meter_no_window() -> Vec<Msg> {
    let mut s = Script::metered();
    opened(&mut s).wait(SETTLED_MS);
    s.ev(UiEvent::Context {
        used: Tokens(44_000),
        window: None,
        images: 0,
    });
    s.ev(UiEvent::SessionTitled {
        title: "parser".to_owned(),
    });
    s.typed("and the docs?").enter().wait(160);
    s.stream("Updated the docs to say so.", 40)
        .usage(41_200, 312, UiVerdict::Met)
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn slash_mode() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.ev(UiEvent::ModeIs {
        mode: ApprovalMode::Edits,
        all_allowed: true,
    });
    s.typed("/mode").enter().wait(160);
    s.msgs
}

fn mode_shell_running() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.ev(UiEvent::ModeIs {
        mode: ApprovalMode::Plan,
        all_allowed: true,
    });
    s.typed("!cargo build").enter().wait(3_200);
    s.msgs
}

fn mode_connecting() -> Vec<Msg> {
    let mut s = Script::new();
    model_session(&mut s);
    s.ev(UiEvent::ModeIs {
        mode: ApprovalMode::Edits,
        all_allowed: true,
    });
    s.typed("/model zai").enter().wait(1_600);
    s.msgs
}

fn slash_mode_refused() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.ev(UiEvent::ModeIs {
        mode: ApprovalMode::Ask,
        all_allowed: true,
    });
    s.typed("/mode all").enter().wait(80);
    s.ev(UiEvent::ModeRefused {
        reason: "mode all is not allowed in this chat".to_owned(),
        next_step: "start the chat with --allow-all, then /mode all".to_owned(),
    })
    .wait(160);
    s.msgs
}

pub(crate) fn shell_ran() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("!ls src").enter().wait(160);
    s.ev(UiEvent::ShellRan {
        command: "ls src".to_owned(),
        end: ShellEnd::Exited { code: 0 },
        output: "lib.rs\nlexer.rs\nparser.rs\n".to_owned(),
    });
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn shell_failed_long() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("!cargo test --workspace").enter().wait(2_400);
    let mut output = String::new();
    for n in 1..=30 {
        writeln!(output, "test case_{n:02} ... ok").ok();
    }
    output.push_str("error: the very long line of a compiler that wraps its message past any width a screen has, with a \u{1b}[31mcolour\u{1b}[0m in it\n");
    output.push_str("test result: FAILED. 30 passed; 1 failed\n");
    s.ev(UiEvent::ShellRan {
        command: "cargo test --workspace".to_owned(),
        end: ShellEnd::Exited { code: 101 },
        output,
    });
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn shell_running() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("!cargo build").enter().wait(3_200);
    s.msgs
}

pub(crate) fn shell_cancelled() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("!sleep 30").enter().wait(1_600);
    s.code(KeyCode::Esc).wait(80);
    s.ev(UiEvent::ShellRan {
        command: "sleep 30".to_owned(),
        end: ShellEnd::Cancelled,
        output: String::new(),
    });
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn shell_queued() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.stream("The parser fails on the **empty input** case.", 40);
    s.typed("!git status").enter().wait(120);
    s.typed("and update the docs").enter().wait(120);
    s.typed("!ls").wait(80);
    s.msgs
}

pub(crate) fn shell_hint() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("!git log -3").wait(160);
    s.msgs
}

pub(crate) fn shell_not_recorded() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("!ls src").enter().wait(160);
    s.ev(UiEvent::ShellRan {
        command: "ls src".to_owned(),
        end: ShellEnd::Exited { code: 0 },
        output: "lib.rs\nmain.rs\n".to_owned(),
    });
    s.ev(UiEvent::Refusal {
        reason: "command_not_recorded: it ran; its output is above; the journal could not be written: io: cannot append journal: no space left on device".to_owned(),
        next_step: "the model will not read it: say what it printed in your next message, or run it again".to_owned(),
    });
    s.wait(80);
    s.msgs
}

pub(crate) fn shell_refused() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("!  ").enter().wait(160);
    s.msgs
}

pub(crate) fn fold() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("where does grep handle long lines?")
        .enter()
        .wait(160);
    for (id, took) in [(1, 166), (2, 67)] {
        tool(&mut s, id, "grep", "crates").wait(80);
        finished(&mut s, id, ToolOutcome::Done { exit: None }, Some(took)).wait(80);
    }
    for (id, path, took) in [
        (3, "crates/tongs-core/src/tools/files.rs", 0),
        (4, "crates/tongs-core/src/tools/cx.rs", 1),
        (5, "crates/tongs-core/tests/tools_suite/files.rs", 0),
        (6, "crates/tongs-core/src/tools/files/grep.rs", 2),
    ] {
        tool(&mut s, id, "read", path).wait(80);
        finished(&mut s, id, ToolOutcome::Done { exit: None }, Some(took)).wait(80);
    }
    s.stream("It trims long matched lines in grep.rs.", 40)
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn edit_after() -> Vec<Msg> {
    const APPLIED: &str = "\
@@ -12,4 +12,13 @@
 fn parse(src: &str) -> Result<Vec<Item>, Error> {
-    scan(src)
+    if src.is_empty() {
+        return Ok(Vec::new());
+    }
+    let trimmed = src.trim();
+    if trimmed.is_empty() {
+        return Ok(Vec::new());
+    }
+    let mut out = Vec::new();
+    out.extend(scan(trimmed)?);
+    Ok(out)
 }";
    let mut s = Script::new();
    s.typed("handle empty input in parse.rs").enter().wait(160);
    tool(&mut s, 1, "edit", "src/parse.rs").wait(160);
    s.ev(UiEvent::ToolFinished {
        id: 1,
        outcome: ToolOutcome::Done { exit: None },
        took_ms: Some(11),
        images: Vec::new(),
        reason: Reason::Unsaid,
        change: Some(APPLIED.to_owned()),
        read: None,
    })
    .wait(80);
    s.stream("Handled empty and blank input in parse.rs.", 40)
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

const HEREDOC: &str = "python3 - <<'EOF'\n    print(\"hello\")\nEOF\n";

const LONG_SCRIPT: [&str; 20] = [
    "python3 - <<'EOF'",
    "def edit(p, pairs):",
    "    s = open(p).read()",
    "    for old, new in pairs:",
    "        if old not in s:",
    "            raise SystemExit(f\"missing: {old}\")",
    "        s = s.replace(old, new)",
    "    open(p, \"w\").write(s)",
    "edit(\"src/parse.rs\", [",
    "    (\"fn parse(src: &str)\", \"fn parse(src: &str) -> Result<Vec<Item>, Error>\"),",
    "    (\"scan(src)\", \"scan(src.trim())\"),",
    "])",
    "edit(\"src/lexer.rs\", [",
    "    (\"todo!()\", \"return Err(Error::Empty)\"),",
    "])",
    "edit(\"src/token.rs\", [",
    "    (\"Eof => 0\", \"Eof => 1\"),",
    "])",
    "print(\"edited three files\")",
    "EOF",
];

const WIDE_SCRIPT: &str = "cargo test --workspace --no-fail-fast -- --test-threads=1 --nocapture parser lexer scanner token recovery diagnostics spans\n    RUST_LOG=debug RUST_BACKTRACE=1 cargo run --release -- --config configs/staging.toml --verbose --trace-requests --out target/trace.json\n\techo done\x1b[31m\r";

fn script_turn<'a>(s: &'a mut Script, command: &str, took_ms: u64) -> &'a mut Script {
    s.typed("apply the edits").enter().wait(160);
    tool(s, 1, "shell", command).wait(240);
    finished(s, 1, ToolOutcome::Done { exit: Some(0) }, Some(took_ms)).wait(80);
    s.stream("Applied.", 40).ended(Stop::Done).wait(SETTLED_MS)
}

pub(crate) fn tool_shell_heredoc() -> Vec<Msg> {
    let mut s = Script::new();
    script_turn(&mut s, HEREDOC, 58);
    s.msgs
}

pub(crate) fn tool_shell_long() -> Vec<Msg> {
    let mut s = Script::new();
    script_turn(&mut s, &LONG_SCRIPT.join("\n"), 212);
    s.msgs
}

pub(crate) fn tool_shell_long_inspected() -> Vec<Msg> {
    let mut s = Script::new();
    script_turn(&mut s, &LONG_SCRIPT.join("\n"), 212);
    s.key(Key::ctrl('x')).wait(160);
    s.msgs
}

pub(crate) fn tool_shell_one_line() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("check the format").enter().wait(160);
    tool(&mut s, 1, "shell", "cargo fmt --check").wait(240);
    finished(&mut s, 1, ToolOutcome::Done { exit: Some(1) }, Some(840)).wait(80);
    tool(&mut s, 2, "shell", "ls src\n").wait(240);
    finished(&mut s, 2, ToolOutcome::Done { exit: Some(0) }, Some(12)).wait(80);
    s.stream("Formatting needs a pass.", 40)
        .ended(Stop::Done)
        .wait(SETTLED_MS);
    s.msgs
}

pub(crate) fn tool_shell_wide() -> Vec<Msg> {
    let mut s = Script::new();
    script_turn(&mut s, WIDE_SCRIPT, 3_400);
    s.msgs
}

pub(crate) fn tool_shell_restored() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::Resumed {
        turns: 1,
        warm: Some(Tokens(9_200)),
        will_reread: Some(Tokens(0)),
        seconds: None,
    });
    s.ev(UiEvent::UserMessage {
        text: "apply the edits".to_owned(),
    });
    s.ev(UiEvent::TurnRestored);
    tool(&mut s, 1, "shell", &LONG_SCRIPT.join("\n"));
    finished(&mut s, 1, ToolOutcome::Done { exit: Some(0) }, Some(212));
    s.text("Applied.");
    s.ended(Stop::Done).wait(80);
    s.msgs
}

pub(crate) fn tool_shell_interrupted() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("apply the edits").enter().wait(160);
    tool(&mut s, 1, "shell", HEREDOC).wait(1_600);
    s.code(KeyCode::Esc).wait(160);
    s.ended(Stop::Cancelled).wait(80);
    s.msgs
}

fn running_turn<'a>(s: &'a mut Script, name: &str, command: &str, for_ms: u64) -> &'a mut Script {
    s.typed("run it").enter().wait(160);
    tool(s, 1, name, command).wait(for_ms)
}

pub(crate) fn tool_running_0s() -> Vec<Msg> {
    let mut s = Script::new();
    running_turn(&mut s, "shell", "cargo test --workspace", 960);
    s.msgs
}

pub(crate) fn tool_running_1s() -> Vec<Msg> {
    let mut s = Script::new();
    running_turn(&mut s, "shell", "cargo test --workspace", 1_000);
    s.msgs
}

pub(crate) fn tool_running_75s() -> Vec<Msg> {
    let mut s = Script::new();
    running_turn(&mut s, "shell", "cargo test --workspace", 75_000);
    s.msgs
}

pub(crate) fn tool_running_other() -> Vec<Msg> {
    let mut s = Script::new();
    running_turn(&mut s, "fetch", "docs.rs/nom/latest/nom/", 12_000);
    s.msgs
}

pub(crate) fn tool_running_lines() -> Vec<Msg> {
    let mut s = Script::new();
    running_turn(&mut s, "shell", HEREDOC, 3_000);
    s.msgs
}

pub(crate) fn queued_counting() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.stream("The parser fails on the **empty input** case.", 40);
    s.typed("and update the docs").enter().wait(2_200);
    s.typed("then run clippy on the whole workspace please")
        .enter()
        .wait(1_800);
    s.msgs
}

const APPROVED_LINES: &str = "for f in generated/*.rs; do\n    echo \"tidying $f\"\n    sed -i 's/old_name/new_name/g' \"$f\"\ndone\ngit add -A && git commit -m \"rename old_name to new_name across every generated file in the parser crate and its tests\"";

fn approval_lines(s: &mut Script) -> &mut Script {
    s.typed("tidy the generated files").enter().wait(160);
    s.ev(UiEvent::ApprovalRequested {
        id: 2,
        tool: "shell".to_owned(),
        ask: Ask::Command {
            command: APPROVED_LINES.to_owned(),
            folder: Some("~/src/parser".to_owned()),
        },
        always: Some("this exact command".to_owned()),
        guard: None,
    })
    .wait(2_000)
}

pub(crate) fn approval_shell_lines() -> Vec<Msg> {
    let mut s = Script::new();
    approval_lines(&mut s);
    s.msgs
}

pub(crate) fn approval_shell_lines_whole() -> Vec<Msg> {
    let mut s = Script::new();
    approval_lines(&mut s);
    s.code(KeyCode::Char('v')).wait(240);
    s.msgs
}

// RE-PIN(2026-12-13): Agent Skills (`/skills`). 9 existing snapshots changed (`slash_help_{100x30,80x24,40x12,20x3}`,
// `slash_complete_several_{100x30,80x24}`, `short_help_{80x6,80x8,40x8}`) because `/skills` joined the slash table, and
// 4 new snapshots were added (`skills_start_row_{100x30,40x12}`, `slash_skills_{100x30,40x12}`).
pub(crate) fn skills_start_row() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::Opened {
        model: "qwen3.8-27b q4".to_owned(),
        engine: "bloomery".to_owned(),
        folder: "~/src/parser".to_owned(),
        held: Held::Empty,
    })
    .ev(UiEvent::Info {
        text: "context: 131k tokens · auto-compact at 75%".to_owned(),
    })
    .ev(UiEvent::Info {
        text: "skills: 5 (2 project, 3 yours)".to_owned(),
    })
    .wait(400);
    s.msgs
}

pub(crate) fn slash_skills() -> Vec<Msg> {
    let mut s = Script::new();
    slash_session(&mut s);
    s.typed("/skills").enter().wait(80);
    s.ev(UiEvent::SkillsListed {
        listing: SkillListing {
            off: None,
            loaded: vec![
                SkillRow {
                    name: "commit".to_owned(),
                    source: ".tongs/skills".to_owned(),
                    description: "Draft concise commit messages matching repository style and verifying every staged hunk.".to_owned(),
                    shadows_builtin: false,
                },
                SkillRow {
                    name: "lint-fix".to_owned(),
                    source: "~/.agents/skills".to_owned(),
                    description: "Run workspace linters and fix warnings without changing behaviour.".to_owned(),
                    shadows_builtin: false,
                },
            ],
            unlisted: Vec::new(),
            skipped: vec![SkippedSkillRow {
                name: "broken".to_owned(),
                source: ".tongs/skills".to_owned(),
                reason: "missing required `description` field".to_owned(),
            }],
            shadowed: vec![ShadowedSkillRow {
                name: "commit".to_owned(),
                source: "~/.claude/skills".to_owned(),
                by: ".tongs/skills".to_owned(),
            }],
        },
    })
    .wait(160);
    s.msgs
}
