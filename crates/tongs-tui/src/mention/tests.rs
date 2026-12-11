use super::*;
use crate::testutil::Lcg;

fn list(files: &[&str]) -> FileList {
    FileList::vetted(FileListing {
        files: files.iter().map(|f| (*f).to_owned()).collect(),
        cut: Cut::Whole,
        left_out: 0,
    })
}

fn word(text: &str) -> Option<Word> {
    Word::at(text, text.len())
}

/// The paths of `list` that match `query`, in the order the row reads them.
fn matching(list: &FileList, query: &str) -> Vec<String> {
    let hits = Hits::of(list, query);
    (0..hits.len())
        .filter_map(|at| hits.get(at))
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_mention_is_the_at_word_that_ends_at_the_caret() {
    assert_eq!(
        word("@src").map(|w| (w.start(), w.query().to_owned())),
        Some((0, "src".to_owned())),
        "an @ at the start of the text opens a mention whose query is what follows it"
    );
    assert_eq!(
        word("look at @src/ma").map(|w| (w.start(), w.query().to_owned())),
        Some((8, "src/ma".to_owned())),
        "an @ after white space opens one"
    );
    assert_eq!(
        word("@").map(|w| w.query().to_owned()),
        Some(String::new()),
        "a bare @ is a mention with the empty query"
    );
    assert!(
        word("me@example.com").is_none(),
        "an @ inside a word is not a mention"
    );
    assert!(
        word("(@src").is_none(),
        "an @ after a bracket is not at a word start"
    );
    assert!(
        word("@src ").is_none(),
        "the caret after white space is at no word"
    );
    assert!(
        Word::at("@src", 3).is_none(),
        "the caret inside a word, with more of it after, is not at its end"
    );
    assert!(
        Word::at("@src more", 4).is_some(),
        "the caret at the end of the word, white space after it, is"
    );
    let long = format!("@{}", "x".repeat(MAX_QUERY + 1));
    assert!(
        word(&long).is_none(),
        "a word over the query bound offers nothing"
    );
    assert_eq!(
        word("@한글").map(|w| w.query().to_owned()),
        Some("한글".to_owned()),
        "a query may hold wide characters"
    );
    assert!(
        Word::at("@한글", 2).is_none(),
        "a caret inside a character is at no word, and does not panic"
    );
}

#[test]
fn the_match_order_is_shorter_path_first_then_bytes_whatever_the_walk_order() {
    let files = [
        "src/main.rs",
        "a/b/c/main.rs",
        "Main.rs",
        "main.rs",
        "doc/MAIN.md",
        "src/other.rs",
    ];
    let expected = vec![
        "Main.rs",
        "main.rs",
        "doc/MAIN.md",
        "src/main.rs",
        "a/b/c/main.rs",
    ];
    assert_eq!(
        matching(&list(&files), "main"),
        expected,
        "case is ignored, fewer characters come first, equal lengths by bytes (an upper-case letter sorts before a lower-case one)"
    );
    let mut rng = Lcg(7);
    let mut shuffled = files.to_vec();
    for round in 0..20 {
        for i in (1..shuffled.len()).rev() {
            let j = rng.below(i + 1);
            shuffled.swap(i, j);
        }
        assert_eq!(
            matching(&list(&shuffled), "main"),
            expected,
            "round {round}: the order is a rule of the paths, not of the order the host walked them in"
        );
    }
}

#[test]
fn a_query_is_a_subsequence_not_a_substring() {
    let files = list(&["src/main.rs", "docs/readme.md", "Cargo.toml"]);
    assert_eq!(
        matching(&files, "smr"),
        vec!["src/main.rs"],
        "s, m and r appear in order"
    );
    assert_eq!(
        matching(&files, "mn"),
        vec!["src/main.rs"],
        "m then n appear in order"
    );
    assert_eq!(
        matching(&files, "nm"),
        Vec::<String>::new(),
        "the same letters out of order do not"
    );
    assert_eq!(
        matching(&files, "CARGO"),
        vec!["Cargo.toml"],
        "case is ignored on both sides"
    );
    assert_eq!(
        matching(&files, "").len(),
        3,
        "the empty query matches every file"
    );
    assert_eq!(
        matching(&list(&["문서/설명.md", "docs/a.md"]), "설md"),
        vec!["문서/설명.md"],
        "a wide character is one character of the subsequence"
    );
}

#[test]
fn names_the_composer_cannot_write_are_left_out_and_counted() {
    let listing = FileListing {
        files: vec![
            "ok.rs".to_owned(),
            "has\"quote.rs".to_owned(),
            "line\nbreak.rs".to_owned(),
            "esc\u{1b}[31m.rs".to_owned(),
            "bidi\u{202e}name.rs".to_owned(),
            "e\u{301}.rs".to_owned(),
            String::new(),
            "with space.rs".to_owned(),
        ],
        cut: Cut::Whole,
        left_out: 2,
    };
    let list = FileList::vetted(listing);
    assert_eq!(
        matching(&list, ""),
        vec!["ok.rs", "with space.rs"],
        "only names that are plain, composed text and non-empty are offered, nothing is changed into another name"
    );
    assert_eq!(
        list.left_out, 8,
        "six the composer cannot write and two that are not UTF-8 are counted, never dropped silently"
    );
    assert_eq!(
        list.note().as_deref(),
        Some("8 left out"),
        "and the row says so"
    );
}

#[test]
fn a_path_with_white_space_is_written_in_double_quotes() {
    assert_eq!(
        written("src/main.rs"),
        "src/main.rs",
        "a plain path is written as it is"
    );
    assert_eq!(
        written("my docs/read me.md"),
        "\"my docs/read me.md\"",
        "a path with a space is quoted whole"
    );
    assert_eq!(
        written("문서/설명 노트.md"),
        "\"문서/설명 노트.md\"",
        "CJK paths quote the same way"
    );
}

#[test]
fn the_list_is_asked_once_and_again_by_each_new_mention_and_a_stray_answer_changes_nothing() {
    let one = list(&["a"]);
    let two = list(&["a", "b"]);
    assert_eq!(
        Files::NotAsked.asked(),
        (Files::Walking, Ask::Walk),
        "the first mention walks"
    );
    assert_eq!(
        Files::Walking.asked(),
        (Files::Walking, Ask::Waiting),
        "a mention while the first walk is out waits for it"
    );
    assert_eq!(
        Files::Listed(one.clone()).asked(),
        (Files::Again(one.clone()), Ask::Walk),
        "a new mention refreshes the list, the old one answering meanwhile"
    );
    assert_eq!(
        Files::Again(one.clone()).asked(),
        (Files::Again(one.clone()), Ask::Waiting),
        "and asks nothing while that walk is out"
    );
    assert_eq!(
        Files::Failed("denied".to_owned()).asked(),
        (Files::Walking, Ask::Walk),
        "a failed walk is tried again by the next mention"
    );
    assert_eq!(
        Files::Again(one.clone()).arrived(Arrival::Listed(two.clone())),
        (Files::Listed(two.clone()), Landed::Changed),
        "the refresh replaces the list"
    );
    assert_eq!(
        Files::Again(one.clone()).arrived(Arrival::Listed(one.clone())),
        (Files::Listed(one.clone()), Landed::Same),
        "a refresh that finds the same list changes nothing the mention shows"
    );
    assert_eq!(
        Files::Walking.arrived(Arrival::failed("denied")),
        (Files::Failed("denied".to_owned()), Landed::Changed),
        "a failed first walk is a named phase"
    );
    for stray in [
        Files::NotAsked,
        Files::Listed(one),
        Files::Failed("x".to_owned()),
    ] {
        assert_eq!(
            stray.clone().arrived(Arrival::Listed(two.clone())),
            (stray, Landed::Stray),
            "an answer with no walk out changes nothing"
        );
    }
}

#[test]
fn a_failure_reason_is_neutralised_flat_and_bounded() {
    let Arrival::Failed(reason) = Arrival::failed("denied\u{1b}]52;c;x\u{7}\nsecond line") else {
        panic!("failed gives Failed");
    };
    assert!(
        !reason.chars().any(char::is_control),
        "no control character reaches the row: {reason:?}"
    );
    assert!(!reason.contains('\n'), "the row is one line");
    let Arrival::Failed(long) = Arrival::failed(&"x".repeat(1000)) else {
        panic!("failed gives Failed");
    };
    assert_eq!(long.chars().count(), REASON_CHARS, "a long reason is cut");
}

/// The mention over `text` as it stands before any list has arrived: no matches.
fn open(text: &str) -> Mention {
    Mention::Open {
        word: word(text).expect("a word"),
        picked: 0,
        hits: Hits::default(),
    }
}

/// No list has arrived.
const NONE: Files = Files::NotAsked;

#[test]
fn the_mention_follows_the_word_and_only_a_new_at_asks_for_the_files() {
    let (m, fresh) = Mention::Shut.follow(word("@s"), &NONE);
    assert_eq!(
        (&m, fresh),
        (&open("@s"), Fresh::Yes),
        "an @ typed opens a new mention"
    );
    let (m, fresh) = m.follow(word("@sr"), &NONE);
    assert_eq!(
        (&m, fresh),
        (&open("@sr"), Fresh::No),
        "typing on narrows the same mention"
    );
    let (m, fresh) = m.follow(word("x @sr"), &NONE);
    assert_eq!(
        fresh,
        Fresh::Yes,
        "the same letters at another place are another mention"
    );
    assert!(
        matches!(m, Mention::Open { picked: 0, .. }),
        "and start from the first match"
    );
    let (m, fresh) = m.follow(None, &NONE);
    assert_eq!(
        (m, fresh),
        (Mention::Shut, Fresh::No),
        "the caret leaving the word closes it"
    );
}

#[test]
fn esc_closes_the_row_over_its_word_and_any_change_to_the_word_opens_it_again() {
    let (m, _) = Mention::Shut.follow(word("@sr"), &NONE);
    let m = m.stepped(Step::Next).dismissed();
    assert!(matches!(m, Mention::Dismissed(_)), "Esc dismisses the row");
    let (m, fresh) = m.follow(word("@sr"), &NONE);
    assert!(
        matches!(m, Mention::Dismissed(_)),
        "the same word stays dismissed"
    );
    assert_eq!(fresh, Fresh::No, "and asks nothing");
    let (m, fresh) = m.follow(word("@src"), &NONE);
    assert_eq!(
        (&m, fresh),
        (&open("@src"), Fresh::No),
        "one more letter opens it again, from the first match"
    );
    let (m, _) = m.dismissed().follow(None, &NONE);
    assert_eq!(m, Mention::Shut, "leaving the word forgets the dismissal");
    let (m, fresh) = m.follow(word("@sr"), &NONE);
    assert_eq!(
        (&m, fresh),
        (&open("@sr"), Fresh::Yes),
        "and the same word typed again is a new mention"
    );
}

#[test]
fn the_pick_stops_at_both_ends() {
    let three = Files::Listed(list(&["a", "b", "c"]));
    let (m, _) = Mention::Shut.follow(word("@"), &three);
    let m = m.stepped(Step::Previous);
    assert!(
        matches!(m, Mention::Open { picked: 0, .. }),
        "previous stops at the first"
    );
    let m = m
        .stepped(Step::Next)
        .stepped(Step::Next)
        .stepped(Step::Next);
    assert!(
        matches!(m, Mention::Open { picked: 2, .. }),
        "next stops at the last of three"
    );
    let (none, _) = Mention::Shut.follow(word("@zzz"), &three);
    assert!(
        matches!(none.stepped(Step::Next), Mention::Open { picked: 0, .. }),
        "with no match the pick is the first"
    );
    assert!(
        matches!(Mention::Shut.stepped(Step::Next), Mention::Shut),
        "a shut mention has no pick"
    );
}

fn plain(forms: &[Form]) -> Vec<String> {
    forms.iter().map(|f| f.line.plain()).collect()
}

#[test]
fn the_row_says_the_match_its_place_what_tab_does_and_that_the_list_is_cut() {
    let palette = Palette::new(crate::style::Theme::Dark, crate::style::Depth::TrueColor);
    let cut = FileList::vetted(FileListing {
        files: vec!["src/main.rs".to_owned(), "src/lib.rs".to_owned()],
        cut: Cut::Cut,
        left_out: 0,
    });
    let files = Files::Listed(cut);
    let w = word("@s").expect("a word");
    let hits = Hits::over(&files, w.query());
    let row = Row::of(&files, &w, 0, &hits);
    let forms = forms(&row, 80, palette);
    assert_eq!(
        plain(&forms),
        [
            "  src/lib.rs  tab insert  1/2  · list cut",
            "  src/lib.rs  tab insert  1/2",
            "  src/lib.rs  tab insert",
            "  src/lib.rs",
        ],
        "the forms run from the whole row down to the path alone"
    );
    let w = word("@src/lib.rs").expect("a word");
    let hits = Hits::over(&files, w.query());
    let Row::Match { inserts, .. } = Row::of(&files, &w, 0, &hits) else {
        panic!("a match");
    };
    assert!(
        inserts,
        "a word that is the path with its @ still changes the text: Tab takes the @ away"
    );
    let at = Files::Listed(list(&["@types/x.d.ts"]));
    let w = word("@types/x.d.ts").expect("a word");
    let hits = Hits::over(&at, w.query());
    let Row::Match { inserts, .. } = Row::of(&at, &w, 0, &hits) else {
        panic!("a match");
    };
    assert!(
        !inserts,
        "a word that already is exactly what would be written offers no Tab"
    );
    let none = word("@zzz").expect("a word");
    let hits = Hits::over(&files, none.query());
    assert!(
        matches!(Row::of(&files, &none, 0, &hits), Row::NoMatch { .. }),
        "a query no path holds says so"
    );
}

#[test]
fn the_last_form_always_fits_and_keeps_the_end_of_a_wide_path() {
    let palette = Palette::new(crate::style::Theme::Dark, crate::style::Depth::TrueColor);
    let files = Files::Listed(list(&["문서/아주긴이름의폴더/설명서/최종본.md"]));
    let w = word("@").expect("a word");
    let hits = Hits::over(&files, w.query());
    let row = Row::of(&files, &w, 0, &hits);
    for width in [40_u16, 20, 12, 5, 3] {
        let all = forms(&row, width, palette);
        let last = all.last().expect("a last form");
        assert!(
            last.line.width() <= width,
            "width {width}: the last form is {} cells: {:?}",
            last.line.width(),
            last.line.plain()
        );
    }
    let narrow = forms(&row, 12, palette);
    let last = narrow.last().expect("a last form").line.plain();
    assert!(
        last.starts_with("  …") && last.ends_with("최종본.md"),
        "a long path loses its front and keeps the file's name: {last:?}"
    );
}

/// The names the invisible-format list names, one of each group, and what each is.
const INVISIBLE: [(char, &str); 14] = [
    ('\u{200b}', "zero-width space"),
    ('\u{e0041}', "a tag character"),
    ('\u{200e}', "left-to-right mark"),
    ('\u{200f}', "right-to-left mark"),
    ('\u{061c}', "Arabic letter mark"),
    ('\u{2060}', "word joiner"),
    ('\u{2064}', "invisible plus"),
    ('\u{feff}', "byte order mark"),
    ('\u{00ad}', "soft hyphen"),
    ('\u{180e}', "Mongolian vowel separator"),
    ('\u{034f}', "combining grapheme joiner"),
    ('\u{115f}', "Hangul choseong filler"),
    ('\u{3164}', "Hangul filler"),
    ('\u{ffa0}', "halfwidth Hangul filler"),
];

#[test]
fn a_name_with_a_character_that_draws_nothing_is_never_offered_and_is_counted() {
    for (hidden, what) in INVISIBLE {
        let hidden_name = format!("report{hidden}.md");
        let listing = FileListing {
            files: vec!["report.md".to_owned(), hidden_name],
            cut: Cut::Whole,
            left_out: 0,
        };
        let list = FileList::vetted(listing);
        assert_eq!(
            matching(&list, ""),
            vec!["report.md"],
            "{what} (U+{:04X}): the name that holds it is not offered, so Tab can never write what the row cannot show",
            u32::from(hidden)
        );
        assert_eq!(
            list.left_out, 1,
            "{what}: it is counted, not dropped silently"
        );
    }
}

#[test]
fn a_name_spelled_with_a_joiner_the_scripts_need_is_offered() {
    let names = [
        "👩\u{200d}💻.md",
        "کتاب\u{200c}خانه.md",
        "क्\u{200d}ष.md",
        "plain.md",
    ];
    let list = FileList::vetted(FileListing {
        files: names.iter().map(|name| (*name).to_owned()).collect(),
        cut: Cut::Whole,
        left_out: 0,
    });
    assert_eq!(
        list.left_out, 0,
        "a zero-width joiner and non-joiner are not on the list"
    );
    assert_eq!(
        matching(&list, "").len(),
        names.len(),
        "emoji sequences, Persian and Indic names stay offered"
    );
}

#[test]
fn a_list_that_arrives_equal_does_not_move_the_pick_and_another_keeps_it_on_its_path() {
    let before = Files::Again(list(&["a/x.rs", "b/x.rs", "c/x.rs", "d/x.rs"]));
    let (m, _) = Mention::Shut.follow(word("@x"), &before);
    let m = m.stepped(Step::Next).stepped(Step::Next);
    let Mention::Open { picked, hits, .. } = &m else {
        panic!("open");
    };
    assert_eq!(hits.get(*picked), Some("c/x.rs"), "the third is picked");

    // The same list: nothing the mention shows is made again.
    let same = list(&["a/x.rs", "b/x.rs", "c/x.rs", "d/x.rs"]);
    let (files, landed) = before.clone().arrived(Arrival::Listed(same));
    assert_eq!(landed, Landed::Same);
    assert_eq!(
        files,
        Files::Listed(list(&["a/x.rs", "b/x.rs", "c/x.rs", "d/x.rs"]))
    );

    // Another list, the picked path now first by length: the pick follows the path.
    let other = list(&["c/x.rs", "aa/x.rs", "bb/x.rs", "cc/x.rs", "dd/x.rs"]);
    let (files, landed) = before.clone().arrived(Arrival::Listed(other));
    assert_eq!(landed, Landed::Changed);
    let relisted = m.clone().relisted(&files);
    let Mention::Open { picked, hits, .. } = &relisted else {
        panic!("open");
    };
    assert_eq!(
        (hits.get(*picked), *picked),
        (Some("c/x.rs"), 0),
        "the picked path is still among the matches, wherever it stands now"
    );

    // Another list without the picked path: the first match.
    let without = list(&["z/x.rs", "y/x.rs"]);
    let (files, _) = before.arrived(Arrival::Listed(without));
    let relisted = m.relisted(&files);
    let Mention::Open { picked, hits, .. } = &relisted else {
        panic!("open");
    };
    assert_eq!(
        (hits.get(*picked), *picked),
        (Some("y/x.rs"), 0),
        "the picked path is gone: the pick goes to the first match"
    );
}

#[test]
fn a_pick_that_moves_with_its_path_to_another_place_stays_on_it() {
    let before = Files::Again(list(&["a/m.rs", "bb/m.rs", "cc/m.rs"]));
    let (m, _) = Mention::Shut.follow(word("@m"), &before);
    let m = m.stepped(Step::Next);
    let Mention::Open { picked, hits, .. } = &m else {
        panic!("open");
    };
    assert_eq!(hits.get(*picked), Some("bb/m.rs"));
    // `b/m.rs` and `a/m.rs` are shorter than `bb/m.rs`: it stands third in the new list.
    let (files, _) = before.arrived(Arrival::Listed(list(&[
        "a/m.rs", "b/m.rs", "bb/m.rs", "cc/m.rs",
    ])));
    let relisted = m.relisted(&files);
    let Mention::Open { picked, hits, .. } = &relisted else {
        panic!("open");
    };
    assert_eq!(
        (hits.get(*picked), *picked),
        (Some("bb/m.rs"), 2),
        "the picked path stands at another position and the pick went with it"
    );
}

#[test]
fn the_row_reads_the_matches_it_is_given_and_does_not_work_them_out_again() {
    // The matches are computed when the word or the list changes. The row is made from them: handed matches that are not
    // the list's own, it shows those, so a draw of a frame searches nothing.
    let shown = Files::Listed(list(&["a/one.rs", "a/two.rs"]));
    let w = word("@").expect("a word");
    let given = Hits::over(&Files::Listed(list(&["b/other.rs"])), w.query());
    let Row::Match { path, nth, of, .. } = Row::of(&shown, &w, 0, &given) else {
        panic!("a match");
    };
    assert_eq!(
        (path, nth, of),
        ("b/other.rs", 1, 1),
        "the row is the matches handed to it"
    );
}
