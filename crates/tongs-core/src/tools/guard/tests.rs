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
    assert_eq!(
        Guard::Hooks.words(),
        "protected: repository hooks",
        "hooks guard wording matches card"
    );
}

#[test]
fn repository_hooks_files_and_folders_are_protected_from_write() {
    let base = std::env::temp_dir().join(format!("tongs-hooks-guard-{}", std::process::id()));
    if base.exists() {
        std::fs::remove_dir_all(&base).expect("clean stale temp dir");
    }
    std::fs::create_dir_all(base.join(".tongs")).expect("mkdir .tongs");
    std::fs::create_dir_all(base.join(".claude")).expect("mkdir .claude");
    std::fs::create_dir_all(base.join(".agents")).expect("mkdir .agents");
    std::fs::create_dir_all(base.join("src")).expect("mkdir src");

    let work = WorkFolder::new([base.as_path()]).expect("work folder");
    let protected = Protected::new(&work, None, None).expect("protected");

    for rel in [
        ".tongs/hooks.json",
        ".tongs/hooks",
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".claude/hooks.json",
        ".agents/hooks.json",
    ] {
        let target = work.resolve_for_write(rel).expect("resolve hooks path");
        assert_eq!(
            protected.guard(&Effect::Write(target)),
            Some(Guard::Hooks),
            "writing {rel} must be protected by Guard::Hooks"
        );
    }

    let normal = work
        .resolve_for_write("src/lib.rs")
        .expect("resolve src/lib.rs");
    assert_eq!(protected.guard(&Effect::Write(normal)), None);
    drop(std::fs::remove_dir_all(&base));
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
fn frozen_globs_guard_writes_and_support_negation() {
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

    assert!(
        matches!(
            Protected::git_only().with_frozen_globs([""]),
            Err(FrozenGlobError::Empty { .. })
        ),
        "empty frozen glob pattern is refused with FrozenGlobError::Empty"
    );
    assert!(
        matches!(
            Protected::git_only().with_frozen_globs(["tests/[abc"]),
            Err(FrozenGlobError::UnclosedClass { .. })
        ),
        "unclosed character class is refused with FrozenGlobError::UnclosedClass"
    );

    std::fs::remove_dir_all(&base).expect("clean temp dir");
}

#[test]
fn frozen_globs_and_repository_hooks_both_apply() {
    let base = std::env::temp_dir().join(format!("tongs-frozen-and-hooks-{}", std::process::id()));
    if base.exists() {
        std::fs::remove_dir_all(&base).expect("clean stale temp dir");
    }
    std::fs::create_dir_all(base.join("tests")).expect("mkdir tests");
    std::fs::create_dir_all(base.join(".tongs")).expect("mkdir .tongs");
    std::fs::create_dir_all(base.join(".claude")).expect("mkdir .claude");
    std::fs::create_dir_all(base.join("src")).expect("mkdir src");

    let work = WorkFolder::new([base.as_path()]).expect("work folder");
    let protected = Protected::new(&work, None, None)
        .expect("protected")
        .with_frozen_globs(["tests/**", "!.tongs/**"])
        .expect("valid frozen globs");

    let frozen_file = work
        .resolve_for_write("tests/spec.rs")
        .expect("resolve tests/spec.rs");
    assert_eq!(
        protected.guard(&Effect::Write(frozen_file)),
        Some(Guard::Frozen),
        "frozen glob still guards tests/spec.rs"
    );

    for rel in [".tongs/hooks.json", ".claude/settings.json"] {
        let hook_file = work.resolve_for_write(rel).expect("resolve hooks file");
        assert_eq!(
            protected.guard(&Effect::Write(hook_file)),
            Some(Guard::Hooks),
            "repository hook file {rel} stays protected alongside frozen globs"
        );
    }

    let normal = work
        .resolve_for_write("src/lib.rs")
        .expect("resolve src/lib.rs");
    assert_eq!(protected.guard(&Effect::Write(normal)), None);
    drop(std::fs::remove_dir_all(&base));
}
