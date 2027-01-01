use std::fs;
use std::path::Path;

use super::{Op, Target, changed, literal, read_text, rewrite, save_trust};
use crate::app::tests::dir::TempDir;
use crate::config::error::{EditRefused, Error};
use crate::config::path::{Named, Place};

const PATH: &str = "/home/u/.config/tongs/config.json";

fn set(text: Option<&str>, key: &str, value: &str) -> Result<String, Error> {
    let target = Target::parse(key)?;
    let path = target.path();
    let literal = literal(&target, value)?;
    changed(text, &path, &Op::Set(literal), Path::new(PATH), key)
}

fn unset(text: Option<&str>, key: &str) -> Result<String, Error> {
    let target = Target::parse(key)?;
    let path = target.path();
    changed(text, &path, &Op::Unset, Path::new(PATH), key)
}

const PRETTY: &str = r#"{
  // the engine a command uses when it names none
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080" }
  },
  // "memory": "off",
  "theme": "dark"
}
"#;

#[test]
fn a_value_is_written_as_the_json_it_is_typed_as() {
    for (path, typed, written) in [
        ("memory", "off", "\"off\""),
        ("ask_budget", "off", "\"off\""),
        ("reduced_motion", "true", "true"),
        ("max_turns", "40", "40"),
        ("system", "./notes.txt", "\"./notes.txt\""),
        ("theme", "\"dark\"", "\"dark\""),
        ("show.meter", "false", "false"),
        ("show.speed", "all", "\"all\""),
        ("show.speed", "first_token", "[\"first_token\"]"),
        (
            "show.speed",
            "decode, first_token",
            "[\"decode\",\"first_token\"]",
        ),
        ("engines.glm.context", "1000000", "1000000"),
        (
            "engines.glm.effort_levels",
            "low, high",
            "[\"low\",\"high\"]",
        ),
        (
            "engines.glm.effort_levels",
            "[\"low\",\"max\"]",
            "[\"low\",\"max\"]",
        ),
        (
            "engines.glm.effort_budgets",
            "low=2048, max=-1",
            "{\"low\":2048,\"max\":-1}",
        ),
        (
            "engines.glm.effort_budgets",
            "{\"low\": 2048}",
            "{\"low\": 2048}",
        ),
        ("engines.glm.effort_budgets.max", "-1", "-1"),
    ] {
        let target = Target::parse(path).unwrap();
        assert_eq!(literal(&target, typed).unwrap(), written, "{path} {typed}");
    }
    for (path, typed) in [
        ("theme", "null"),
        ("theme", "[1]"),
        ("theme", "{}"),
        ("max_turns", "1.5"),
        ("system", "a,b"),
        ("engines.glm.effort_levels", "null"),
        ("engines.glm.effort_budgets", "null"),
    ] {
        let target = Target::parse(path).unwrap();
        if path == "system" {
            assert_eq!(literal(&target, typed).unwrap(), "\"a,b\"");
            continue;
        }
        let error = literal(&target, typed).unwrap_err();
        assert!(
            matches!(error, Error::EditRefused(EditRefused::Value { .. })),
            "{path} {typed}: {error}"
        );
    }
}

#[test]
fn a_value_that_is_there_is_replaced_and_every_other_byte_stays() {
    let out = set(Some(PRETTY), "theme", "light").unwrap();
    assert_eq!(
        out,
        PRETTY.replace("\"theme\": \"dark\"", "\"theme\": \"light\"")
    );
}

#[test]
fn a_commented_out_key_is_no_member_and_stays_where_it_is() {
    let out = set(Some(PRETTY), "memory", "on").unwrap();
    assert_eq!(
        out,
        PRETTY.replace(
            "  \"theme\": \"dark\"\n",
            "  \"theme\": \"dark\",\n  \"memory\": \"on\"\n"
        ),
        "the comment line `// \"memory\": \"off\",` is untouched and the new member goes after the last"
    );
    assert!(out.contains("  // \"memory\": \"off\",\n"));
    let error = unset(Some(PRETTY), "memory").unwrap_err();
    assert!(
        matches!(
            error,
            Error::EditRefused(EditRefused::NotSet { absent: false, .. })
        ),
        "removing a key that only a comment names has nothing to remove: {error}"
    );
}

#[test]
fn a_member_is_added_in_the_files_own_indentation_and_line_ends() {
    let tabs = "{\r\n\t\"theme\": \"dark\"\r\n}\r\n";
    assert_eq!(
        set(Some(tabs), "memory", "off").unwrap(),
        "{\r\n\t\"theme\": \"dark\",\r\n\t\"memory\": \"off\"\r\n}\r\n"
    );
    let one_line = "{\"theme\": \"dark\"}";
    assert_eq!(
        set(Some(one_line), "memory", "off").unwrap(),
        "{\"theme\": \"dark\", \"memory\": \"off\"}"
    );
    assert_eq!(
        set(Some("{}"), "memory", "off").unwrap(),
        "{\n  \"memory\": \"off\"\n}"
    );
    let comment_only = "{\n  // nothing here yet\n}\n";
    assert_eq!(
        set(Some(comment_only), "memory", "off").unwrap(),
        "{\n  \"memory\": \"off\"\n  // nothing here yet\n}\n",
        "an object that holds only a comment keeps it"
    );
}

#[test]
fn a_byte_order_mark_and_a_missing_final_newline_stay() {
    let text = "\u{feff}{\n  \"theme\": \"dark\"\n}";
    assert_eq!(
        set(Some(text), "theme", "light").unwrap(),
        "\u{feff}{\n  \"theme\": \"light\"\n}"
    );
}

#[test]
fn a_choice_of_show_is_written_in_its_table_and_the_table_is_made_when_it_is_not_there() {
    assert_eq!(
        set(Some(PRETTY), "show.speed", "off").unwrap(),
        PRETTY.replace(
            "  \"theme\": \"dark\"\n",
            "  \"theme\": \"dark\",\n  \"show\": {\n    \"speed\": \"off\"\n  }\n"
        ),
        "the bare name is the key too: `speed` is `show.speed`"
    );
    assert_eq!(
        set(Some(PRETTY), "speed", "off").unwrap(),
        set(Some(PRETTY), "show.speed", "off").unwrap()
    );
    let with_table = "{\n  \"show\": {\n    \"meter\": false\n  }\n}\n";
    assert_eq!(
        set(Some(with_table), "show.notes", "false").unwrap(),
        "{\n  \"show\": {\n    \"meter\": false,\n    \"notes\": false\n  }\n}\n"
    );
    assert_eq!(
        set(Some(with_table), "show.meter", "true").unwrap(),
        "{\n  \"show\": {\n    \"meter\": true\n  }\n}\n"
    );
}

#[test]
fn removing_a_member_takes_its_comma_and_its_line_and_nothing_else() {
    let text = "{\n  \"theme\": \"dark\",\n  // a note\n  \"memory\": \"off\",\n  \"history\": \"off\"\n}\n";
    assert_eq!(
        unset(Some(text), "memory").unwrap(),
        "{\n  \"theme\": \"dark\",\n  // a note\n  \"history\": \"off\"\n}\n",
        "a middle member"
    );
    assert_eq!(
        unset(Some(text), "history").unwrap(),
        "{\n  \"theme\": \"dark\",\n  // a note\n  \"memory\": \"off\"\n}\n",
        "the last member takes the comma before it"
    );
    assert_eq!(
        unset(Some("{\n  \"theme\": \"dark\"\n}\n"), "theme").unwrap(),
        "{\n}\n",
        "the only member"
    );
    assert_eq!(
        unset(Some("{\"theme\": \"dark\", \"memory\": \"off\"}"), "memory").unwrap(),
        "{\"theme\": \"dark\"}"
    );
    assert_eq!(
        unset(Some("{\"theme\": \"dark\", \"memory\": \"off\"}"), "theme").unwrap(),
        "{\"memory\": \"off\"}"
    );
    assert_eq!(
        unset(
            Some("{\r\n  \"theme\": \"dark\",\r\n  \"memory\": \"off\"\r\n}\r\n"),
            "memory"
        )
        .unwrap(),
        "{\r\n  \"theme\": \"dark\"\r\n}\r\n"
    );
}

#[test]
fn a_nested_choice_is_removed_from_its_table() {
    let text = "{\n  \"show\": {\n    \"meter\": false,\n    \"notes\": false\n  }\n}\n";
    assert_eq!(
        unset(Some(text), "show.notes").unwrap(),
        "{\n  \"show\": {\n    \"meter\": false\n  }\n}\n"
    );
}

#[test]
fn a_file_that_is_not_there_is_made_by_a_set_and_has_nothing_to_remove() {
    assert_eq!(
        set(None, "memory", "off").unwrap(),
        "{\n  \"memory\": \"off\"\n}\n"
    );
    assert_eq!(
        set(None, "show.speed", "off").unwrap(),
        "{\n  \"show\": {\n    \"speed\": \"off\"\n  }\n}\n"
    );
    assert_eq!(
        set(None, "engines.glm.context", "1000000").unwrap(),
        "{\n  \"engines\": {\n    \"glm\": {\n      \"context\": 1000000\n    }\n  }\n}\n"
    );
    let error = unset(None, "memory").unwrap_err();
    assert!(
        matches!(
            error,
            Error::EditRefused(EditRefused::NotSet { absent: true, .. })
        ),
        "{error}"
    );
}

#[test]
fn what_the_typed_parser_refuses_is_never_made() {
    for (key, value, why) in [
        ("show.speed", "fast", "decode"),
        ("max_turns", "0", "1 or more"),
        ("timeout", "-3", "1 or more"),
        ("memory", "maybe", "on or off"),
        ("default", "nowhere", "engine"),
    ] {
        let error = set(Some(PRETTY), key, value).unwrap_err();
        assert!(
            matches!(error, Error::EditRefused(EditRefused::Result { .. })),
            "{key} {value}: {error}"
        );
        let said = error.to_string();
        assert!(
            said.contains("nothing was written") && said.contains(why),
            "{key} {value} is refused by the parser's own words ({why}): {said}"
        );
    }
}

#[test]
fn a_file_the_parser_refuses_is_not_touched() {
    let error = set(Some("{\"theme\": 3}"), "memory", "off").unwrap_err();
    assert!(
        matches!(error, Error::WrongType { .. }),
        "a file that is wrong now is the parser's refusal, not a change on top of it: {error}"
    );
    let error = set(Some("[1]"), "memory", "off").unwrap_err();
    assert!(
        matches!(error, Error::WrongType { .. } | Error::Json { .. }),
        "{error}"
    );
}

#[test]
fn the_file_is_replaced_whole_by_a_rename_and_no_temporary_file_stays() {
    let dir = TempDir::new("config-edit");
    let place = Place {
        path: dir.path().join("sub").join("config.json"),
        named: Named::Platform,
    };
    write(&place, "{\n  \"memory\": \"off\"\n}\n").unwrap();
    assert_eq!(
        read_text(&place).unwrap().as_deref(),
        Some("{\n  \"memory\": \"off\"\n}\n"),
        "the folder is made"
    );
    write(&place, "{}").unwrap();
    assert_eq!(read_text(&place).unwrap().as_deref(), Some("{}"));
    let names: Vec<String> = fs::read_dir(dir.path().join("sub"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["config.json"], "no temporary file is left");
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_is_refused_and_a_mode_is_kept() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = TempDir::new("config-edit-link");
    let real = dir.write("real.json", "{}");
    let link = dir.path().join("config.json");
    symlink(&real, &link).unwrap();
    let place = Place {
        path: link,
        named: Named::Flag,
    };
    let error = write(&place, "{\"a\": 1}").unwrap_err();
    assert!(
        matches!(error, Error::EditRefused(EditRefused::Symlink { .. })),
        "{error}"
    );
    assert_eq!(
        fs::read_to_string(&real).unwrap(),
        "{}",
        "the file behind the link is as it was"
    );

    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    let place = Place {
        path: real.clone(),
        named: Named::Flag,
    };
    write(&place, "{\n}\n").unwrap();
    assert_eq!(
        fs::metadata(&real).unwrap().permissions().mode() & 0o777,
        0o600,
        "the new file has the old file's mode"
    );
}

#[test]
fn a_file_a_person_named_that_is_not_there_is_a_mistake_and_the_platforms_is_no_file() {
    let dir = TempDir::new("config-edit-missing");
    let by_hand = Place {
        path: dir.path().join("nope.json"),
        named: Named::Flag,
    };
    assert!(matches!(read_text(&by_hand), Err(Error::Unreadable { .. })));
    let platform = Place {
        path: dir.path().join("nope.json"),
        named: Named::Platform,
    };
    assert_eq!(read_text(&platform).unwrap(), None);
}

fn write(place: &Place, text: &str) -> Result<(), Error> {
    rewrite(place, |_| Ok::<_, Error>(text.to_owned()))
}

#[test]
fn decisions_written_at_the_same_time_are_all_in_the_file() {
    let dir = TempDir::new("config-edit-turns");
    let place = Place {
        path: dir.path().join("config.json"),
        named: Named::Platform,
    };
    std::thread::scope(|scope| {
        for writer in 0..8 {
            let place = &place;
            scope.spawn(move || {
                for nth in 0..4 {
                    let folder = format!("/p/{writer}/{nth}");
                    save_trust(
                        place,
                        "trusted_project_hooks",
                        &folder,
                        &"a".repeat(64),
                        true,
                    )
                    .unwrap();
                }
            });
        }
    });
    let text = read_text(&place).unwrap().unwrap();
    for folder in (0..8).flat_map(|writer| (0..4).map(move |nth| format!("\"/p/{writer}/{nth}\"")))
    {
        assert_eq!(text.matches(&folder).count(), 1, "{folder}");
    }
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        1,
        "no other file stays"
    );
}

#[test]
fn a_half_made_file_of_a_killed_writer_is_taken_over_and_a_refused_change_makes_nothing() {
    let dir = TempDir::new("config-edit-killed");
    let place = Place {
        path: dir.path().join("sub").join("config.json"),
        named: Named::Platform,
    };
    rewrite(&place, |_| {
        Err::<String, _>(Error::EditRefused(EditRefused::Value {
            key: "k".to_owned(),
            why: "no",
        }))
    })
    .unwrap_err();
    assert!(!dir.path().join("sub").exists());
    fs::create_dir(dir.path().join("sub")).unwrap();
    let left = dir.path().join("sub").join(".config.json.tongs-new");
    fs::write(&left, "{ half a file that is longer than the whole one").unwrap();
    write(&place, "{}").unwrap();
    assert_eq!(read_text(&place).unwrap().as_deref(), Some("{}"));
    assert!(!left.exists());
}

#[test]
fn a_change_that_cannot_have_its_turn_says_what_is_in_the_way() {
    let dir = TempDir::new("config-edit-blocked");
    let place = Place {
        path: dir.path().join("config.json"),
        named: Named::Platform,
    };
    let new = dir.path().join(".config.json.tongs-new");
    fs::create_dir(&new).unwrap();
    let told = write(&place, "{}").unwrap_err().to_string();
    assert!(
        told.contains("config_edit_blocked") && told.contains(".config.json.tongs-new"),
        "{told}"
    );
    fs::remove_dir(&new).unwrap();
    let held = fs::File::create(&new).unwrap();
    held.lock().unwrap();
    let told = write(&place, "{}").unwrap_err().to_string();
    assert!(told.contains("could not have its turn in 5 s"), "{told}");
    assert!(read_text(&place).unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn a_config_that_is_read_only_stays_so_and_can_be_changed_again() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("config-edit-read-only");
    let path = dir.write("config.json", "{}");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
    let place = Place {
        path: path.clone(),
        named: Named::Flag,
    };
    for text in ["{\n}", "{}"] {
        write(&place, text).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o400
        );
    }
    let left = dir.path().join(".config.json.tongs-new");
    fs::write(&left, "{ half").unwrap();
    fs::set_permissions(&left, fs::Permissions::from_mode(0o400)).unwrap();
    write(&place, "{\n}").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\n}");
    assert!(!left.exists(), "what a killed writer left is taken over");
}
