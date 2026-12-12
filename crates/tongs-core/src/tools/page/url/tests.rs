use std::path::{Path, PathBuf};

use super::{directory, file_address, file_path, is_local_web};

#[test]
fn a_file_address_escapes_what_a_url_cannot_hold_and_reads_back() {
    let path = Path::new("/w/a b/c#d%e.html");
    let address = file_address(path);
    assert_eq!(address, "file:///w/a%20b/c%23d%25e.html");
    assert_eq!(file_path(&address), Some(path.to_path_buf()));
    assert_eq!(
        file_path("file://localhost/w/x.js"),
        Some(PathBuf::from("/w/x.js"))
    );
    for refused in [
        "http://localhost/x",
        "file://elsewhere/x",
        "file:///w/%zz",
        "file:///w/%2",
    ] {
        assert_eq!(file_path(refused), None, "{refused}");
    }
}

#[test]
fn the_directory_of_an_address_ends_with_its_slash() {
    assert_eq!(directory("file:///w/a/page.html?x=1#top"), "file:///w/a/");
    assert_eq!(
        directory("http://localhost:8000/"),
        "http://localhost:8000/"
    );
}

#[test]
fn only_this_machine_is_a_local_web_address() {
    for local in [
        "http://localhost",
        "http://localhost/",
        "https://127.0.0.1:8443/a/b.html",
        "http://[::1]:80/?q",
        "http://localhost:3000#x",
    ] {
        assert!(is_local_web(local), "{local}");
    }
    for other in [
        "http://localhost.example.com/",
        "http://localhost:port/",
        "http://user@localhost/",
        "http://example.com/",
        "ftp://localhost/",
        "localhost:8000",
    ] {
        assert!(!is_local_web(other), "{other}");
    }
}
