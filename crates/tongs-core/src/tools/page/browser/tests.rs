use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use super::{Browser, Browsers, FoundBy, Located, Missing, Search};

/// Two folders of a `PATH`, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(what: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tongs-browser-{what}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(dir.join("one")).expect("a folder");
        fs::create_dir_all(dir.join("two")).expect("a folder");
        Self(dir)
    }

    fn program(&self, at: &str, mode: u32) -> PathBuf {
        let path = self.0.join(at);
        fs::write(&path, "#!/bin/sh\n").expect("a program");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("its mode");
        path
    }

    fn search(&self) -> Search {
        Search {
            named: None,
            path: Some(
                std::env::join_paths([self.0.join("one"), self.0.join("two")]).expect("a PATH"),
            ),
            home: None,
            bundles: false,
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn the_first_name_in_the_order_wins_over_an_earlier_folder() {
    let scratch = Scratch::new("order");
    scratch.program("one/google-chrome", 0o755);
    let chromium = scratch.program("two/chromium", 0o755);
    assert_eq!(
        scratch.search().find(),
        Browsers::Found(Browser::chromium(chromium))
    );
}

#[test]
fn a_file_that_may_not_be_run_is_passed_over() {
    let scratch = Scratch::new("mode");
    scratch.program("one/chromium", 0o644);
    let chrome = scratch.program("two/google-chrome", 0o755);
    assert_eq!(
        scratch.search().find(),
        Browsers::Found(Browser::chromium(chrome))
    );
}

#[test]
fn a_named_program_is_the_only_one_tried() {
    let scratch = Scratch::new("named");
    scratch.program("one/chromium", 0o755);
    let named = scratch.program("two/my-chrome", 0o755);
    let search = Search {
        named: Some(named.clone()),
        ..scratch.search()
    };
    assert_eq!(search.find(), Browsers::Found(Browser::chromium(named)));
    let gone = Search {
        named: Some(scratch.0.join("two/gone")),
        ..scratch.search()
    };
    let Browsers::Missing(missing) = gone.find() else {
        panic!("a named program that is not there is not found");
    };
    assert_eq!(
        missing.to_string(),
        format!(
            "no browser found: looked for {} (named)",
            scratch.0.join("two/gone").display()
        )
    );
}

#[test]
fn a_firefox_is_named_as_found_and_not_driven() {
    let scratch = Scratch::new("firefox");
    let firefox = scratch.program("one/firefox", 0o755);
    let Browsers::Missing(missing) = scratch.search().find() else {
        panic!("firefox is not driven");
    };
    assert_eq!(missing.undriven, vec![firefox.clone()]);
    let text = missing.to_string();
    assert!(
        text.starts_with("no browser found: looked for chromium, chromium-browser, google-chrome,"),
        "{text}"
    );
    assert!(
        text.ends_with(&format!(
            "; found {}, which tongs does not drive (it drives Chrome, Chromium, Edge and Brave)",
            firefox.display()
        )),
        "{text}"
    );
    let named = Search {
        named: Some(firefox),
        ..scratch.search()
    };
    assert!(
        matches!(named.find(), Browsers::Missing(Missing { undriven, .. }) if undriven.len() == 1)
    );
}

#[test]
fn a_search_with_nothing_to_look_in_says_so() {
    let empty = Search::default();
    let Browsers::Missing(missing) = empty.find() else {
        panic!("nothing is found with no PATH");
    };
    assert!(missing.to_string().ends_with(" on PATH"), "{missing}");
    assert_eq!(
        Missing::default().to_string(),
        "no browser found: none was looked for"
    );
}

#[test]
fn the_search_says_how_it_found_the_program_and_finds_what_find_finds() {
    let scratch = Scratch::new("located");
    let chrome = scratch.program("two/google-chrome", 0o755);
    let search = scratch.search();
    assert_eq!(
        search.locate(),
        Located::Found {
            browser: Browser::chromium(chrome.clone()),
            by: FoundBy::OnPath("google-chrome")
        },
        "the name on PATH that won"
    );
    assert_eq!(
        search.find(),
        Browsers::Found(Browser::chromium(chrome.clone())),
        "`find` is `locate` without the how"
    );
    let named = Search {
        named: Some(chrome.clone()),
        ..search
    };
    assert_eq!(
        named.locate(),
        Located::Found {
            browser: Browser::chromium(chrome),
            by: FoundBy::Named
        },
        "a named program is found by being named, whatever is on PATH"
    );
}

#[test]
fn a_bundle_in_applications_is_found_by_its_app_name() {
    let scratch = Scratch::new("bundle");
    let macos = scratch
        .0
        .join("Applications/Google Chrome.app/Contents/MacOS");
    fs::create_dir_all(&macos).expect("a bundle");
    let program = macos.join("Google Chrome");
    fs::write(&program, "#!/bin/sh\n").expect("a program");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("its mode");
    let search = Search {
        home: Some(scratch.0.clone()),
        bundles: true,
        ..Search::default()
    };
    // `/Applications` is looked in first, so on a Mac that has a Chrome there it is the one found: the bundle's name is
    // the answer either way.
    let Located::Found { browser, by } = search.locate() else {
        panic!("a bundle of Applications is found");
    };
    assert_eq!(by, FoundBy::Bundle("Google Chrome.app"));
    assert!(
        browser
            .path()
            .ends_with("Google Chrome.app/Contents/MacOS/Google Chrome"),
        "{}",
        browser.path().display()
    );
    assert!(runnable_at(&program), "the bundle this test made");
}

/// Whether `path` is a file with an execute bit.
fn runnable_at(path: &std::path::Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[test]
fn what_was_tried_is_the_words_after_no_browser_found() {
    let scratch = Scratch::new("tried");
    let firefox = scratch.program("one/firefox", 0o755);
    let Located::Missing(missing) = scratch.search().locate() else {
        panic!("firefox is not driven");
    };
    assert_eq!(
        format!("no browser found: {}", missing.tried()),
        missing.to_string(),
        "the error and the `tongs config` row say the same words"
    );
    assert!(
        missing.tried().contains(&firefox.display().to_string()),
        "{}",
        missing.tried()
    );
    assert_eq!(Missing::default().tried(), "none was looked for");
}
