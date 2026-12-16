use std::ffi::OsString;
use std::fs;
use std::sync::Mutex;

use super::*;
use crate::app::tests::dir::TempDir;

#[expect(
    clippy::disallowed_methods,
    reason = "the chat's own end is unbounded (R20); this stands in for it"
)]
fn silence() -> (mpsc::UnboundedSender<Word>, Words) {
    mpsc::unbounded_channel()
}

fn words(value: &str) -> Vec<String> {
    let line = CommandLine::split(value)
        .expect("the value can be read")
        .expect("it holds a word");
    let mut all = vec![line.program().to_owned()];
    all.extend(line.arguments().iter().cloned());
    all
}

#[test]
fn a_command_line_is_split_into_words_by_white_space() {
    assert_eq!(words("code --wait"), ["code", "--wait"]);
    assert_eq!(
        words("  emacsclient   -t\t-a \"\" "),
        ["emacsclient", "-t", "-a", ""]
    );
    assert_eq!(words("vim"), ["vim"]);
}

#[test]
fn quotes_keep_white_space_in_a_word_and_join_to_the_text_next_to_them() {
    assert_eq!(
        words("'/Applications/My Editor/bin/ed' -w"),
        ["/Applications/My Editor/bin/ed", "-w"]
    );
    assert_eq!(words("vim -c \"set tw=72\""), ["vim", "-c", "set tw=72"]);
    assert_eq!(words("a'b c'\"d e\"f"), ["ab cd ef"]);
    assert_eq!(words("'it''s'"), ["its"]);
}

#[test]
fn a_backslash_escapes_the_next_character_outside_quotes_and_a_quote_or_backslash_inside_double_quotes()
 {
    assert_eq!(words("my\\ editor -x"), ["my editor", "-x"]);
    assert_eq!(
        words("ed \"a\\\"b\" \"c\\\\d\" \"e\\nf\""),
        ["ed", "a\"b", "c\\d", "e\\nf"]
    );
    assert_eq!(
        words("ed 'a\\b'"),
        ["ed", "a\\b"],
        "a single quote keeps a backslash"
    );
}

#[test]
fn nothing_is_expanded_and_no_shell_is_run() {
    assert_eq!(
        words("$HOME/bin/ed ~/x *.md"),
        ["$HOME/bin/ed", "~/x", "*.md"]
    );
    assert_eq!(
        words("ed; rm -rf / | tee & echo `id` $(id)"),
        [
            "ed;", "rm", "-rf", "/", "|", "tee", "&", "echo", "`id`", "$(id)"
        ],
        "the characters a shell reads are characters of a word"
    );
}

#[test]
fn an_open_quote_and_a_trailing_backslash_are_refused_by_name_and_white_space_holds_no_word() {
    assert_eq!(CommandLine::split("ed 'x"), Err(Unclosed::Quote('\'')));
    assert_eq!(CommandLine::split("ed \"x"), Err(Unclosed::Quote('"')));
    assert_eq!(CommandLine::split("ed \"x\\"), Err(Unclosed::Quote('"')));
    assert_eq!(CommandLine::split("ed x\\"), Err(Unclosed::Backslash));
    assert_eq!(CommandLine::split(" \t "), Ok(None));
    assert_eq!(CommandLine::split(""), Ok(None));
}

fn of(visual: Option<&str>, editor: Option<&str>) -> Editor {
    Editor::of(visual.map(OsString::from), editor.map(OsString::from))
}

#[test]
fn the_editor_is_visual_then_editor_and_unset_or_empty_is_no_editor_and_nothing_is_guessed() {
    let set = |variable, value: &str| {
        let line = CommandLine::split(value)
            .expect("readable")
            .expect("a word");
        Editor::Set(variable, line)
    };
    assert_eq!(
        of(Some("code --wait"), Some("nano")),
        set(Variable::Visual, "code --wait")
    );
    assert_eq!(of(None, Some("nano")), set(Variable::Editor, "nano"));
    assert_eq!(
        of(Some(""), Some("nano")),
        set(Variable::Editor, "nano"),
        "an empty VISUAL is unset"
    );
    assert_eq!(
        of(Some("  "), Some("nano")),
        set(Variable::Editor, "nano"),
        "so is one of white space"
    );
    assert_eq!(Editor::of(None, None), Editor::Unset);
    assert_eq!(
        of(Some(""), Some(" ")),
        Editor::Unset,
        "both empty: no editor, and no default"
    );
    assert_eq!(
        of(Some("ed 'x"), Some("nano")),
        Editor::Unusable(Variable::Visual, Unusable::Unclosed(Unclosed::Quote('\''))),
        "a variable that is set and cannot be read is named, not skipped for the next"
    );
}

#[cfg(unix)]
#[test]
fn a_value_that_is_not_text_is_named_as_such() {
    use std::os::unix::ffi::OsStringExt as _;
    let bytes = OsString::from_vec(vec![b'e', 0xff]);
    assert_eq!(
        Editor::of(Some(bytes), None),
        Editor::Unusable(Variable::Visual, Unusable::NotText)
    );
}

type Act = Box<dyn Fn(&Path) -> Result<Ended, NotStarted> + Send + Sync>;

struct Scripted {
    act: Act,
    saw: Mutex<Vec<PathBuf>>,
}

impl Scripted {
    fn new(act: impl Fn(&Path) -> Result<Ended, NotStarted> + Send + Sync + 'static) -> Self {
        Self {
            act: Box::new(act),
            saw: Mutex::new(Vec::new()),
        }
    }

    fn saves(content: &'static [u8]) -> Self {
        Self::new(move |file| {
            fs::write(file, content).expect("the file can be written");
            Ok(Ended::Exited(0))
        })
    }
}

impl Run for Scripted {
    async fn run(
        &self,
        _line: &CommandLine,
        file: &Path,
        _words: &mut Words,
    ) -> Result<Ended, NotStarted> {
        self.saw.lock().expect("lock").push(file.to_path_buf());
        (self.act)(file)
    }
}

fn line() -> CommandLine {
    CommandLine::split("tinyed -x")
        .expect("readable")
        .expect("a word")
}

fn session_of(run: &Scripted, given: &str) -> (Outcome, TempDir, PathBuf) {
    let dir = TempDir::new("editor");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let (_told, mut words) = silence();
    let outcome = runtime.block_on(session(
        run,
        &line(),
        dir.path().join("tmp"),
        Holder::fixed(1),
        given.to_owned(),
        &mut words,
    ));
    let file = run
        .saw
        .lock()
        .expect("lock")
        .first()
        .cloned()
        .unwrap_or_default();
    (outcome, dir, file)
}

#[test]
fn the_file_holds_the_composer_s_text_and_one_newline_and_what_the_editor_saved_comes_back_without_one()
 {
    let seen = std::sync::Arc::new(Mutex::new(String::new()));
    let into = std::sync::Arc::clone(&seen);
    let run = Scripted::new(move |file| {
        *into.lock().expect("lock") = fs::read_to_string(file).expect("readable");
        fs::write(file, "first\nsecond\n").expect("written");
        Ok(Ended::Exited(0))
    });
    let (outcome, _dir, file) = session_of(&run, "draft");
    assert_eq!(
        *seen.lock().expect("lock"),
        "draft\n",
        "the editor was given the text and one newline"
    );
    assert_eq!(
        outcome,
        Outcome::Replaced("first\nsecond".to_owned()),
        "one trailing newline is taken off, and nothing else"
    );
    assert!(
        file.extension().is_some_and(|e| e == "md"),
        "named for a prose mode: {file:?}"
    );
    assert!(!file.exists(), "the file is removed once the session ends");
}

#[test]
fn only_one_trailing_newline_is_removed_and_a_crlf_is_one_newline() {
    for (saved, wanted) in [
        (&b"text\n\n"[..], "text\n"),
        (b"text\r\n", "text"),
        (b"text", "text"),
        (b"\n\ntext\n", "\n\ntext"),
    ] {
        let (outcome, _dir, _) = session_of(&Scripted::saves_bytes(saved), "old");
        assert_eq!(outcome, Outcome::Replaced(wanted.to_owned()), "{saved:?}");
    }
}

impl Scripted {
    fn saves_bytes(content: &[u8]) -> Self {
        let content = content.to_vec();
        Self::new(move |file| {
            fs::write(file, &content).expect("the file can be written");
            Ok(Ended::Exited(0))
        })
    }
}

#[test]
fn a_file_the_editor_did_not_change_is_unchanged_whether_or_not_it_added_a_newline() {
    let (outcome, _dir, _) = session_of(&Scripted::new(|_| Ok(Ended::Exited(0))), "same text");
    assert_eq!(outcome, Outcome::Unchanged);
    let (outcome, _dir, _) = session_of(&Scripted::saves(b"same text"), "same text");
    assert_eq!(
        outcome,
        Outcome::Unchanged,
        "an editor that saves without the newline"
    );
    let (outcome, _dir, _) = session_of(&Scripted::saves(b"a\n\n"), "a\n");
    assert_eq!(
        outcome,
        Outcome::Unchanged,
        "a text that ends in a newline of its own comes back as it was"
    );
}

#[test]
fn an_empty_file_is_named_and_does_not_replace_the_text() {
    for saved in [&b""[..], b"\n", b"\r\n"] {
        let (outcome, _dir, file) = session_of(&Scripted::saves_bytes(saved), "keep me");
        assert_eq!(outcome, Outcome::Empty, "{saved:?}");
        assert!(!file.exists(), "removed");
    }
}

#[test]
fn a_file_over_the_cap_is_a_named_refusal_and_one_that_is_not_text_is_another() {
    let big = Scripted::new(|file| {
        let size = usize::try_from(MAX_BYTES + 1).expect("fits");
        fs::write(file, vec![b'a'; size]).expect("written");
        Ok(Ended::Exited(0))
    });
    let (outcome, _dir, file) = session_of(&big, "x");
    assert_eq!(
        outcome,
        Outcome::TooLarge {
            bytes: MAX_BYTES + 1
        }
    );
    assert!(!file.exists(), "removed");
    let at_cap = Scripted::new(|file| {
        let size = usize::try_from(MAX_BYTES).expect("fits");
        fs::write(file, vec![b'a'; size]).expect("written");
        Ok(Ended::Exited(0))
    });
    let (outcome, _dir, _) = session_of(&at_cap, "x");
    assert!(
        matches!(&outcome, Outcome::Replaced(text) if u64::try_from(text.len()).is_ok_and(|n| n == MAX_BYTES)),
        "a file of exactly the cap is taken whole"
    );
    let (outcome, _dir, _) = session_of(&Scripted::saves_bytes(&[b'a', 0xff, 0xfe]), "x");
    assert_eq!(outcome, Outcome::NotText);
}

#[test]
fn an_editor_that_exits_with_a_status_or_is_killed_or_is_not_found_leaves_the_text_and_is_named() {
    let (outcome, _dir, file) = session_of(
        &Scripted::new(|file| {
            fs::write(file, "saved but aborted").expect("written");
            Ok(Ended::Exited(1))
        }),
        "x",
    );
    assert_eq!(
        outcome,
        Outcome::Failed {
            program: "tinyed".to_owned(),
            status: 1
        },
        "a status other than 0 is an abort, even when the file was written"
    );
    assert!(!file.exists(), "removed");
    let (outcome, _dir, file) = session_of(&Scripted::new(|_| Ok(Ended::Signaled(9))), "x");
    assert_eq!(
        outcome,
        Outcome::Killed {
            program: "tinyed".to_owned(),
            signal: Some(9)
        }
    );
    assert!(!file.exists(), "removed");
    let (outcome, _dir, _) = session_of(&Scripted::new(|_| Ok(Ended::Unknown)), "x");
    assert_eq!(
        outcome,
        Outcome::Killed {
            program: "tinyed".to_owned(),
            signal: None
        }
    );
    let (outcome, _dir, file) = session_of(
        &Scripted::new(|_| {
            Err(NotStarted {
                program: "tinyed".to_owned(),
                error: io::Error::from(io::ErrorKind::NotFound),
            })
        }),
        "x",
    );
    assert!(
        matches!(&outcome, Outcome::NotStarted { program, missing: true, .. } if program == "tinyed"),
        "{outcome:?}"
    );
    assert!(!file.exists(), "removed");
    let (outcome, _dir, _) = session_of(
        &Scripted::new(|_| {
            Err(NotStarted {
                program: "tinyed".to_owned(),
                error: io::Error::from(io::ErrorKind::PermissionDenied),
            })
        }),
        "x",
    );
    assert!(
        matches!(outcome, Outcome::NotStarted { missing: false, .. }),
        "{outcome:?}"
    );
}

#[test]
fn a_folder_that_cannot_be_made_is_a_named_outcome_and_runs_no_editor() {
    let dir = TempDir::new("editor-blocked");
    let blocker = dir.write("tmp", "a file where the folder should be");
    let run = Scripted::saves(b"never");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let (_told, mut words) = silence();
    let outcome = runtime.block_on(session(
        &run,
        &line(),
        blocker,
        Holder::fixed(1),
        "x".to_owned(),
        &mut words,
    ));
    assert!(matches!(outcome, Outcome::File { .. }), "{outcome:?}");
    assert!(
        run.saw.lock().expect("lock").is_empty(),
        "no editor was started"
    );
}

#[cfg(unix)]
#[test]
fn the_file_is_private_and_so_is_its_folder_and_a_name_that_is_taken_is_skipped() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TempDir::new("editor-modes");
    let folder = dir.path().join("tmp");
    let first = Scratch::create(&folder, Holder::fixed(7), "a").expect("made");
    let second = Scratch::create(&folder, Holder::fixed(7), "b").expect("the next name");
    assert_ne!(
        first.path(),
        second.path(),
        "a name that exists is never reused"
    );
    let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode(first.path()), 0o600, "the file");
    assert_eq!(
        mode(&first.path().with_extension("lock")),
        0o600,
        "and the lock beside it"
    );
    assert_eq!(mode(&folder), 0o700, "the folder");
    assert_eq!(fs::read_to_string(first.path()).expect("read"), "a\n");
    let (one, two) = (first.path().to_path_buf(), second.path().to_path_buf());
    drop(first);
    drop(second);
    assert!(
        !one.exists() && !two.exists(),
        "a dropped guard removes its file: a panic, a dropped task"
    );
}

#[test]
fn a_dropped_session_removes_its_file() {
    struct Never(tokio::sync::mpsc::UnboundedSender<PathBuf>);
    impl Run for Never {
        async fn run(
            &self,
            _line: &CommandLine,
            file: &Path,
            _words: &mut Words,
        ) -> Result<Ended, NotStarted> {
            self.0.send(file.to_path_buf()).expect("the test listens");
            std::future::pending().await
        }
    }
    let dir = TempDir::new("editor-dropped");
    let folder = dir.path().join("tmp");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    #[expect(
        clippy::disallowed_methods,
        reason = "one message a test, so nothing can pile up (R20)"
    )]
    let (started, mut asked) = tokio::sync::mpsc::unbounded_channel();
    runtime.block_on(async {
        let never = Never(started);
        let command = line();
        let (_told, mut words) = silence();
        let mut waiting = std::pin::pin!(session(
            &never,
            &command,
            folder.clone(),
            Holder::fixed(3),
            "x".to_owned(),
            &mut words
        ));
        tokio::select! {
            outcome = &mut waiting => panic!("the editor never ends, but the session did: {outcome:?}"),
            file = asked.recv() => {
                let file = file.expect("the editor was started");
                assert!(file.exists(), "the file exists while the editor runs");
            }
        }
    });
    let left: Vec<_> = fs::read_dir(&folder).expect("the folder").collect();
    assert!(left.is_empty(), "the file is gone: {left:?}");
}

fn token(n: u8) -> String {
    Holder::fixed(n).token().to_string()
}

fn leave(folder: &Path, n: u8) -> Vec<PathBuf> {
    let stem = Stem::new(Holder::fixed(n), 0);
    fs::create_dir_all(folder).expect("the folder");
    stem.names()
        .into_iter()
        .map(|name| {
            let path = folder.join(name);
            fs::write(&path, "the prompt text a dead chat held").expect("a leftover");
            path
        })
        .collect()
}

#[test]
fn every_name_a_session_may_have_leads_back_to_its_stem_and_no_other_name_does() {
    for n in [0_u32, 7, 4_000_000_000] {
        let stem = Stem::new(Holder::fixed(5), n);
        let names = stem.names();
        assert_eq!(names.len(), 4, "the file, what an editor derives, the lock");
        assert_eq!(names.last(), Some(&stem.lock()), "the lock is last");
        for name in names {
            assert_eq!(Stem::of(&name), Some(stem.clone()), "{name}");
        }
    }
    let t = token(0xab);
    for foreign in [
        "notes.md".to_owned(),
        "tongs-1-0.md".to_owned(),
        format!("tongs-{t}-x.md"),
        format!("tongs-{t}-.md"),
        format!("tongs-{t}.md"),
        format!("tongs-{t}-0.txt"),
        format!("tongs-{t}-0.md.bak"),
        format!("tongs-{t}-0.md.orig"),
        format!(".tongs-{t}-0.md"),
        format!("tongs-{}-0.md", t.to_uppercase()),
        format!("tongs-{t}0-0.md"),
        ".swp".to_owned(),
        "x.lock".to_owned(),
        "~".to_owned(),
    ] {
        assert_eq!(Stem::of(&foreign), None, "{foreign} is no name of ours");
    }
}

#[test]
fn a_sweep_removes_the_files_of_a_session_nobody_holds_with_what_an_editor_made_from_the_name_and_nothing_else()
 {
    let dir = TempDir::new("editor-sweep");
    let folder = dir.path().join("tmp");
    let dead = leave(&folder, 1);
    let t = token(1);
    let keep: Vec<PathBuf> = [
        "notes.md".to_owned(),
        format!("tongs-{t}-0.md.orig"),
        format!(".tongs-{t}-0.md.swo"),
        "tongs-x-0.md".to_owned(),
    ]
    .into_iter()
    .map(|name| dir.write(&format!("tmp/{name}"), "someone's"))
    .collect();
    sweep(&folder);
    for path in &dead {
        assert!(!path.exists(), "{path:?} was a dead chat's and is removed");
    }
    for path in &keep {
        assert!(path.exists(), "{path:?} is not one of ours and stays");
    }
}

#[test]
fn a_session_whose_lock_is_held_is_left_alone_and_one_whose_lock_is_gone_is_removed() {
    let dir = TempDir::new("editor-sweep-live");
    let folder = dir.path().join("tmp");
    let live = Scratch::create(&folder, Holder::fixed(2), "mine").expect("made");
    let swap = live.path().with_file_name(format!(
        ".{}.swp",
        live.path().file_name().expect("a name").to_string_lossy()
    ));
    fs::write(&swap, "vim's swap").expect("a swap");
    let dead = leave(&folder, 3);
    sweep(&folder);
    assert!(
        live.path().exists() && swap.exists(),
        "a live session's files are not swept"
    );
    assert!(
        dead.iter().all(|path| !path.exists()),
        "and a dead one's are"
    );
    let lock = live.path().with_extension("lock");
    assert!(lock.exists(), "the live lock stays");
    let text = live.path().to_path_buf();
    drop(live);
    assert!(
        !text.exists() && !swap.exists() && !lock.exists(),
        "a session that ends removes its file, what the editor made from its name, and its lock"
    );
    assert!(
        fs::read_dir(&folder).expect("the folder").next().is_none(),
        "nothing is left in the folder"
    );
}

#[test]
fn files_without_a_lock_file_cannot_belong_to_a_live_session_and_are_swept() {
    let dir = TempDir::new("editor-sweep-nolock");
    let folder = dir.path().join("tmp");
    let files = leave(&folder, 4);
    let lock = files.last().expect("the lock").clone();
    fs::remove_file(&lock).expect("the lock is gone");
    sweep(&folder);
    assert!(
        files.iter().all(|path| !path.exists()),
        "a session makes its lock first and removes it last: files with none are a dead one's"
    );
}

#[test]
fn an_editor_that_saves_by_renaming_a_new_file_over_the_old_does_not_make_a_live_session_look_dead()
{
    let dir = TempDir::new("editor-sweep-rename");
    let folder = dir.path().join("tmp");
    let live = Scratch::create(&folder, Holder::fixed(6), "draft").expect("made");
    let replacement = folder.join("saved-by-the-editor");
    fs::write(&replacement, "new text\n").expect("written");
    fs::rename(&replacement, live.path()).expect("renamed over");
    sweep(&folder);
    assert_eq!(
        fs::read_to_string(live.path()).expect("the file is still there"),
        "new text\n",
        "the sweep of another chat's start finds the lock held and leaves the editor's file"
    );
}

#[cfg(unix)]
#[test]
fn the_lock_is_let_go_when_its_guard_ends_even_while_a_child_holds_a_copy_of_the_open_file() {
    let dir = TempDir::new("editor-lock-name");
    let path = dir.path().join("x.lock");
    let lock = Lock::take(path.clone())
        .expect("made")
        .expect("the name is free");
    let copy = lock.file.try_clone().expect("a copy of the open file");
    let probe = File::open(&path).expect("another open of the lock");
    assert!(
        matches!(probe.try_lock(), Err(TryLockError::WouldBlock)),
        "the lock is held while the guard lives"
    );
    drop(lock);
    assert!(!path.exists(), "the file went with the guard");
    assert!(
        probe.try_lock().is_ok(),
        "the lock went with the guard, not with the last copy of the file"
    );
    drop(copy);
}

#[cfg(unix)]
#[test]
fn a_lock_whose_name_no_longer_leads_to_its_file_is_not_the_session_s() {
    let dir = TempDir::new("editor-lock-identity");
    let path = dir.path().join("x.lock");
    let file = open_new(&path).expect("made");
    assert!(names_it(&file, &path).expect("read"), "the file it names");
    fs::remove_file(&path).expect("removed by a sweep");
    assert!(
        !names_it(&file, &path).expect("read"),
        "the name leads nowhere: a sweep took the file before it was locked"
    );
    fs::write(&path, "another file").expect("a new file under the name");
    assert!(!names_it(&file, &path).expect("read"), "or to another file");
}

#[test]
fn a_lock_a_sweep_holds_is_not_taken_and_the_next_name_is_tried() {
    let dir = TempDir::new("editor-lock-swept");
    let folder = dir.path().join("tmp");
    fs::create_dir_all(&folder).expect("the folder");
    let first = folder.join(Stem::new(Holder::fixed(9), 0).lock());
    let sweeper = open_new(&first).expect("made");
    sweeper.try_lock().expect("the sweep holds it");
    let made = Scratch::create(&folder, Holder::fixed(9), "x").expect("made under the next name");
    assert!(
        made.path()
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with("-1.md")),
        "the first name is taken: {:?}",
        made.path()
    );
}

#[test]
fn only_the_signals_that_end_a_chat_are_passed_on_to_the_editor() {
    assert_eq!(Passed::of(Exit::Terminated), Some(Passed::Terminate));
    assert_eq!(Passed::of(Exit::HungUp), Some(Passed::HangUp));
    assert_eq!(Passed::of(Exit::Quit), Some(Passed::Quit));
    assert_eq!(
        Passed::of(Exit::Interrupted),
        None,
        "an interrupt is the editor's: the terminal sent it to the editor itself"
    );
    assert_eq!(Passed::of(Exit::Ok), None, "and a quit is no signal");
}

#[cfg(unix)]
#[test]
fn the_lock_file_is_closed_on_exec_so_an_editor_never_holds_the_session_s_lock() {
    use rustix::io::{FdFlags, fcntl_getfd};
    let dir = TempDir::new("editor-cloexec");
    let lock = Lock::take(dir.path().join("x.lock"))
        .expect("made")
        .expect("the name is free");
    let flags = fcntl_getfd(&lock.file).expect("the descriptor's flags");
    assert!(
        flags.contains(FdFlags::CLOEXEC),
        "a child that execs does not keep the descriptor, and with it the lock: {flags:?}"
    );
}

fn kept_of(edited: Edited) -> (String, String) {
    let Edited::Kept { reason, next_step } = edited else {
        panic!("not kept: {edited:?}");
    };
    (reason, next_step)
}

#[test]
fn a_key_that_opens_no_editor_says_so_in_words_with_the_name_last_where_tongs_memory_keeps_the_name_first()
 {
    let (reason, next_step) = kept_of(Editor::Unset.line().expect_err("no editor"));
    assert_eq!(
        reason,
        "no editor to open: neither VISUAL nor EDITOR is set (no_editor)"
    );
    assert_eq!(
        next_step,
        "set one to your editor's command (EDITOR=nano, or VISUAL='code --wait') and start tongs again"
    );
    let unusable = Editor::Unusable(Variable::Visual, Unusable::Unclosed(Unclosed::Quote('\'')));
    let (reason, _) = kept_of(unusable.line().expect_err("an unreadable value"));
    assert!(
        reason.starts_with("VISUAL cannot be read as a command: ")
            && reason.ends_with(" (editor_unusable)"),
        "{reason}"
    );
    let Refusal { reason, .. } = Editor::Unset.command().expect_err("no editor");
    assert_eq!(
        reason, "no_editor: neither VISUAL nor EDITOR is set",
        "`tongs memory --edit` prints the same refusal with its name first: machines read it there"
    );
}

#[test]
fn what_an_editor_left_behind_is_said_in_words_with_the_name_last() {
    let said = |outcome: Outcome| kept_of(outcome.edited()).0;
    assert_eq!(
        said(Outcome::Empty),
        "the file the editor saved is empty (edit_empty)"
    );
    assert_eq!(
        said(Outcome::TooLarge { bytes: 9 }),
        format!("the file the editor saved is over {MAX_BYTES} bytes (edit_too_large)")
    );
    assert_eq!(
        said(Outcome::NotText),
        "the file the editor saved is not UTF-8 text (edit_not_text)"
    );
    assert_eq!(
        said(Outcome::Failed {
            program: "ed".to_owned(),
            status: 1
        }),
        "ed ended with status 1 (editor_failed)"
    );
    assert_eq!(
        said(Outcome::Killed {
            program: "ed".to_owned(),
            signal: Some(9)
        }),
        "ed was ended by signal 9 (editor_killed)"
    );
    assert_eq!(
        said(Outcome::Killed {
            program: "ed".to_owned(),
            signal: None
        }),
        "ed ended and the system did not say how (editor_killed)"
    );
    assert_eq!(
        said(Outcome::NotStarted {
            program: "ed".to_owned(),
            reason: "no such file".to_owned(),
            missing: true
        }),
        "ed could not be started: no such file (editor_not_started)"
    );
    assert_eq!(
        said(Outcome::File {
            what: "writing the file",
            reason: "denied".to_owned()
        }),
        "writing the file failed: denied (edit_file)"
    );
    assert_eq!(
        said(Outcome::Unavailable {
            reason: "a move is out".to_owned()
        }),
        "the editor did not open: a move is out (edit_unavailable)"
    );
}
