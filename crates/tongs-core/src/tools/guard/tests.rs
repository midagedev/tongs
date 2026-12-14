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
fn repository_hooks_files_and_folders_are_protected_from_write_and_move() {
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

    let dot_tongs = work.resolve_for_write(".tongs").expect("resolve .tongs");
    let dst = work.resolve_for_write("moved").expect("resolve moved");
    assert_eq!(
        protected.guard(&Effect::Move {
            from: dot_tongs,
            to: dst,
        }),
        Some(Guard::Hooks),
        "moving .tongs directory must be protected by Guard::Hooks"
    );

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

    // Directory move bypass checks:
    // 1. Moving `tests` itself must be blocked by `tests/**`.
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

    // 2. Moving `src` must also be blocked when a wildcard-prefixed glob (`**/*_test.rs`) can match inside it.
    let src_dir = work.resolve("src").expect("resolve src dir");
    let src_bak = work.resolve_for_write("src_bak").expect("resolve src_bak");
    assert_eq!(
        protected.guard(&Effect::Move {
            from: src_dir.clone(),
            to: src_bak.clone(),
        }),
        Some(Guard::Frozen),
        "moving a directory that can contain **/*_test.rs matches is caught as Frozen (R41)"
    );

    // 3. Moving an unrelated directory (`src`) or a subdirectory inside a carved-out `!tests/scratch/**` subtree is
    //    allowed when no subsequent frozen glob can match inside it, while moving `tests/scratch` itself out of `tests/`
    //    remains guarded unless `!tests/scratch` is also carved out.
    std::fs::create_dir_all(base.join("tests/scratch/sub")).expect("mkdir tests/scratch/sub");
    let scoped = Protected::new(&work, None, None)
        .expect("protected")
        .with_frozen_globs(["tests/**", "!tests/scratch/**"])
        .expect("valid frozen globs");
    assert_eq!(
        scoped.guard(&Effect::Move {
            from: src_dir,
            to: src_bak,
        }),
        None,
        "moving an unrelated directory is not blocked by tests/**"
    );
    let sub_dir = work
        .resolve("tests/scratch/sub")
        .expect("resolve scratch/sub");
    let sub_bak = work
        .resolve_for_write("tests/scratch/sub_bak")
        .expect("resolve scratch/sub_bak");
    assert_eq!(
        scoped.guard(&Effect::Move {
            from: sub_dir,
            to: sub_bak,
        }),
        None,
        "moving a directory inside a carved-out !tests/scratch/** subtree is allowed"
    );
    let scratch_dir = work.resolve("tests/scratch").expect("resolve scratch dir");
    let scratch_bak = work
        .resolve_for_write("scratch_bak")
        .expect("resolve scratch_bak");
    assert_eq!(
        scoped.guard(&Effect::Move {
            from: scratch_dir.clone(),
            to: scratch_bak.clone(),
        }),
        Some(Guard::Frozen),
        "moving tests/scratch itself out of frozen tests/** stays guarded until !tests/scratch is also excluded"
    );
    let scoped_with_dir = Protected::new(&work, None, None)
        .expect("protected")
        .with_frozen_globs(["tests/**", "!tests/scratch", "!tests/scratch/**"])
        .expect("valid frozen globs");
    assert_eq!(
        scoped_with_dir.guard(&Effect::Move {
            from: scratch_dir,
            to: scratch_bak,
        }),
        None,
        "carving out both !tests/scratch and !tests/scratch/** permits moving tests/scratch itself"
    );

    // Invalid frozen globs fail closed with matchable FrozenGlobError variants (R3).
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
    // Even if a frozen glob tries to carve out `.tongs/**`, repository hooks stay protected alongside frozen globs.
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

    let dot_tongs = work.resolve_for_write(".tongs").expect("resolve .tongs");
    let moved = work.resolve_for_write("moved").expect("resolve moved");
    assert_eq!(
        protected.guard(&Effect::Move {
            from: dot_tongs,
            to: moved,
        }),
        Some(Guard::Hooks),
        "moving .tongs stays protected alongside frozen globs"
    );

    let normal = work
        .resolve_for_write("src/lib.rs")
        .expect("resolve src/lib.rs");
    assert_eq!(protected.guard(&Effect::Write(normal)), None);
    drop(std::fs::remove_dir_all(&base));
}
