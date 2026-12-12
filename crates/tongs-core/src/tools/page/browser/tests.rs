use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use super::{Browser, Browsers, Missing, Search};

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
