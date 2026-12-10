use std::ffi::OsString;
use std::fs;
use std::sync::Mutex;

use super::*;
use crate::app::tests::dir::TempDir;

fn words(value: &str) -> Vec<String> {
    let line = CommandLine::split(value)
        .expect("the value can be read")
        .expect("it holds a word");
    let mut all = vec![line.program().to_owned()];
    all.extend(line.arguments().iter().cloned());
    all
}

// The one rule of the split, named case by case: POSIX-like words and no shell.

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

/// The editor the two variables name.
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

/// What a scripted editor does to its file and how it ends.
type Act = Box<dyn Fn(&Path) -> Result<Ended, NotStarted> + Send + Sync>;

/// An editor that does what the test says to the file and ends as the test says.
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

    /// An editor that writes `content` to the file and exits 0.
    fn saves(content: &'static [u8]) -> Self {
        Self::new(move |file| {
            fs::write(file, content).expect("the file can be written");
            Ok(Ended::Exited(0))
        })
    }
}

impl Run for Scripted {
    async fn run(&self, _line: &CommandLine, file: &Path) -> Result<Ended, NotStarted> {
        self.saw.lock().expect("lock").push(file.to_path_buf());
        (self.act)(file)
    }
}

fn line() -> CommandLine {
    CommandLine::split("tinyed -x")
        .expect("readable")
        .expect("a word")
}

/// Runs one session on `given` in a fresh folder; returns the outcome, the folder (to look in) and the file's path.
fn session_of(run: &Scripted, given: &str) -> (Outcome, TempDir, PathBuf) {
    let dir = TempDir::new("editor");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let outcome = runtime.block_on(session(
        run,
        &line(),
        dir.path().join("tmp"),
        "tongs-1".to_owned(),
        given.to_owned(),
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
    let outcome = runtime.block_on(session(
        &run,
        &line(),
        blocker,
        "tongs-1".to_owned(),
        "x".to_owned(),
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
    let first = Scratch::create(&folder, "tongs-7", "a").expect("made");
    let second = Scratch::create(&folder, "tongs-7", "b").expect("the next name");
    assert_ne!(
        first.path(),
        second.path(),
        "a name that exists is never reused"
    );
    let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode(first.path()), 0o600, "the file");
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
    // The editor never ends: the future is dropped while it waits, as a quit that kills the task does.
    struct Never(tokio::sync::mpsc::UnboundedSender<PathBuf>);
    impl Run for Never {
        async fn run(&self, _line: &CommandLine, file: &Path) -> Result<Ended, NotStarted> {
            self.0.send(file.to_path_buf()).expect("the test listens");
            std::future::pending().await
        }
    }
    let dir = TempDir::new("editor-dropped");
    let folder = dir.path().join("tmp");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let (started, mut asked) = tokio::sync::mpsc::unbounded_channel();
    runtime.block_on(async {
        let never = Never(started);
        let command = line();
        let mut waiting = std::pin::pin!(session(
            &never,
            &command,
            folder.clone(),
            "tongs-3".to_owned(),
            "x".to_owned()
        ));
        tokio::select! {
            outcome = &mut waiting => panic!("the editor never ends, but the session did: {outcome:?}"),
            file = asked.recv() => {
                let file = file.expect("the editor was started");
                assert!(file.exists(), "the file exists while the editor runs");
            }
        }
    });
    // The future was dropped at the end of the block, the editor not ended.
    let left: Vec<_> = fs::read_dir(&folder).expect("the folder").collect();
    assert!(left.is_empty(), "the file is gone: {left:?}");
}
