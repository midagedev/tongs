#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use tongs_core::hooks::{HookContext, NoHooks};

use super::*;

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("tongs-letters-{tag}-{}", std::process::id()));
        drop(fs::remove_dir_all(&path));
        fs::create_dir_all(&path).expect("a folder");
        Self(path)
    }

    fn program(&self, script: &str) -> PathBuf {
        let path = self.0.join(HOST);
        let draft = self.0.join("draft");
        fs::write(&draft, format!("#!/bin/sh\n{script}\n")).expect("a script");
        // WHY: a program this process wrote itself may still be open for writing in a child another test just forked.
        let copied = std::process::Command::new("/bin/cp")
            .args([&draft, &path])
            .status();
        assert!(copied.is_ok_and(|status| status.success()), "a copy");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("a program");
        path
    }

    fn letters(&self, script: &str) -> Letters {
        let person = HeldEnv::new([
            ("PATH", "/usr/bin:/bin".to_owned()),
            ("HERE", self.0.display().to_string()),
        ]);
        Letters::by(self.program(script), person)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn recognised(vars: &[(&str, &str)]) -> bool {
    let env = |name: &str| {
        vars.iter()
            .find(|(held, _)| *held == name)
            .map(|(_, value)| OsString::from(value))
    };
    Letters::of(&env, &HeldEnv::default()).is_some()
}

fn context() -> HookContext {
    HookContext {
        session_id: "0123456789abcdef0123456789abcdef"
            .parse()
            .expect("a session id"),
        work_folder: std::env::temp_dir(),
    }
}

fn prompt(text: &str) -> UserPromptInput {
    UserPromptInput {
        ctx: context(),
        prompt: text.to_owned(),
    }
}

#[test]
fn battle_is_recognised_by_its_terminal_its_session_and_its_program_together() {
    let folder = Folder::new("recognised");
    folder.program("exit 0");
    let path = folder.0.display().to_string();
    let whole = [
        ("TERM_PROGRAM", "tarae"),
        ("TARAE_SESSION", "31"),
        ("PATH", path.as_str()),
    ];
    for terminal in ["tarae", "battle"] {
        let mut vars = whole;
        if let Some(var) = vars.first_mut() {
            var.1 = terminal;
        }
        assert!(recognised(&vars), "a session of battle: {vars:?}");
    }
    for (at, other) in [
        (0, "iTerm.app"),
        (1, ""),
        (1, "../other"),
        (2, "/nowhere"),
        (2, "."),
    ] {
        let mut vars = whole;
        if let Some(var) = vars.get_mut(at) {
            var.1 = other;
        }
        assert!(!recognised(&vars), "{vars:?}");
    }
    let mut inside = whole.to_vec();
    inside.push(("CLAUDECODE", "1"));
    assert!(
        !recognised(&inside),
        "the letters of a session belong to the agent that runs tongs"
    );
}

#[tokio::test]
async fn a_prompt_goes_to_battle_and_its_letters_come_back_whole() {
    let folder = Folder::new("prompt");
    let letter = "a line of a letter\n    indented\n".repeat(300);
    let answer = json!({"hookSpecificOutput": {
        "hookEventName": "UserPromptSubmit", "sessionTitle": "x", "additionalContext": letter,
    }});
    fs::write(folder.0.join("answer"), answer.to_string()).expect("an answer");
    let letters = folder.letters(
        r#"echo "$@" > "$HERE/args"; cat > "$HERE/in"; [ "$2" != prompt ] || cat "$HERE/answer""#,
    );
    let hooks = letters.around(Arc::new(NoHooks));
    let report = hooks
        .user_prompt(&prompt("hello"), &CancellationToken::new())
        .await;
    assert_eq!(report.failures, []);
    let UserPromptVerdict::Pass { additions } = report.verdict else {
        panic!("a letter blocks nothing");
    };
    assert!(
        additions.len() > 1
            && additions
                .iter()
                .all(|part| part.text.len() <= CONTEXT_MAX_BYTES),
        "a letter over the bound of one entry takes several"
    );
    let whole: Vec<&str> = additions.iter().map(|part| part.text.as_str()).collect();
    assert_eq!(whole.join("\n"), letter.trim(), "and none of it is lost");
    assert_eq!(folder.read("args"), "hook prompt\n");
    let input: Value = serde_json::from_str(&folder.read("in")).expect("JSON");
    assert_eq!(input.get("prompt"), Some(&json!("hello")));
}

#[tokio::test]
async fn a_session_starts_with_the_note_and_a_stop_never_asks_for_another_turn() {
    let folder = Folder::new("start");
    let letters = folder.letters(
        r#"cat > "$HERE/$2"; [ "$2" != stop ] || echo '{"decision":"block","reason":"go on"}'"#,
    );
    let hooks = letters.around(Arc::new(NoHooks));
    let cancel = CancellationToken::new();
    let started = hooks
        .session_start(
            &SessionStartInput {
                ctx: context(),
                source: SessionStartSource::New,
            },
            &cancel,
        )
        .await;
    let said: Vec<&str> = started
        .verdict
        .additions
        .iter()
        .map(|part| part.text.as_str())
        .collect();
    assert_eq!(said, [NOTE]);
    assert!(folder.read("start").contains(r#""source":"startup""#));
    let stopped = hooks
        .stop(
            &StopInput {
                ctx: context(),
                last_assistant_message: "done".to_owned(),
                stop_reason: "end_turn".to_owned(),
                stop_returns: 0,
                stop_returns_max: 3,
            },
            &cancel,
        )
        .await;
    assert_eq!(stopped.verdict, StopVerdict::Pass);
    assert!(folder.read("stop").contains(r#""stop_hook_active":true"#));
}

#[tokio::test]
async fn a_battle_that_answers_otherwise_is_named_once_and_left_alone() {
    let folder = Folder::new("other");
    let letters = folder.letters("cat > /dev/null; echo unknown command; exit 1");
    let hooks = letters.around(Arc::new(NoHooks));
    let cancel = CancellationToken::new();
    let first = hooks.user_prompt(&prompt("one"), &cancel).await;
    let said: Vec<&str> = first
        .failures
        .iter()
        .map(|record| record.failure.detail.as_str())
        .collect();
    assert!(
        matches!(said.as_slice(), [why] if why.contains("battle_letters_off")),
        "{said:?}"
    );
    assert!(
        !hooks.has_hooks(HookEvent::UserPrompt),
        "nothing is asked again"
    );
    letters.post().keep("held");
    assert!(
        hooks.has_hooks(HookEvent::UserPrompt),
        "but a letter taken before still goes with the next prompt"
    );
    let second = hooks.user_prompt(&prompt("two"), &cancel).await;
    assert_eq!(second.failures, [], "one row, not one a prompt");
    let UserPromptVerdict::Pass { additions } = second.verdict else {
        panic!("a letter blocks nothing");
    };
    assert_eq!(additions, [entry("held".to_owned())]);
}

#[tokio::test]
async fn letters_arrive_one_after_the_other_until_battle_stops_waiting() {
    let folder = Folder::new("wait");
    let letters = folder.letters(
        r#"echo x >> "$HERE/n"
n=$(wc -l < "$HERE/n" | tr -d ' ')
[ "$n" -lt 3 ] || exit 0
echo "letter $n" >&2
exit 2"#,
    );
    let mut arrivals = Some(letters.listen());
    for wanted in ["letter 1", "letter 2"] {
        assert_eq!(Arrivals::next(&mut arrivals).await, Arrival::Letter);
        assert_eq!(letters.post().next().as_deref(), Some(wanted));
        letters.post().told(&Event::TurnStarted { turn: 1 });
    }
    let last = Arrivals::next(&mut arrivals).await;
    assert!(
        matches!(&last, Arrival::Off(why) if why.contains("battle_letters_off")),
        "{last:?}"
    );
    let more = tokio::time::timeout(Duration::from_millis(50), Arrivals::next(&mut arrivals)).await;
    assert!(more.is_err(), "and no more: {more:?}");
    let hooks = letters.around(Arc::new(NoHooks));
    assert!(
        !hooks.has_hooks(HookEvent::PostTool),
        "nor is battle told of the turns"
    );
}

#[tokio::test]
async fn a_dropped_wait_leaves_no_process_behind() {
    let folder = Folder::new("drop");
    let letters = folder.letters(r#"echo $$ > "$HERE/pid"; exec sleep 600"#);
    let arrivals = letters.listen();
    let written = async {
        loop {
            let pid = folder.read("pid");
            if pid.ends_with('\n') {
                return pid.trim().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let pid = tokio::time::timeout(Duration::from_secs(10), written)
        .await
        .expect("the wait starts");
    drop(arrivals);
    for _ in 0..400 {
        let alive = std::process::Command::new("/bin/kill")
            .args(["-0", &pid])
            .stderr(Stdio::null())
            .status()
            .expect("kill runs");
        if !alive.success() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("`battle hook wait` ({pid}) outlived the chat");
}

#[tokio::test]
async fn a_cancelled_run_does_not_wait_for_battle_and_keeps_the_letters_on() {
    let folder = Folder::new("cancel");
    let letters = folder.letters("exec sleep 600");
    let hooks = letters.around(Arc::new(NoHooks));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let report = hooks.user_prompt(&prompt("one"), &cancel).await;
    assert_eq!(report.failures, []);
    assert!(hooks.has_hooks(HookEvent::UserPrompt));
}

fn added(text: &str) -> Event {
    Event::Hooked {
        event: HookEvent::UserPrompt,
        hook: HOST.to_owned(),
        origin: HookOrigin::User,
        tool: None,
        entry: None,
        outcome: HookOutcome::Added {
            head: head_line(text),
        },
    }
}

#[tokio::test]
async fn a_letter_the_journal_never_took_comes_again_with_the_next_prompt_and_only_then() {
    let folder = Folder::new("again");
    let letters = folder.letters(
        r#"cat > /dev/null; [ "$2" = tools ] || exit 0
: > "$HERE/began"
until [ -e "$HERE/go" ]; do :; done
echo '{"hookSpecificOutput":{"additionalContext":"the letter"}}'"#,
    );
    let hooks = letters.around(Arc::new(NoHooks));
    let post = letters.post();
    let cancel = CancellationToken::new();
    let asked = letters.told("tools", json!({}), &cancel);
    let (failures, ()) = tokio::join!(asked, async {
        let began = async {
            while !folder.0.join("began").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let is_begun = tokio::time::timeout(PATIENCE, began).await.is_ok();
        assert!(is_begun, "the program runs");
        cancel.cancel();
        fs::write(folder.0.join("go"), "").expect("a sign to go on");
    });
    assert_eq!(failures, []);
    assert!(
        post.is_unread(),
        "a cancel loses nothing battle handed over"
    );
    for is_taken in [false, true] {
        let report = hooks
            .user_prompt(&prompt("next"), &CancellationToken::new())
            .await;
        let UserPromptVerdict::Pass { additions } = report.verdict else {
            panic!("a letter blocks nothing");
        };
        let said: Vec<&str> = additions.iter().map(|part| part.text.as_str()).collect();
        assert_eq!(said, ["the letter"]);
        if is_taken {
            post.told(&added("the letter"));
        }
        post.run_ended(false);
    }
    assert!(!post.is_unread(), "the journal has it");
    assert_eq!(post.give(), [], "and it comes no more");
}

#[test]
fn a_letter_whose_turn_never_began_waits_for_a_turn_that_does() {
    let post = Post::default();
    post.arrived("one".to_owned());
    post.arrived("two".to_owned());
    assert_eq!(post.next().as_deref(), Some("one"));
    assert_eq!(post.next(), None, "one at a time");
    assert!(post.run_ended(false), "the run was a letter's");
    assert!(!post.run_ended(false), "and this one was not");
    assert_eq!(
        post.next(),
        None,
        "the fault that stopped it would stop both"
    );
    post.told(&Event::TurnStarted { turn: 1 });
    post.run_ended(false);
    assert_eq!(
        post.next().as_deref(),
        Some("one"),
        "in the order they came"
    );
    post.run_ended(true);
    assert_eq!(
        post.next().as_deref(),
        Some("two"),
        "a person's hook refused it"
    );
    post.told(&Event::TurnStarted { turn: 1 });
    post.run_ended(false);
    assert!(!post.is_unread());
}
