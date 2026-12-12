use tongs_core::digest::PrefixDigest;
use tongs_core::wire::WireVersion;

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::app::project::{Name, Presence, Project};
use crate::args::ProjectFile;

/// The digest a pin below holds: the prefix chain's root over the text's bytes as the header (a SHA-256 with the chain's
/// domain tag), so a byte moved anywhere in a text moves it.
fn digest(text: &str) -> String {
    PrefixDigest::root(WireVersion::V1, text.as_bytes()).to_string()
}

// PIN(2026-12-12): the built-in texts are written once. A deliberate edit changes these four
// numbers in the same commit, with a new dated line here and the reason; an edit by accident fails here.
// RE-PIN(2026-12-12): core.md gained one line under "# Finishing" ("If one part is
// blocked, finish the parts that are not, then say what blocked it."; source: the corpus synthesis, tongsprompt
// SYNTHESIS.md §7). Derivation: 2292 + 83 = 2375 bytes (`wc -c` of the file as written), under the 2,600
// ceiling. FAIL-first: the old pins read `left: 2375 right: 2292` and then, with the length moved, the digest
// `left: "b942a0ca…" right: "066a50fa…"` against the new text; no_tools.md is unchanged (728, same digest).
// RE-PIN(2026-12-12): "# Checking your work" and "# Finishing" rewritten for the checks tongs runs itself (the page
// check before a turn ends, the syntax check after a write): a check counts only when it ran the real thing, a
// stand-in or a syntax check never reports "no errors", what cannot run is said not checked; line 10 names the marker
// of tongs's own notes ("Context from tongs"), the one the stop check's notes begin with. Derivation: 2375 + 219 = 2594
// bytes (`wc -c` of the file as written), under the 2,600 ceiling. FAIL-first: against a first cut the old pins read
// `left: 2615 right: 2375` and the ceiling `core.md is 2615 bytes; the ceiling is 2600`; the text was cut to fit, and
// the digest then read `left: "0b7affd8…"` against a digest worked out by hand, not by `digest`.
// RE-PIN(2026-12-13): two additions the maintainer asked for, after the night's runs. Under "# How to work", that
// thinking may be cut off without warning (the default thinking budget stays 4,096 tokens), so the shared names come
// before acting. For the `note: check` block that `write` and `edit` now add: line 10 names it with "Context from
// tongs" as tongs's own report, and under "# Checking your work" its place is fixed first, `passed` is a parser's
// verdict and not a run, and `same findings remain since N edits` is a defect the last edits missed. Derivation: 2594 +
// 34 + 165 + 194 = 2987 bytes (`wc -c` of the file as written). FAIL-first: against a draft of 2,974 bytes the old pins
// read `left: 2974 right: 2594` and the ceiling `core.md is 2974 bytes; the ceiling is 2600`. The digest was worked out
// as `PrefixDigest::root` does it (SHA-256 of `tongs-wire`, version 1 as 4 bytes, the text), the same sum reproducing
// the two pins before it, and this test then passed on it.
#[test]
fn the_built_in_texts_are_the_ones_pinned_by_length_and_digest() {
    assert_eq!(CORE.len(), 2987, "core.md's bytes");
    assert_eq!(
        digest(CORE),
        "b5354c2b0c152d8e316be05fb6881ac5735402b59b05fbee786ad26795634834",
        "core.md's digest"
    );
    assert_eq!(NO_TOOLS.len(), 728, "no_tools.md's bytes");
    assert_eq!(
        digest(NO_TOOLS),
        "cf81bc1a2d36f0cce5a649670665c8a7071fced22e3db176987ccf314339196a",
        "no_tools.md's digest"
    );
}

#[test]
fn the_default_text_for_sessions_with_tools_stays_under_its_ceiling() {
    // PIN(2026-12-12): design value. The text is in the header of every request of every session,
    // read once per session and kept warm in the prefix; 2,600 bytes is about 650 tokens at 4 bytes a token [u].
    // RE-PIN(2026-12-13): 3,000 bytes, about 750 tokens [d: 4 bytes a token], approved by the maintainer for the two
    // measured additions of the same day's re-pin above (2,987 bytes); no older line was cut to make room for them.
    const CORE_CEILING: usize = 3_000;
    assert!(
        CORE.len() < CORE_CEILING,
        "core.md is {} bytes; the ceiling is {CORE_CEILING}, and every session carries it in its prefix",
        CORE.len()
    );
}

#[test]
fn the_built_in_texts_end_in_a_newline_and_hold_no_carriage_return() {
    for (name, text) in [("core.md", CORE), ("no_tools.md", NO_TOOLS)] {
        assert!(
            text.ends_with('\n'),
            "{name} ends with the newline the join trims"
        );
        assert!(!text.contains('\r'), "{name} has no carriage return");
    }
}

/// A scratch folder of its own, so tests that run side by side never share one.
fn folder(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tongs-system-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The project file of a folder whose `AGENTS.md` holds `text`, as a new session reads it.
fn found(text: &str) -> Project {
    let dir = folder("project");
    std::fs::write(dir.join("AGENTS.md"), text).unwrap();
    Project::read(ProjectFile::Read, &dir).unwrap()
}

/// The project file of a folder whose only project file is a `CLAUDE.md` holding `text`.
fn found_claude(text: &str) -> Project {
    let dir = folder("claude");
    std::fs::write(dir.join("CLAUDE.md"), text).unwrap();
    Project::read(ProjectFile::Read, &dir).unwrap()
}

/// A project file that is not there.
fn absent() -> Project {
    let dir = folder("absent");
    let project = Project::read(ProjectFile::Read, &dir).unwrap();
    assert!(matches!(project, Project::Looked(Presence::Absent { .. })));
    project
}

fn parts(source: &Source, project: Project) -> Parts {
    Parts::new(Base::read(source).unwrap(), project)
}

#[test]
fn the_default_text_is_core_with_tools_and_no_tools_text_without_either_trimmed_of_its_newline() {
    let parts = parts(&Source::Default, Project::Skipped);
    assert_eq!(
        parts.text(Listing::Tools).as_deref(),
        Some(CORE.trim_end_matches('\n')),
        "a session with a tool gets core.md"
    );
    assert_eq!(
        parts.text(Listing::NoTools).as_deref(),
        Some(NO_TOOLS.trim_end_matches('\n')),
        "a session with none gets no_tools.md"
    );
    assert_ne!(parts.text(Listing::Tools), parts.text(Listing::NoTools));
}

#[test]
fn a_session_has_a_tool_when_it_lists_one_name() {
    assert_eq!(Listing::of(&[]), Listing::NoTools);
    assert_eq!(Listing::of(&["read".to_owned()]), Listing::Tools);
}

// PIN(2026-12-12): design value [d]: core.md and the outbox paragraph are one prefix, and it stays under 3,000 bytes.
// RE-PIN(2026-12-13): 3,400 bytes, the core ceiling (3,000 since the same day's re-pin) and the 400 bytes the two
// ceilings were apart before it, left for the blank line and outbox.md. FAIL-first: with core.md at 2,974 (a draft of
// the same lines) the old value read `core.md and outbox.md are 3299 bytes; the ceiling is 3000` (2,974 + 1 + 324).
const TELLING_CEILING: usize = 3_400;

// PIN(2026-12-12): outbox.md is the one paragraph a session with an outbox carries after core.md; written once, in the same
// way as the two texts above. 324 bytes (`wc -c`), which with the 2,987 of core.md and the blank line is under the 3,400
// ceiling above.
#[test]
fn the_outbox_text_is_the_one_pinned_by_length_and_digest_and_only_a_telling_session_carries_it() {
    assert_eq!(OUTBOX.len(), 324, "outbox.md's bytes");
    assert_eq!(
        digest(OUTBOX),
        "1e8403ea28d1d3c424fd0fa4d9312aa96e2ec0cfed54c2f1b74e88c3697b3471",
        "outbox.md's digest"
    );
    assert!(OUTBOX.ends_with('\n') && !OUTBOX.contains('\r'));
    assert!(
        CORE_TELLING.len() < TELLING_CEILING,
        "core.md and outbox.md are {} bytes; the ceiling is {TELLING_CEILING}",
        CORE_TELLING.len()
    );
    let parts = parts(&Source::Default, Project::Skipped);
    assert_eq!(
        parts.text(Listing::Telling),
        Some(format!(
            "{}\n\n{}",
            CORE.trim_end_matches('\n'),
            OUTBOX.trim_end_matches('\n')
        )),
        "a session with an outbox gets core.md, a blank line and the paragraph"
    );
    assert_eq!(
        parts.text(Listing::Tools).as_deref(),
        Some(CORE.trim_end_matches('\n')),
        "a session without one gets core.md alone, byte for byte as before"
    );
}

#[test]
fn a_session_that_lists_tell_is_a_telling_session_and_one_that_does_not_is_not() {
    let names = |list: &[&str]| {
        list.iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(Listing::of(&names(&["read", "tell"])), Listing::Telling);
    assert_eq!(Listing::of(&names(&["tell"])), Listing::Telling);
    assert_eq!(
        Listing::of(&names(&["read", "mcp__tell__x"])),
        Listing::Tools
    );
}

#[test]
fn the_project_file_follows_the_default_text_after_the_heading_exactly_as_written() {
    let text = parts(&Source::Default, found("Use tabs.\n")).text(Listing::Tools);
    assert_eq!(
        text,
        Some(format!(
            "{}\n\n# Project instructions (from AGENTS.md)\n\nUse tabs.\n",
            CORE.trim_end_matches('\n')
        )),
        "the chosen text, a blank line, the heading, a blank line, the file as it is (its own newline kept)"
    );
}

#[test]
fn the_agents_md_heading_is_the_bytes_every_session_with_one_has_had() {
    // The bytes of a request must not move for a session whose folder holds an AGENTS.md: the heading is pinned as the
    // literal it has always been, and the text is the chosen text, the heading and the file, as before CLAUDE.md was read.
    assert_eq!(
        project_join(Name::Agents),
        "\n\n# Project instructions (from AGENTS.md)\n\n"
    );
    assert_eq!(project_join(Name::Agents), PROJECT_JOIN);
    assert_eq!(
        parts(&Source::Default, found("Use tabs.\n")).text(Listing::Tools),
        Some(format!(
            "{}\n\n# Project instructions (from AGENTS.md)\n\nUse tabs.\n",
            CORE.trim_end_matches('\n')
        ))
    );
}

#[test]
fn a_claude_md_follows_the_chosen_text_under_a_heading_that_names_it() {
    assert_eq!(
        project_join(Name::Claude),
        "\n\n# Project instructions (from CLAUDE.md)\n\n"
    );
    let parts = parts(&Source::Default, found_claude("Use spaces.\n"));
    assert_eq!(
        parts.text(Listing::Tools),
        Some(format!(
            "{}\n\n# Project instructions (from CLAUDE.md)\n\nUse spaces.\n",
            CORE.trim_end_matches('\n')
        )),
        "the chosen text, a blank line, a heading that says CLAUDE.md, a blank line, the file as it is"
    );
    let pieces = parts.pieces(Listing::Tools);
    let froms: Vec<&str> = pieces.iter().map(|piece| piece.from.as_str()).collect();
    assert!(
        froms
            .last()
            .is_some_and(|from| from.starts_with("project file ") && from.ends_with("CLAUDE.md")),
        "`tongs config --system` names the file that was read: {froms:?}"
    );
    assert_eq!(
        pieces.iter().map(|piece| piece.bytes).collect::<Vec<_>>()[1..],
        [project_join(Name::Claude).len(), "Use spaces.\n".len()],
        "the heading's length is the CLAUDE.md heading's"
    );
    // With `system` set to none the file alone is the text, under no heading: the same for either name.
    assert_eq!(
        Parts::new(Base::Nothing, found_claude("Use spaces.\n")).text(Listing::Tools),
        Some("Use spaces.\n".to_owned())
    );
}

#[test]
fn a_blank_project_file_and_a_missing_one_add_no_heading() {
    for project in [found("  \n\n"), absent(), Project::Skipped] {
        assert_eq!(
            parts(&Source::Default, project)
                .text(Listing::Tools)
                .as_deref(),
            Some(CORE.trim_end_matches('\n')),
            "the default text alone"
        );
    }
}

#[test]
fn none_is_the_project_file_alone_as_before_the_default_text_and_nothing_without_one() {
    assert_eq!(
        parts(&Source::None, found("Use tabs.\n"))
            .text(Listing::Tools)
            .as_deref(),
        Some("Use tabs.\n"),
        "no heading, no default text: the file as it is"
    );
    assert_eq!(
        parts(&Source::None, Project::Skipped).text(Listing::Tools),
        None,
        "nothing at all: the session has no system message"
    );
}

#[test]
fn a_file_replaces_the_default_text_and_the_project_file_follows_it() {
    let dir = folder("file");
    let path = dir.join("mine.md");
    std::fs::write(&path, "Be a pirate.\n\n").unwrap();
    let source = Source::File(path);
    assert_eq!(
        parts(&source, Project::Skipped)
            .text(Listing::Tools)
            .as_deref(),
        Some("Be a pirate."),
        "the file's text, its trailing newlines cut, whether the session has tools or not"
    );
    assert_eq!(
        parts(&source, found("Use tabs."))
            .text(Listing::NoTools)
            .as_deref(),
        Some("Be a pirate.\n\n# Project instructions (from AGENTS.md)\n\nUse tabs."),
        "the same join"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_blank_replacement_file_is_no_text_of_its_own() {
    let dir = folder("blank");
    let path = dir.join("blank.md");
    std::fs::write(&path, " \n\n").unwrap();
    let source = Source::File(path);
    assert_eq!(parts(&source, Project::Skipped).text(Listing::Tools), None);
    assert_eq!(
        parts(&source, found("Use tabs."))
            .text(Listing::Tools)
            .as_deref(),
        Some("Use tabs."),
        "as `none` is: the project file alone"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_pieces_add_up_to_the_text_and_name_where_each_comes_from() {
    let project = found("Use tabs.\n");
    let at = project.path().unwrap().display().to_string();
    let parts = parts(&Source::Default, project);
    let pieces = parts.pieces(Listing::Tools);
    let total: usize = pieces.iter().map(|piece| piece.bytes).sum();
    assert_eq!(
        Some(total),
        parts.text(Listing::Tools).map(|text| text.len())
    );
    let froms: Vec<&str> = pieces.iter().map(|piece| piece.from.as_str()).collect();
    assert_eq!(
        froms,
        [
            "default text (built in, for a session with tools)",
            "project heading (built in)",
            format!("project file {at}").as_str()
        ]
    );
    assert_eq!(
        pieces.iter().map(|piece| piece.bytes).collect::<Vec<_>>(),
        [CORE.len() - 1, PROJECT_JOIN.len(), "Use tabs.\n".len()],
        "the default text's length without its newline, the heading's, the file's"
    );
    assert!(
        Parts::new(Base::Nothing, Project::Skipped)
            .pieces(Listing::Tools)
            .is_empty()
    );
}

#[test]
fn only_the_two_words_are_words_and_anything_else_is_a_path() {
    assert_eq!(Source::parse("default"), Ok(Source::Default));
    assert_eq!(Source::parse("none"), Ok(Source::None));
    for path in [
        "./none", "none.md", "None", "DEFAULT", "default ", " none", "a/b.md", "/etc/x",
    ] {
        assert_eq!(
            Source::parse(path),
            Ok(Source::File(PathBuf::from(path))),
            "{path:?} is a path"
        );
    }
    assert_eq!(
        Source::parse(""),
        Err(EmptySource),
        "the empty value names nothing"
    );
    assert_eq!(Source::File(PathBuf::from("./none")).to_string(), "./none");
    assert_eq!(Source::Default.to_string(), "default");
}

#[test]
fn a_file_that_is_missing_is_refused_by_name_with_the_exit_for_a_bad_setting() {
    let dir = folder("missing");
    let error = Base::read(&Source::File(dir.join("nope.md"))).unwrap_err();
    assert_eq!(error.name(), "system_file_missing");
    assert_eq!(error.exit(), Exit::Config);
    let says = error.says();
    assert!(
        says.starts_with("system_file_missing: ") && says.contains("nope.md is not there"),
        "{says}"
    );
    assert!(says.contains("— "), "a next step follows: {says}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_folder_a_file_over_the_limit_and_a_file_that_is_not_utf8_are_refused_by_name() {
    let dir = folder("bad");
    let error = Base::read(&Source::File(dir.clone())).unwrap_err();
    assert_eq!(error.name(), "system_file_not_a_file");
    let big = dir.join("big.md");
    std::fs::write(&big, vec![b'a'; usize::try_from(FILE_LIMIT).unwrap() + 1]).unwrap();
    let error = Base::read(&Source::File(big)).unwrap_err();
    assert_eq!(
        error.name(),
        "system_file_too_large",
        "one byte over the limit"
    );
    let exact = dir.join("exact.md");
    std::fs::write(&exact, vec![b'a'; usize::try_from(FILE_LIMIT).unwrap()]).unwrap();
    assert!(
        Base::read(&Source::File(exact)).is_ok(),
        "a file of exactly the limit is read"
    );
    let latin = dir.join("latin.md");
    std::fs::write(&latin, b"caf\xe9").unwrap();
    let error = Base::read(&Source::File(latin)).unwrap_err();
    assert_eq!(error.name(), "system_file_not_utf8");
    assert!(error.says().contains("offset 3"), "{}", error.says());
    for error in [
        FileError::Missing {
            path: PathBuf::new(),
        },
        FileError::NotAFile {
            path: PathBuf::new(),
        },
        FileError::TooLarge {
            path: PathBuf::new(),
        },
    ] {
        assert_eq!(error.exit(), Exit::Config, "{}", error.name());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_word_settings_read_no_file() {
    assert_eq!(Base::read(&Source::Default).unwrap(), Base::Default);
    assert_eq!(Base::read(&Source::None).unwrap(), Base::Nothing);
    let skipped = ProjectFile::Skip;
    assert_eq!(
        Project::read(skipped, Path::new("/nowhere")).unwrap(),
        Project::Skipped
    );
}
