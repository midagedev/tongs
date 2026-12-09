//! Scripted sessions: the messages a runtime would send, with the clock the runtime would stamp.

use tongs_tui::{
    Key, KeyCode, Mono, Msg, NodeId, Price, Tokens, TreeNode, TreeSnapshot, UiEvent, UiVerdict,
    WaitKind,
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

    /// Advances the clock by `ms`, one tick every 80 ms as a running turn would ask for.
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

    pub(crate) fn typed(&mut self, text: &str) -> &mut Script {
        for c in text.chars() {
            self.msgs.push(Msg::Key(Key::char(c)));
        }
        self
    }

    pub(crate) fn key(&mut self, key: Key) -> &mut Script {
        self.msgs.push(Msg::Key(key));
        self
    }

    pub(crate) fn enter(&mut self) -> &mut Script {
        self.key(Key::plain(KeyCode::Enter))
    }

    pub(crate) fn paste(&mut self, text: &str) -> &mut Script {
        self.msgs.push(Msg::Paste {
            text: text.to_owned(),
        });
        self
    }
}

const ANSWER: &str = "The parser fails on the **empty input** case.\n\n\
- `parse(\"\")` returns `Err` before the loop starts\n\
- the test expects `Ok(vec![])`\n\n\
Here is the fix:\n\n\
```rust\nfn parse(src: &str) -> Result<Vec<Item>, Error> {\n    if src.is_empty() {\n        return Ok(Vec::new());\n    }\n    scan(src)\n}\n```\n\n\
그래서 빈 입력은 이제 빈 목록을 돌려줍니다.";

fn node(id: u64, parent: Option<u64>, label: &str, turn: u32, reread: u64) -> TreeNode {
    TreeNode {
        id: NodeId(id),
        parent: parent.map(NodeId),
        label: label.to_owned(),
        turn,
        price: Price {
            reread: Tokens(reread),
            seconds: (reread > 0).then_some(3),
        },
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

fn stream_words(script: &mut Script, text: &str, per_word_ms: u64) {
    for piece in text.split_inclusive(' ') {
        script.text(piece).wait(per_word_ms);
    }
}

pub(crate) fn idle() -> Vec<Msg> {
    Script::new().wait(80).msgs.clone()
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
    stream_words(&mut s, ANSWER.get(..mid).unwrap_or(ANSWER), 40);
    s.msgs
}

pub(crate) fn turn_done() -> Vec<Msg> {
    let mut s = Script::new();
    s.typed("why does the parser test fail?").enter().wait(160);
    s.ev(UiEvent::ReasoningDelta {
        text: "Look at the failing test first.\nIt calls parse with an empty string.".to_owned(),
    })
    .wait(320);
    s.ev(UiEvent::ToolStarted {
        id: 1,
        name: "shell".to_owned(),
        command: Some("cargo test parser".to_owned()),
    })
    .wait(1_200);
    s.ev(UiEvent::ToolFinished {
        id: 1,
        exit: Some(101),
    })
    .wait(80);
    stream_words(&mut s, ANSWER, 40);
    s.ev(UiEvent::Usage {
        reused: Tokens(8_800),
        reread: Tokens(1_200),
        verdict: UiVerdict::Displaced {
            why: "branch switch".to_owned(),
        },
    });
    s.ev(UiEvent::TurnEnded).wait(80);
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
    s.ev(UiEvent::ReasoningDelta {
        text: "The target directory is stale.".to_owned(),
    })
    .wait(160);
    s.ev(UiEvent::ToolStarted {
        id: 1,
        name: "read".to_owned(),
        command: Some("Cargo.toml".to_owned()),
    })
    .wait(240);
    s.ev(UiEvent::ApprovalRequested {
        id: 2,
        tool: "shell".to_owned(),
        summary: "rm -rf target && cargo build --release".to_owned(),
    })
    .wait(2_000);
    s.typed("draft").wait(80);
    s.msgs
}

pub(crate) fn resume_fork() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::Resumed {
        turns: 12,
        warm: Tokens(0),
        will_reread: Tokens(14_000),
        seconds: Some(6),
    });
    s.ev(UiEvent::TreeChanged { tree: tree() }).wait(80);
    s.ev(UiEvent::Forked {
        from_turn: 2,
        kept_tokens: Tokens(12_400),
    })
    .wait(80);
    s.typed("try a different approach").wait(80);
    s.msgs
}

pub(crate) fn tree_overlay() -> Vec<Msg> {
    let mut s = Script::new();
    s.ev(UiEvent::TreeChanged { tree: tree() }).wait(80);
    s.key(Key::ctrl('t'))
        .key(Key::plain(KeyCode::Down))
        .wait(80);
    s.msgs
}

pub(crate) fn all() -> Vec<(&'static str, Vec<Msg>)> {
    vec![
        ("idle", idle()),
        ("typing_korean", typing_korean()),
        ("streaming_markdown", streaming_markdown()),
        ("turn_done", turn_done()),
        ("waiting_engine", waiting_engine()),
        ("refusal", refusal()),
        ("approval", approval()),
        ("resume_fork", resume_fork()),
        ("tree_overlay", tree_overlay()),
    ]
}
