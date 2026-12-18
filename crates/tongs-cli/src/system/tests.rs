use tongs_core::digest::PrefixDigest;
use tongs_core::wire::WireVersion;

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::app::project::{Name, Presence, Project};
use crate::args::ProjectFile;
use crate::language::{self, Language};

const CORE_TELLING: &str = concat!(include_str!("core.md"), "\n", include_str!("outbox.md"));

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
// RE-PIN(2026-12-17): "# Care" no longer lists "install software" among what is never done unasked, and gains one line:
// what the task, or checking it, needs and the machine lacks is installed and named in the last message. Source: the
// failed trials of a Terminal-Bench 2.1 run, where the model cited the old rule and never ran its own work for want of
// an interpreter (CHANGELOG, "Model context"). Derivation: 2987 - 18 + 137 = 3106 bytes (`wc -c` of the file as
// written). FAIL-first: with the length moved, the old digest pin read `left: "d1ac40b7…" right: "b5354c2b…"`.
// RE-PIN(2026-12-17): the install line gains its other half: what is delivered works without what was installed, unless
// the task asks for it. Source: with the line alone a task's three runs installed a package and delivered a script that
// imports it, which the checker's interpreter lacks (CHANGELOG, "Model context"). Derivation: 3106 + 84 = 3190 bytes
// (`wc -c` of the file as written), under the 3,200 ceiling; with outbox.md 3190 + 1 + 324 = 3515, under 3,600 [d];
// as sent with a 40-character language 3,189 + 169 = 3,358, under 3,369 [d]. FAIL-first: the old digest pin read
// `left: "8b3aaf2d…" right: "d1ac40b7…"`.
// RE-PIN(2026-12-17): core.md written again from the list of rules (`docs/system-rules.md`), shorter and in order of
// weight ("# Care" first): 3,190 to 2,468 bytes (`wc -c` of the file as written). Each rule was read against 451 run
// journals of one model [m: tongs.jsonl of 25 tasks x 3 on fb595149, c12a370b and e63a4aa5 (41 of 75 done), and 87
// tasks x 3 on fb595149, hosted Qwen4, 2026-12-17]. Gone: the page tool and the page check at a stop (both left the program on
// 2026-12-16), "check it once, in the cheapest way" (the check is now the one the task states or implies, and done
// means it passed), `same findings remain since N edits` (in none of the 883 `note: check` blocks of the three
// finished batches), the blocked-part line (the last message's "left undone" and "all of it" hold it), calls in the
// same turn, and "a relative path is inside it" (the tools' descriptions and refusals say it). New: a line starting
// `[tongs:` is tongs reporting. FAIL-first: the old pins read `left: 2468 right: 3190`, then the digest
// `left: "5027629d…" right: "8b3aaf2d…"`.
// RE-PIN(2026-12-17): the tool-result sentence no longer names a `[tongs:` line: 2,468 - 18 = 2,450 bytes (`wc -c` of
// the file as written). On a build whose text does not name it the stamp's words were in the model's thinking,
// answers, files and commands only as the time left, in 0 of 99 runs [m: journals of hosted Qwen4, 25 tasks x 3 and 8
// long tasks x 3, tongs 2f4f2ba3, 2026-12-17], and the run's start note names the line. FAIL-first: the old pins read
// `left: 2450 right: 2468`, then the digest `left: "1e70058d…" right: "5027629d…"`.
#[test]
fn the_built_in_texts_are_the_ones_pinned_by_length_and_digest() {
    assert_eq!(CORE.len(), 2450, "core.md's bytes");
    assert_eq!(
        digest(CORE),
        "1e70058d37d5887ba53a319c19e162f163d7221a118e834a28588ec9c2a62346",
        "core.md's digest"
    );
    assert_eq!(NO_TOOLS.len(), 728, "no_tools.md's bytes");
    assert_eq!(
        digest(NO_TOOLS),
        "cf81bc1a2d36f0cce5a649670665c8a7071fced22e3db176987ccf314339196a",
        "no_tools.md's digest"
    );
}

const MODEL_CONTEXT_DOC: &str = include_str!("../../../../docs/model-context.md");
const GUIDE_DOC: &str = include_str!("../../../../docs/guide.md");

// PIN(2026-12-13): the docs say how many bytes the built-in texts are as sent, and the number is the text's own, not a
// copy kept by hand: `docs/model-context.md` said 2374 for a session with tools after `core.md` had grown to 2,987 bytes
// (2,986 as sent); the guide's example of `tongs config --system` said the same stale number. FAIL-first, observed: this
// test read the 2374 in both docs against the 2986 the constants give.
#[test]
fn the_docs_give_the_bytes_the_built_in_texts_are_sent_with() {
    let sent = |text: &str| text.trim_end_matches(['\n', '\r']).len();
    let flat = |doc: &str| doc.split_whitespace().collect::<Vec<_>>().join(" ");
    let said = format!(
        "The built-in text is {} bytes for a session with tools and {} for one with none, as sent",
        sent(CORE),
        sent(NO_TOOLS)
    );
    assert!(
        flat(MODEL_CONTEXT_DOC).contains(&said),
        "docs/model-context.md must say `{said}` (the texts' own sizes as sent, a trailing newline cut)"
    );
    let printed = format!(
        "default text (built in, for a session with tools): {} bytes",
        sent(CORE)
    );
    assert!(
        GUIDE_DOC.contains(&printed),
        "docs/guide.md's `tongs config --system` example must say `{printed}`"
    );
}

#[test]
fn the_row_a_run_says_names_a_language_that_is_not_sent_and_says_nothing_of_one_that_is() {
    let korean = Language::parse("Korean").unwrap();
    let parts = |base: Base| Parts::new(base, Project::Skipped, Some(korean.clone()));
    assert_eq!(
        parts(Base::Nothing).language_ignored().as_deref(),
        Some(
            "language_ignored: Korean is not sent, because the system setting is none and the language is a sentence of the system text"
        ),
        "`none` has no text of its own to carry the sentence"
    );
    assert_eq!(
        parts(Base::Default).language_ignored(),
        None,
        "the built-in text carries it in place of the default sentence"
    );
    assert_eq!(
        Parts::new(Base::Nothing, Project::Skipped, None).language_ignored(),
        None,
        "no language was given, so none is dropped"
    );
    assert_eq!(
        parts(Base::Nothing).language_notice().as_deref(),
        Some(
            "reply language: Korean is not sent, because the system setting is none and the language is a sentence of the system text"
        ),
        "the chat's first-screen notice keeps its words"
    );
    assert_eq!(
        reopened_row(&Language::parse("English").unwrap()),
        "language_ignored: --language English is not used, because a session that is opened again keeps the language it was made with"
    );
}

fn language_adds() -> usize {
    sentence(&"x".repeat(language::MAX_CHARS)).len() - DEFAULT_SENTENCE.len()
}

#[test]
fn the_default_text_for_sessions_with_tools_stays_under_its_ceiling() {
    // PIN(2026-12-12): design value. The text is in the header of every request of every session,
    // read once per session and kept warm in the prefix; 2,600 bytes is about 650 tokens at 4 bytes a token [u].
    // RE-PIN(2026-12-13): 3,000 bytes, about 750 tokens [d: 4 bytes a token], approved by the maintainer for the two
    // measured additions of the same day's re-pin above (2,987 bytes); no older line was cut to make room for them.
    // RE-PIN(2026-12-17): 3,200 bytes, about 800 tokens [d: 4 bytes a token], for the install line of the same day's
    // two re-pins above (3,190 bytes, `wc -c`), which does not fit under 3,000 with no older line cut
    // [d: 3,190 > 3,000]; the next hundred above the text. Approved by the maintainer, who said on 2026-12-17 that
    // tuning of the system text, the notes and tool-result text may be merged after review and measurement without
    // asking first. With a 40-character language the text as sent is 3,189 + 169 = 3,358, under 3,200 + 169 = 3,369 [d].
    // RE-PIN(2026-12-17): 2,500 bytes, about 625 tokens [d: 4 bytes a token], down from 3,200 with the rewrite of the
    // same day's re-pin above (2,468 bytes): the ceiling sits just over the text, so a line is added by cutting one.
    // With a 40-character language the text as sent is 2,467 + 169 = 2,636, under 2,500 + 169 = 2,669 [d]. Since
    // the next re-pin of that day the text is 2,450 bytes, and as sent 2,449 + 169 = 2,618 [d].
    const CORE_CEILING: usize = 2_500;
    // RE-PIN(2026-12-13): the reply language. With one set, the text as sent holds a longer sentence in place of the
    // default one, and the ceiling counts the text as sent with a value of the longest length (40 characters, taken as
    // 40 bytes: the person's own words count for what they are). Derivation: the sentence is 159 bytes with an empty
    // language, 199 with 40 characters; the default sentence it replaces is 30 bytes; so the language adds 199 - 30 = 169
    // bytes, and the ceiling rises by that and by nothing else: 3,000 + 169 = 3,169. As sent, core.md is 2,986 bytes (its
    // trailing newline is cut), and 2,986 + 169 = 3,155 with a 40-character language [d: the equality below holds it].
    // The check on the text with no language, below, is the same as before. FAIL-first: with the ceiling left at the old
    // 3,000 the test read `core.md with a 40-character language is 3155 bytes as sent; the ceiling is 3000`.
    const CORE_WITH_LANGUAGE_CEILING: usize = CORE_CEILING + 169;
    assert!(
        CORE.len() < CORE_CEILING,
        "core.md is {} bytes; the ceiling is {CORE_CEILING}, and every session carries it in its prefix",
        CORE.len()
    );
    assert_eq!(
        language_adds(),
        169,
        "the arithmetic above: 199 - 30; a change of the sentence moves it and the ceiling with it"
    );
    let sent = parts_in(
        &Source::Default,
        Project::Skipped,
        &"x".repeat(language::MAX_CHARS),
    )
    .text(Listing::Tools)
    .unwrap();
    assert_eq!(
        sent.len(),
        CORE.trim_end_matches('\n').len() + language_adds(),
        "as sent, the text is core.md less its newline, with the language's bytes added"
    );
    assert!(
        sent.len() < CORE_WITH_LANGUAGE_CEILING,
        "core.md with a {}-character language is {} bytes as sent; the ceiling is {CORE_WITH_LANGUAGE_CEILING}",
        language::MAX_CHARS,
        sent.len()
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

fn found(text: &str) -> Project {
    let dir = folder("project");
    std::fs::write(dir.join("AGENTS.md"), text).unwrap();
    Project::read(ProjectFile::Read, &dir).unwrap()
}

fn found_claude(text: &str) -> Project {
    let dir = folder("claude");
    std::fs::write(dir.join("CLAUDE.md"), text).unwrap();
    Project::read(ProjectFile::Read, &dir).unwrap()
}

fn absent() -> Project {
    let dir = folder("absent");
    let project = Project::read(ProjectFile::Read, &dir).unwrap();
    assert!(matches!(project, Project::Looked(Presence::Absent { .. })));
    project
}

fn parts(source: &Source, project: Project) -> Parts {
    Parts::new(Base::read(source).unwrap(), project, None)
}

fn parts_in(source: &Source, project: Project, written: &str) -> Parts {
    Parts::new(
        Base::read(source).unwrap(),
        project,
        Some(Language::parse(written).unwrap()),
    )
}

fn sentence(written: &str) -> String {
    Language::parse(written).unwrap().sentence()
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
// RE-PIN(2026-12-17): 3,600 bytes, the core ceiling (3,200 since the same day's re-pin) and the same 400 bytes; the
// next hundred above the text. core.md and outbox.md are 3,190 + 1 + 324 = 3,515 bytes [d], over the old 3,400.
// Approved by the maintainer on 2026-12-17, as the core ceiling's re-pin of that day says. As sent with a 40-character
// language the text is 3,514 + 169 = 3,683, under 3,600 + 169 = 3,769 [d].
// RE-PIN(2026-12-17): 2,900 bytes, the core ceiling (2,500 since the same day's re-pin) and the same 400 bytes.
// core.md and outbox.md are 2,468 + 1 + 324 = 2,793 bytes [d]; 2,450 + 1 + 324 = 2,775 since the cut of that day.
const TELLING_CEILING: usize = 2_900;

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
    // RE-PIN(2026-12-13): the reply language, as for core.md above: the text of a session with an outbox as sent with a
    // 40-character language is under 3,400 + 169 = 3,569 bytes (3,311 as sent without one, 3,480 with it).
    let with_language = parts_in(
        &Source::Default,
        Project::Skipped,
        &"x".repeat(language::MAX_CHARS),
    )
    .text(Listing::Telling)
    .unwrap();
    assert_eq!(
        with_language.len(),
        CORE_TELLING.trim_end_matches('\n').len() + language_adds()
    );
    assert!(
        with_language.len() < TELLING_CEILING + language_adds(),
        "core.md and outbox.md with a {}-character language are {} bytes as sent; the ceiling is {}",
        language::MAX_CHARS,
        with_language.len(),
        TELLING_CEILING + language_adds()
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
    assert_eq!(
        Parts::new(Base::Nothing, found_claude("Use spaces.\n"), None).text(Listing::Tools),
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
        Parts::new(Base::Nothing, Project::Skipped, None)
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

#[test]
fn both_built_in_texts_say_the_default_sentence_once_and_the_outbox_paragraph_none() {
    for (name, text) in [
        ("core.md", CORE),
        ("no_tools.md", NO_TOOLS),
        ("core.md and outbox.md", CORE_TELLING),
    ] {
        assert_eq!(
            text.matches(DEFAULT_SENTENCE).count(),
            1,
            "{name}: the sentence the reply language replaces is there exactly once"
        );
    }
    assert!(
        !OUTBOX.contains(DEFAULT_SENTENCE),
        "the outbox paragraph is not where the language is said"
    );
}

#[test]
fn with_no_language_every_built_in_text_is_the_bytes_it_always_was() {
    for (listing, text) in [
        (Listing::Tools, CORE.to_owned()),
        (Listing::NoTools, NO_TOOLS.to_owned()),
        (Listing::Telling, CORE_TELLING.to_owned()),
    ] {
        assert_eq!(
            parts(&Source::Default, Project::Skipped)
                .text(listing)
                .as_deref(),
            Some(text.trim_end_matches('\n')),
            "{listing:?}: no language, no byte moved"
        );
    }
}

#[test]
fn a_language_takes_the_place_of_the_default_sentence_and_no_other_byte_moves() {
    for (listing, text) in [
        (Listing::Tools, CORE.to_owned()),
        (Listing::NoTools, NO_TOOLS.to_owned()),
        (Listing::Telling, CORE_TELLING.to_owned()),
    ] {
        for written in ["Korean", "한국어", "Brazilian Portuguese"] {
            let sent = parts_in(&Source::Default, Project::Skipped, written)
                .text(listing)
                .unwrap();
            assert!(
                sent.contains(&sentence(written)),
                "{listing:?} {written}: the sentence for the language is in the text"
            );
            assert!(
                !sent.contains(DEFAULT_SENTENCE),
                "{listing:?} {written}: and the default sentence is not"
            );
            assert_eq!(
                sent.replacen(&sentence(written), DEFAULT_SENTENCE, 1),
                text.trim_end_matches('\n'),
                "{listing:?} {written}: the text is the built-in one with that one sentence changed"
            );
        }
    }
}

#[test]
fn the_sentence_is_the_one_the_maintainer_asked_for_word_for_word() {
    assert_eq!(
        sentence("Korean"),
        "Answer the user in Korean, whatever language the files, tool results and notes are in. Keep code, commands, file contents, identifiers and quoted output as they are."
    );
}

#[test]
fn a_language_leaves_the_project_file_and_its_heading_where_they_were() {
    let sent = parts_in(&Source::Default, found("Use tabs.\n"), "Korean")
        .text(Listing::Tools)
        .unwrap();
    assert!(
        sent.ends_with(&format!("{PROJECT_JOIN}Use tabs.\n")),
        "{sent}"
    );
    assert!(sent.contains(&sentence("Korean")));
}

#[test]
fn a_file_of_the_persons_own_is_not_edited_and_gets_the_sentence_as_its_last_line() {
    let dir = folder("language-file");
    let path = dir.join("mine.md");
    let own = format!("Be a pirate. {DEFAULT_SENTENCE}\n\n");
    std::fs::write(&path, &own).unwrap();
    let source = Source::File(path);
    let sent = parts_in(&source, Project::Skipped, "Korean")
        .text(Listing::Tools)
        .unwrap();
    assert_eq!(
        sent,
        format!("Be a pirate. {DEFAULT_SENTENCE}\n{}", sentence("Korean")),
        "the file's text with its trailing newlines cut, then the sentence on a line of its own"
    );
    let with_project = parts_in(&source, found("Use tabs."), "Korean")
        .text(Listing::NoTools)
        .unwrap();
    assert_eq!(
        with_project,
        format!(
            "Be a pirate. {DEFAULT_SENTENCE}\n{}{PROJECT_JOIN}Use tabs.",
            sentence("Korean")
        ),
        "the project file follows the sentence, as it follows the text"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn with_none_or_a_blank_file_the_language_adds_nothing_and_says_so() {
    let dir = folder("language-blank");
    let blank = dir.join("blank.md");
    std::fs::write(&blank, " \n\n").unwrap();
    for source in [Source::None, Source::File(blank)] {
        assert_eq!(
            parts_in(&source, Project::Skipped, "Korean").text(Listing::Tools),
            None,
            "{source}: no text of its own, so there is no system message at all"
        );
        assert_eq!(
            parts_in(&source, found("Use tabs."), "Korean")
                .text(Listing::Tools)
                .as_deref(),
            Some("Use tabs."),
            "{source}: the project file alone, as with no language"
        );
        assert!(
            matches!(
                parts_in(&source, Project::Skipped, "Korean").carry(),
                Some(Carry::Nothing(_))
            ),
            "{source}"
        );
        let notice = parts_in(&source, Project::Skipped, "Korean")
            .language_notice()
            .unwrap();
        assert!(
            notice.starts_with("reply language: Korean is not sent, because "),
            "{notice}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_notice_names_the_language_when_it_is_sent_and_is_none_without_one() {
    assert_eq!(
        parts_in(&Source::Default, Project::Skipped, "한국어")
            .language_notice()
            .as_deref(),
        Some("reply language: 한국어")
    );
    assert_eq!(
        parts_in(&Source::Default, Project::Skipped, "Korean").carry(),
        Some(Carry::Replaces)
    );
    assert_eq!(
        parts(&Source::Default, Project::Skipped).language_notice(),
        None
    );
    assert_eq!(parts(&Source::Default, Project::Skipped).carry(), None);
}

#[test]
fn the_pieces_still_add_up_to_the_text_with_a_language() {
    let dir = folder("language-pieces");
    let path = dir.join("mine.md");
    std::fs::write(&path, "Be a pirate.\n").unwrap();
    for source in [Source::Default, Source::File(path)] {
        let parts = parts_in(&source, found("Use tabs.\n"), "Korean");
        for listing in [Listing::Tools, Listing::NoTools, Listing::Telling] {
            let pieces = parts.pieces(listing);
            let total: usize = pieces.iter().map(|piece| piece.bytes).sum();
            assert_eq!(
                Some(total),
                parts.text(listing).map(|text| text.len()),
                "{source} {listing:?}: {pieces:?}"
            );
            assert!(
                pieces.iter().any(|piece| piece.from.contains("Korean")),
                "{source} {listing:?}: a part names the language: {pieces:?}"
            );
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

const RULES_DOC: &str = include_str!("../../../../docs/system-rules.md");

const IN_THE_TEXT: &str = "in the text";
const STATUSES: [&str; 3] = [IN_THE_TEXT, "carried elsewhere", "not in the text"];
const CLASSES: [&str; 4] = ["A", "B", "C", "D"];

#[derive(Default)]
struct Rule<'a> {
    id: &'a str,
    class: Option<&'a str>,
    status: Option<&'a str>,
    texts: Vec<&'a str>,
}

fn rules(doc: &str) -> Vec<Rule<'_>> {
    let mut found: Vec<Rule<'_>> = Vec::new();
    for line in doc.lines() {
        if let Some(heading) = line.strip_prefix("### ") {
            found.push(Rule {
                id: heading.split(' ').next().unwrap_or(heading),
                ..Rule::default()
            });
        } else if let Some(rule) = found.last_mut() {
            if let Some(class) = line.strip_prefix("- class: ") {
                rule.class = Some(class);
            } else if let Some(status) = line.strip_prefix("- status: ") {
                rule.status = Some(status);
            } else if let Some(text) = line.strip_prefix("- text: ") {
                rule.texts.push(text);
            }
        }
    }
    found
}

const HEADINGS: [&str; 4] = [
    "# Care",
    "# How to work",
    "# Checking your work",
    "# Finishing",
];
const SHORTEST_CLAIM: usize = 16;
const CLAUSE_ENDS: [char; 4] = ['.', ';', ':', ','];

fn starts_a_clause(text: &str, at: usize) -> bool {
    let before = &text[..at];
    before.is_empty()
        || before.ends_with('\n')
        || before.ends_with("\n- ")
        || before == "- "
        || CLAUSE_ENDS.iter().any(|mark| {
            before
                .strip_suffix(' ')
                .is_some_and(|cut| cut.ends_with(*mark))
        })
}

fn ends_a_clause(text: &str, end: usize) -> bool {
    let after = &text[end..];
    after.is_empty()
        || after.starts_with('\n')
        || (after.starts_with(' ') && text[..end].ends_with(CLAUSE_ENDS))
}

fn claims<'a>(text: &'a str, phrase: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(phrase)
        .map(|(at, _)| at)
        .filter(move |at| starts_a_clause(text, *at) && ends_a_clause(text, at + phrase.len()))
}

fn unclaimed(core: &str, phrases: &[&str]) -> Vec<String> {
    let mut claimed = vec![false; core.len()];
    for phrase in phrases
        .iter()
        .filter(|phrase| phrase.len() >= SHORTEST_CLAIM)
    {
        for at in claims(core, phrase) {
            claimed[at..at + phrase.len()].fill(true);
        }
    }
    let mut says = Vec::new();
    let mut start = 0;
    for (number, line) in core.split('\n').enumerate() {
        let body = line.strip_prefix("- ").unwrap_or(line);
        let from = start + (line.len() - body.len());
        let bare: String = body
            .char_indices()
            .filter(|(at, letter)| !claimed[from + at] && !letter.is_whitespace())
            .map(|(_, letter)| letter)
            .collect();
        if line.starts_with("# ") {
            if !HEADINGS.contains(&line) {
                says.push(format!(
                    "line {} of core.md is a heading the test does not name: `{line}`",
                    number + 1
                ));
            }
        } else if !bare.is_empty() {
            says.push(format!(
                "line {} of core.md has words no rule quotes: `{bare}`",
                number + 1
            ));
        }
        start += line.len() + 1;
    }
    says
}

fn untied(doc: &str, core: &str, others: &[&str]) -> Vec<String> {
    let rules = rules(doc);
    let mut says = Vec::new();
    if rules.is_empty() {
        says.push("the list holds no `### S-id` entry".to_owned());
    }
    for (at, rule) in rules.iter().enumerate() {
        let id = rule.id;
        if !id.starts_with("S-") {
            says.push(format!("{id}: an entry's id starts with `S-`"));
        }
        if rules[..at].iter().any(|earlier| earlier.id == id) {
            says.push(format!("{id}: the id is used twice"));
        }
        if !rule.class.is_some_and(|class| CLASSES.contains(&class)) {
            says.push(format!("{id}: `- class:` is one of A, B, C, D"));
        }
        let Some(status) = rule.status.filter(|status| STATUSES.contains(status)) else {
            says.push(format!("{id}: `- status:` is one of {STATUSES:?}"));
            continue;
        };
        if status == IN_THE_TEXT && rule.texts.is_empty() {
            says.push(format!(
                "{id}: a rule in the text quotes it in a `- text:` line"
            ));
        }
        if status != IN_THE_TEXT && !rule.texts.is_empty() {
            says.push(format!(
                "{id}: a rule that is {status} has no `- text:` line"
            ));
        }
        for text in &rule.texts {
            let holders = || std::iter::once(&core).chain(others);
            if text.is_empty() || !holders().any(|holder| holder.contains(text)) {
                says.push(format!("{id}: no system text holds the phrase `{text}`"));
            } else if text.len() < SHORTEST_CLAIM {
                says.push(format!(
                    "{id}: the phrase `{text}` is shorter than {SHORTEST_CLAIM} bytes"
                ));
            } else if !holders().any(|holder| claims(holder, text).next().is_some()) {
                says.push(format!(
                    "{id}: the phrase `{text}` does not begin and end with a sentence or clause"
                ));
            }
        }
    }
    let phrases: Vec<&str> = rules
        .iter()
        .flat_map(|rule| rule.texts.iter().copied())
        .collect();
    says.extend(unclaimed(core, &phrases));
    says
}

// PIN(2026-12-17): `docs/system-rules.md` is the source of core.md, and the two are tied here so that neither moves
// alone: each rule the list says is in the text quotes a phrase a system text file holds, and each sentence of core.md
// lies inside a phrase some rule quotes. FAIL-first, observed: with one sentence's rule taken out of the list the test
// read `S-secrets: a rule in the text quotes it in a `- text:` line` and `line 29 of core.md has words no rule quotes`.
// WHY: a claim is a whole sentence or clause of at least 16 bytes [d: under the shortest phrase quoted, 24 bytes], and
// a heading is one of four named here; letters quoted one by one, or a rule written as a heading, would pass otherwise.
#[test]
fn every_rule_in_the_text_quotes_it_and_every_line_of_the_text_has_a_rule() {
    let says = untied(RULES_DOC, CORE, &[NO_TOOLS, OUTBOX]);
    assert!(
        says.is_empty(),
        "docs/system-rules.md and core.md disagree:\n{}",
        says.join("\n")
    );
}

const PLANT_CORE: &str = "Opening words of the text.\n\n# Care\n- Keep this line whole. And that one as well, to its end.\n";

fn plant_in(core: &str, entries: &str) -> Vec<String> {
    untied(entries, core, &["Words of another file."])
}

fn plant(entries: &str) -> Vec<String> {
    plant_in(PLANT_CORE, entries)
}

const PLANT_CLEAN: &str = "### S-a — one\n- class: A\n- status: in the text\n- text: Opening words of the text.\n\
    - text: Keep this line whole.\n\
    ### S-b — two\n- class: C\n- status: in the text\n- text: And that one as well, to its end.\n\
    - text: Words of another file.\n\
    ### S-c — three\n- class: D\n- status: not in the text\n- where: no evidence\n";

#[test]
fn the_tie_passes_a_clean_plant_and_names_each_planted_fault() {
    assert_eq!(plant(PLANT_CLEAN), Vec::<String>::new());
    let mut letters = String::new();
    for letter in '!'..='~' {
        letters.push_str("- text: ");
        letters.push(letter);
        letters.push('\n');
    }
    let faults = [
        (
            PLANT_CLEAN.replace("- text: And that one as well, to its end.\n", ""),
            "line 4 of core.md has words no rule quotes: `Andthatoneaswell,toitsend.`",
        ),
        (
            PLANT_CLEAN.replace("- text: And that one as well, to its end.\n", &letters),
            "line 4 of core.md has words no rule quotes: `Andthatoneaswell,toitsend.`",
        ),
        (
            PLANT_CLEAN.replace("- text: And that one as well, to its end.\n", &letters),
            "S-b: the phrase `A` is shorter than 16 bytes",
        ),
        (
            PLANT_CLEAN.replace(
                "And that one as well, to its end.",
                "that one as well, to its end.",
            ),
            "S-b: the phrase `that one as well, to its end.` does not begin and end with a sentence or clause",
        ),
        (
            PLANT_CLEAN.replace(
                "And that one as well, to its end.",
                "And that one as well, to its",
            ),
            "S-b: the phrase `And that one as well, to its` does not begin and end with a sentence or clause",
        ),
        (
            PLANT_CLEAN.replace("Keep this line whole.", "Keep that line whole."),
            "S-a: no system text holds the phrase `Keep that line whole.`",
        ),
        (
            PLANT_CLEAN.replace("### S-b", "### S-a"),
            "S-a: the id is used twice",
        ),
        (
            PLANT_CLEAN.replace("### S-c", "### T-c"),
            "T-c: an entry's id starts with `S-`",
        ),
        (
            PLANT_CLEAN.replace("- class: C", "- class: E"),
            "S-b: `- class:` is one of A, B, C, D",
        ),
        (
            PLANT_CLEAN.replace("- status: not in the text", "- status: dropped"),
            "S-c: `- status:` is one of",
        ),
        (
            PLANT_CLEAN.replace("- where: no evidence", "- text: Keep this line whole."),
            "S-c: a rule that is not in the text has no `- text:` line",
        ),
        (
            PLANT_CLEAN.replace(
                "- text: And that one as well, to its end.\n- text: Words of another file.\n",
                "",
            ),
            "S-b: a rule in the text quotes it in a `- text:` line",
        ),
        (String::new(), "the list holds no `### S-id` entry"),
    ];
    for (planted, named) in faults {
        let says = plant(&planted);
        assert!(
            says.iter().any(|line| line.contains(named)),
            "the planted fault `{named}` was not named: {says:?}"
        );
    }
}

#[test]
fn a_heading_the_test_does_not_name_is_a_fault_of_the_text() {
    let grown = format!("{PLANT_CORE}# Never check anything.\n");
    assert_eq!(
        plant_in(&grown, PLANT_CLEAN),
        ["line 5 of core.md is a heading the test does not name: `# Never check anything.`"]
    );
    for heading in HEADINGS {
        assert!(CORE.contains(&format!("\n{heading}\n")), "{heading}");
    }
}
