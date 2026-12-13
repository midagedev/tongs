use super::*;

#[test]
fn the_words_a_card_says_are_these_texts() {
    assert_eq!(
        Guard::Git.words(),
        "protected: .git",
        "git guard wording matches card"
    );
    assert_eq!(
        Guard::Config.words(),
        "protected: tongs config",
        "config guard wording matches card"
    );
    assert_eq!(
        Guard::State.words(),
        "protected: tongs state",
        "state guard wording matches card"
    );
    assert_eq!(
        Guard::Frozen.words(),
        "protected: frozen path",
        "frozen guard wording matches card"
    );
}

#[test]
fn a_chat_with_nothing_placed_protects_git_only() {
    let none = Protected::git_only();
    assert_eq!(none, Protected::default(), "the default is the same value");
    assert_eq!(none.config, None, "no config file is placed");
    assert_eq!(none.state, None, "no state directory is placed");
    assert!(
        none.git.is_empty(),
        "no `.git` link or file is read for a target"
    );
    assert!(!none.has_frozen(), "no frozen globs by default");
}

#[test]
fn frozen_globs_guard_writes_directory_moves_and_support_negation() {
    let base = std::env::temp_dir().join(format!("tongs-frozen-guard-{}", std::process::id()));
    if base.exists() {
        std::fs::remove_dir_all(&base).expect("clean stale temp dir");
    }
    std::fs::create_dir_all(base.join("tests/golden")).expect("mkdir tests/golden");
    std::fs::create_dir_all(base.join("tests/scratch")).expect("mkdir tests/scratch");
    std::fs::create_dir_all(base.join("src")).expect("mkdir src");

    let work = WorkFolder::new([base.as_path()]).expect("work folder");
    let protected = Protected::new(&work, None, None)
        .expect("protected")
        .with_frozen_globs(["tests/**", "!tests/scratch/**", "**/*_test.rs"])
        .expect("valid frozen globs");
    assert!(protected.has_frozen(), "frozen globs are active");

    let golden = work
        .resolve_for_write("tests/golden/case.json")
        .expect("resolve golden");
    assert_eq!(
        protected.guard(&Effect::Write(golden)),
        Some(Guard::Frozen),
        "write under tests/** is guarded as Frozen"
    );

    let scratch = work
        .resolve_for_write("tests/scratch/tmp.txt")
        .expect("resolve scratch");
    assert_eq!(
        protected.guard(&Effect::Write(scratch)),
        None,
        "negated !tests/scratch/** carves out a writable sub-path"
    );

    let unit_test = work
        .resolve_for_write("src/foo_test.rs")
        .expect("resolve foo_test.rs");
    assert_eq!(
        protected.guard(&Effect::Write(unit_test)),
        Some(Guard::Frozen),
        "recursive wildcard **/*_test.rs guards matching files anywhere in work folder"
    );

    let source = work
        .resolve_for_write("src/lib.rs")
        .expect("resolve lib.rs");
    assert_eq!(
        protected.guard(&Effect::Write(source)),
        None,
        "regular source file outside frozen globs is untouched"
    );

    // Directory move bypass check: moving `tests` itself must be blocked by `tests/**`.
    let tests_dir = work.resolve("tests").expect("resolve tests dir");
    let tests_bak = work
        .resolve_for_write("tests_bak")
        .expect("resolve tests_bak");
    assert_eq!(
        protected.guard(&Effect::Move {
            from: tests_dir,
            to: tests_bak,
        }),
        Some(Guard::Frozen),
        "moving the parent directory of a frozen tree is caught as Frozen"
    );

    // Invalid frozen glob fails closed by name.
    let bad = Protected::git_only().with_frozen_globs([""]);
    assert!(
        bad.is_err(),
        "empty frozen glob pattern is refused with FrozenGlobError"
    );

    std::fs::remove_dir_all(&base).expect("clean temp dir");
}
