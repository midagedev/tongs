use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::{
    Address, Chosen, Flags, Given, Origin, Origins, Pick, Resolved, Setting, Var, resolve,
};
use crate::config::Error;
use crate::config::file::{File, Name};
use crate::config::load::{FolderFile, FolderRead, Loaded};
use crate::config::path::{Named, Place};

const FILE: &str = r#"{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "model": "local-model", "reuse": "live-append:1", "exclusive": true },
    "zai": { "endpoint": "https://api.example.com/v1", "model": "glm", "reuse": "whole", "key_env": "ZAI_API_KEY" }
  },
  "mcpServers": { "files": { "command": "srv", "args": ["a"], "env": { "T": "x" } } },
  "theme": "light",
  "reduced_motion": true
}"#;

const PATH: &str = "/c/config.json";

fn loaded(text: &str) -> Loaded {
    let place = Place {
        path: PathBuf::from(PATH),
        named: Named::Platform,
    };
    let file = File::parse(text, &place.path).unwrap_or_else(|error| panic!("{error}"));
    Loaded {
        place: Some(place),
        file: Some(file),
        folder: None,
    }
}

fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(*value))
    }
}

fn settled(flags: &Flags<'_>, vars: &[(&str, &str)]) -> Resolved {
    resolve(&loaded(FILE), flags, &env(vars)).unwrap_or_else(|error| panic!("{error}"))
}

fn in_file(key: &str) -> Origin {
    Origin::file(Path::new(PATH), key.to_owned())
}

fn setting(value: &str, origin: Origin) -> Setting {
    Setting {
        value: value.to_owned(),
        origin,
    }
}

fn chosen(name: &str, pick: Pick) -> Chosen {
    Chosen {
        name: Name::new(name).unwrap_or_else(|why| panic!("{why}")),
        pick,
    }
}

#[test]
fn with_no_flags_the_files_default_engine_gives_every_field_with_its_key_as_the_origin() {
    let got = settled(&Flags::default(), &[]);
    assert_eq!(got.engine, Some(chosen("local", Pick::Default)));
    assert_eq!(
        got.endpoint,
        Some(setting(
            "http://127.0.0.1:8080",
            in_file("engines.local.endpoint")
        ))
    );
    assert_eq!(got.model.as_deref(), Some("local-model"));
    assert_eq!(
        got.reuse,
        Some(setting("live-append:1", in_file("engines.local.reuse")))
    );
    assert!(got.exclusive, "the engine's exclusive");
    assert_eq!(got.key_env, None, "the local engine has no key");
}

#[test]
fn engine_names_another_entry_and_the_default_is_not_used() {
    let got = settled(
        &Flags {
            engine: Some("zai"),
            ..Flags::default()
        },
        &[],
    );
    assert_eq!(got.engine, Some(chosen("zai", Pick::Flag)));
    assert_eq!(
        got.endpoint,
        Some(setting(
            "https://api.example.com/v1",
            in_file("engines.zai.endpoint")
        ))
    );
    assert_eq!(got.model.as_deref(), Some("glm"));
    assert_eq!(
        got.key_env,
        Some(setting("ZAI_API_KEY", in_file("engines.zai.key_env")))
    );
    assert!(
        !got.exclusive,
        "zai is not exclusive: local's field is not borrowed"
    );
}

#[test]
fn a_flag_overrides_the_same_field_of_the_chosen_engine_and_only_that_field() {
    let got = settled(
        &Flags {
            engine: Some("zai"),
            endpoint: Some("http://h:1"),
            model: Some("m"),
            reuse: Some("doubling:8"),
            key_env: Some("OTHER_KEY"),
            ..Flags::default()
        },
        &[],
    );
    assert_eq!(got.endpoint, Some(setting("http://h:1", Origin::Flag)));
    assert_eq!(got.model.as_deref(), Some("m"));
    assert_eq!(got.reuse, Some(setting("doubling:8", Origin::Flag)));
    assert_eq!(got.key_env, Some(setting("OTHER_KEY", Origin::Flag)));
    let one = settled(
        &Flags {
            engine: Some("zai"),
            model: Some("m"),
            ..Flags::default()
        },
        &[],
    );
    assert_eq!(one.model.as_deref(), Some("m"), "the flag's field");
    assert_eq!(
        one.reuse,
        Some(setting("whole", in_file("engines.zai.reuse"))),
        "the engine's, where no flag speaks"
    );
}

#[test]
fn the_flag_wins_over_the_variable_when_no_engine_is_named() {
    let vars = [("TONGS_ENDPOINT", "http://env:1")];
    assert_eq!(
        settled(&Flags::default(), &vars).endpoint,
        Some(setting("http://env:1", Origin::Env(Var::Endpoint))),
        "the variable is the address"
    );
    assert_eq!(
        settled(
            &Flags {
                endpoint: Some("http://flag:1"),
                ..Flags::default()
            },
            &vars
        )
        .endpoint,
        Some(setting("http://flag:1", Origin::Flag)),
        "the flag over the variable"
    );
    assert!(!settled(&Flags::default(), &vars).endpoint_var_ignored);
}

#[test]
fn the_address_says_where_it_came_from_the_flag_the_variable_or_the_engine_that_was_chosen() {
    let vars = [("TONGS_ENDPOINT", "http://env:1")];
    let local = |pick| Address::Engine {
        name: "local".to_owned(),
        pick,
        file: PathBuf::from(PATH),
    };
    assert_eq!(
        settled(&Flags::default(), &[]).address(),
        Some(local(Pick::Default)),
        "the file's default engine"
    );
    assert_eq!(
        settled(
            &Flags {
                engine: Some("local"),
                ..Flags::default()
            },
            &[]
        )
        .address(),
        Some(local(Pick::Flag)),
        "the engine the person named"
    );
    assert_eq!(
        settled(&Flags::default(), &vars).address(),
        Some(Address::Env(Var::Endpoint))
    );
    assert_eq!(
        settled(
            &Flags {
                endpoint: Some("http://flag:1"),
                ..Flags::default()
            },
            &vars
        )
        .address(),
        Some(Address::Flag),
        "the flag over the variable"
    );
    assert_eq!(
        Resolved::default().address(),
        None,
        "no address, nothing connects"
    );
}

#[test]
fn a_named_engine_ignores_the_variable_and_only_the_flag_overrides_its_address() {
    let vars = [("TONGS_ENDPOINT", "http://env:1")];
    let named = Flags {
        engine: Some("zai"),
        ..Flags::default()
    };
    let got = settled(&named, &vars);
    assert_eq!(
        got.endpoint,
        Some(setting(
            "https://api.example.com/v1",
            in_file("engines.zai.endpoint")
        )),
        "the engine's own address, not the exported one"
    );
    assert!(got.endpoint_var_ignored, "and the report says it was set");
    assert_eq!(
        got.key_env,
        Some(setting("ZAI_API_KEY", in_file("engines.zai.key_env"))),
        "the key stays the engine's, and goes to the engine's address"
    );
    let typed = settled(
        &Flags {
            endpoint: Some("http://flag:1"),
            ..named
        },
        &vars,
    );
    assert_eq!(
        typed.endpoint,
        Some(setting("http://flag:1", Origin::Flag)),
        "--endpoint is typed for this run, so it overrides"
    );
    assert!(typed.endpoint_var_ignored);
    let unset = settled(&named, &[]);
    assert!(
        !unset.endpoint_var_ignored,
        "nothing exported, nothing ignored"
    );
    let empty = settled(&named, &[("TONGS_ENDPOINT", "")]);
    assert!(!empty.endpoint_var_ignored, "an empty variable is not set");
}

#[test]
fn a_named_engine_with_no_address_of_its_own_is_not_given_the_variables() {
    let file = loaded(r#"{"engines": {"bare": {"model": "m", "key_env": "K"}}}"#);
    let got = resolve(
        &file,
        &Flags {
            engine: Some("bare"),
            ..Flags::default()
        },
        &env(&[("TONGS_ENDPOINT", "http://env:1")]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(got.endpoint, None, "the key has no address to go to");
    assert!(got.endpoint_var_ignored);
}

#[test]
fn an_address_given_by_hand_does_not_bring_the_defaults_model_or_key_along() {
    let with_key = loaded(
        r#"{"default": "zai", "engines": {"zai": {"endpoint": "https://api.example.com/v1", "model": "glm", "key_env": "ZAI_API_KEY", "exclusive": true}}}"#,
    );
    for (flags, vars) in [
        (
            Flags {
                endpoint: Some("http://h:1"),
                ..Flags::default()
            },
            vec![],
        ),
        (Flags::default(), vec![("TONGS_ENDPOINT", "http://h:1")]),
    ] {
        let got = resolve(&with_key, &flags, &env(&vars)).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(got.engine, None, "no engine: {flags:?} {vars:?}");
        assert_eq!(got.key_env, None, "the key stays home: {flags:?} {vars:?}");
        assert_eq!(got.model, None, "{flags:?} {vars:?}");
        assert!(!got.exclusive, "{flags:?} {vars:?}");
        assert!(got.endpoint.is_some(), "the address given is used");
    }
}

#[test]
fn an_engine_named_with_an_address_by_hand_keeps_its_own_key() {
    let got = settled(
        &Flags {
            engine: Some("zai"),
            endpoint: Some("http://proxy:1"),
            ..Flags::default()
        },
        &[],
    );
    assert_eq!(
        got.key_env,
        Some(setting("ZAI_API_KEY", in_file("engines.zai.key_env"))),
        "a person who names the engine and the address asked for both"
    );
}

#[test]
fn a_switch_only_turns_its_setting_on() {
    let kept = settled(&Flags::default(), &[]);
    assert!(
        kept.exclusive && kept.reduced_motion,
        "without the flag the file's true stays"
    );
    let named = settled(
        &Flags {
            engine: Some("zai"),
            exclusive: true,
            ..Flags::default()
        },
        &[],
    );
    assert!(named.exclusive, "the flag turns an engine's false on");
}

fn motion(flags: &Flags<'_>, vars: &[(&str, &str)], file: Option<bool>) -> Resolved {
    let text = match file {
        None => "{}".to_owned(),
        Some(on) => format!(r#"{{ "reduced_motion": {on} }}"#),
    };
    resolve(&loaded(&text), flags, &env(vars)).unwrap_or_else(|error| panic!("{error}"))
}

#[track_caller]
fn motion_is(
    flag: bool,
    var: Option<&str>,
    file: Option<bool>,
    on: bool,
    origin: Option<&Origin>,
    what: &str,
) {
    let vars: Vec<(&str, &str)> = var
        .map(|value| ("TONGS_REDUCED_MOTION", value))
        .into_iter()
        .collect();
    let flags = Flags {
        reduced_motion: flag,
        ..Flags::default()
    };
    let got = motion(&flags, &vars, file);
    assert_eq!(got.reduced_motion, on, "{what}: whether it is on");
    assert_eq!(
        got.reduced_motion_origin.as_ref(),
        origin,
        "{what}: what set it"
    );
}

#[test]
fn without_the_flag_reduced_motion_comes_from_the_variable_then_the_file() {
    let var = Origin::Env(Var::ReducedMotion);
    let var = Some(&var);
    let file = in_file("reduced_motion");
    let file = Some(&file);
    motion_is(
        false,
        None,
        None,
        false,
        None,
        "nothing sets it: off, set by no one",
    );
    motion_is(
        false,
        None,
        Some(false),
        false,
        None,
        "a file that says false sets nothing: a switch can only turn on",
    );
    motion_is(false, None, Some(true), true, file, "the file's true");
    motion_is(false, Some("1"), None, true, var, "the variable: 1");
    motion_is(false, Some("yes"), None, true, var, "yes is on");
    motion_is(
        false,
        Some("false"),
        None,
        false,
        var,
        "the word false is off, as 0 is, and the variable is what said so",
    );
    motion_is(
        false,
        Some("0"),
        None,
        false,
        var,
        "0 is off, and the variable is what said so",
    );
    motion_is(
        false,
        Some("0"),
        Some(true),
        false,
        var,
        "the variable beats the file, as the endpoint's does",
    );
    motion_is(
        false,
        Some("1"),
        Some(true),
        true,
        var,
        "both on: the variable is the origin, being the nearer",
    );
    motion_is(
        false,
        Some(""),
        Some(true),
        true,
        file,
        "empty is as unset: the file stands",
    );
}

#[test]
fn the_flag_comes_before_the_variable_and_the_file() {
    let flag = Origin::Flag;
    let flag = Some(&flag);
    motion_is(true, None, None, true, flag, "the flag");
    motion_is(
        true,
        Some("0"),
        Some(false),
        true,
        flag,
        "the flag beats the variable's 0: a switch only turns on",
    );
    motion_is(
        true,
        Some("1"),
        Some(true),
        true,
        flag,
        "the flag is the origin when all three say on",
    );
    motion_is(
        true,
        Some(""),
        None,
        true,
        flag,
        "the flag with an empty variable",
    );
}

#[test]
fn the_motion_variable_is_read_whichever_engine_is_named() {
    let got = settled(
        &Flags {
            engine: Some("zai"),
            ..Flags::default()
        },
        &[("TONGS_REDUCED_MOTION", "0")],
    );
    assert!(
        !got.reduced_motion,
        "the variable's 0 beats the file's true"
    );
    assert_eq!(
        got.reduced_motion_origin,
        Some(Origin::Env(Var::ReducedMotion)),
        "with an engine named too"
    );
}

#[test]
fn the_motion_variable_is_one_of_three_things_by_a_table_of_words() {
    use super::{OFF_WORDS, ON_WORDS, Wish};
    let said = |text: &str| Wish::read(OsStr::new(text));
    for word in ON_WORDS {
        for text in [word.to_owned(), word.to_uppercase(), capitalised(word)] {
            assert_eq!(said(&text), Some(Wish::On), "{text:?} is on");
        }
    }
    for word in OFF_WORDS {
        for text in [word.to_owned(), word.to_uppercase(), capitalised(word)] {
            assert_eq!(said(&text), Some(Wish::Off), "{text:?} is off");
        }
    }
    assert_eq!(said(""), Some(Wish::NotGiven), "empty says nothing");
    for text in [
        "maybe",
        "2",
        "-1",
        "y",
        "n",
        "t",
        "f",
        "enable",
        "disabled",
        "true!",
        "truee",
        " 1",
        "1 ",
        "1\n",
        "o n",
        "ye\u{15f}",
        "\u{ff11}",
        "si",
        "oui",
        "ja",
        "nein",
    ] {
        assert_eq!(said(text), None, "{text:?} is no word");
    }
}

fn capitalised(word: &str) -> String {
    let mut letters = word.chars();
    letters
        .next()
        .map(|first| format!("{}{}", first.to_ascii_uppercase(), letters.as_str()))
        .unwrap_or_default()
}

#[test]
fn the_text_that_names_the_accepted_words_is_the_two_tables_and_nothing_else() {
    use super::{MOTION_WORDS, OFF_WORDS, ON_WORDS};
    let listed =
        |words: [&str; 4]| format!("{}, {}, {} or {}", words[0], words[1], words[2], words[3]);
    assert_eq!(
        MOTION_WORDS,
        format!(
            "{} for on; {} for off; empty for not given",
            listed(ON_WORDS),
            listed(OFF_WORDS)
        ),
        "help and the refusal say what the parse accepts"
    );
}

#[test]
fn a_motion_variable_that_is_no_word_is_refused_by_name_with_what_it_held() {
    for value in ["maybe", "2", "enable"] {
        let error = resolve(
            &loaded("{}"),
            &Flags::default(),
            &env(&[("TONGS_REDUCED_MOTION", value)]),
        )
        .unwrap_err();
        let Error::BadReducedMotion { value: held } = &error else {
            panic!("{value:?}: not the refusal that names the variable: {error:?}");
        };
        assert_eq!(held, value, "the refusal carries the value");
        let text = error.to_string();
        assert!(
            text.starts_with("bad_reduced_motion: $TONGS_REDUCED_MOTION is ")
                && text.contains(&format!("{value:?}"))
                && text.contains(super::MOTION_WORDS),
            "names the variable, the value and the accepted words: {text}"
        );
    }
}

#[test]
fn a_motion_variable_that_is_no_word_is_no_error_when_the_flag_already_says_on() {
    let got = resolve(
        &loaded("{}"),
        &Flags {
            reduced_motion: true,
            ..Flags::default()
        },
        &env(&[("TONGS_REDUCED_MOTION", "maybe")]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert!(got.reduced_motion);
    assert_eq!(got.reduced_motion_origin, Some(Origin::Flag));
}

#[cfg(unix)]
#[test]
fn a_motion_variable_that_is_not_text_is_refused_like_any_other_value_that_is_no_word() {
    use std::os::unix::ffi::OsStringExt as _;
    let not_text = OsString::from_vec(vec![0xff]);
    let env = move |name: &str| (name == "TONGS_REDUCED_MOTION").then(|| not_text.clone());
    let error = resolve(&loaded("{}"), &Flags::default(), &env).unwrap_err();
    assert!(
        matches!(&error, Error::BadReducedMotion { value } if value.as_encoded_bytes() == [0xff]),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("$TONGS_REDUCED_MOTION"),
        "{error}"
    );
}

fn asking(vars: &[(&str, &str)], file: Option<&str>) -> Result<Resolved, Error> {
    let text = match file {
        None => "{}".to_owned(),
        Some(word) => format!(r#"{{ "ask_budget": "{word}" }}"#),
    };
    resolve(&loaded(&text), &Flags::default(), &env(vars))
}

#[test]
fn a_start_asks_unless_the_variable_or_the_file_says_off_and_the_variable_wins() {
    let origin_of = |set_by: &str| match set_by {
        "variable" => Some(Origin::Env(Var::AskBudget)),
        "file" => Some(in_file("ask_budget")),
        _ => None,
    };
    for (var, file, asks, set_by, what) in [
        (None, None, true, "nothing", "nothing says: it asks"),
        (
            Some(""),
            None,
            true,
            "nothing",
            "an empty variable is unset",
        ),
        (None, Some("on"), true, "file", "the file says on"),
        (None, Some("off"), false, "file", "the file says off"),
        (
            Some("off"),
            None,
            false,
            "variable",
            "the variable says off",
        ),
        (Some("on"), None, true, "variable", "the variable says on"),
        (
            Some("off"),
            Some("on"),
            false,
            "variable",
            "the variable wins over on",
        ),
        (
            Some("on"),
            Some("off"),
            true,
            "variable",
            "the variable wins over off",
        ),
        (
            Some(""),
            Some("off"),
            false,
            "file",
            "an empty variable leaves the file's word",
        ),
    ] {
        let vars: Vec<(&str, &str)> = var
            .map(|value| ("TONGS_ASK_BUDGET", value))
            .into_iter()
            .collect();
        let got = asking(&vars, file).unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(got.ask_budget.may_ask(), asks, "{what}");
        assert_eq!(
            got.origins.of("ask_budget"),
            origin_of(set_by).as_ref(),
            "{what}: what set it"
        );
    }
    for word in ["0", "false", "no", "OFF", "Off"] {
        let got = asking(&[("TONGS_ASK_BUDGET", word)], None)
            .unwrap_or_else(|error| panic!("{word}: {error}"));
        assert!(!got.ask_budget.may_ask(), "{word} is one of the off words");
    }
    for word in ["1", "true", "yes", "ON"] {
        let got = asking(&[("TONGS_ASK_BUDGET", word)], Some("off"))
            .unwrap_or_else(|error| panic!("{word}: {error}"));
        assert!(
            got.ask_budget.may_ask(),
            "{word} is one of the on words, and wins over the file's off"
        );
    }
}

#[test]
fn an_ask_variable_that_is_no_word_is_refused_by_name_with_what_it_held() {
    for value in ["maybe", "2", "disable"] {
        let error = asking(&[("TONGS_ASK_BUDGET", value)], None).unwrap_err();
        let Error::BadAskBudget { value: held } = &error else {
            panic!("{value:?}: not the refusal that names the variable: {error:?}");
        };
        assert_eq!(held, value, "the refusal carries the value");
        let text = error.to_string();
        assert!(
            text.starts_with("bad_ask_budget: $TONGS_ASK_BUDGET is ")
                && text.contains(&format!("{value:?}"))
                && text.contains(super::MOTION_WORDS),
            "names the variable, the value and the accepted words: {text}"
        );
    }
}

fn probing(vars: &[(&str, &str)], file: Option<&str>) -> Result<Resolved, Error> {
    let text = match file {
        None => "{}".to_owned(),
        Some(value) => format!(r#"{{ "keyboard_probe": {value} }}"#),
    };
    resolve(&loaded(&text), &Flags::default(), &env(vars))
}

#[test]
fn the_keyboard_probe_is_the_variable_then_the_file_then_a_second_and_the_variable_wins() {
    use crate::config::keyboard_probe::{Bound, KeyboardProbe};
    let within = |milliseconds: u64| {
        KeyboardProbe::Within(Bound::new(milliseconds).expect("a wait inside the range"))
    };
    for (var, file, want, origin, what) in [
        (
            None,
            None,
            KeyboardProbe::DEFAULT,
            None,
            "nothing says: the default",
        ),
        (
            Some(""),
            None,
            KeyboardProbe::DEFAULT,
            None,
            "an empty variable is unset",
        ),
        (
            None,
            Some("400"),
            within(400),
            Some(in_file("keyboard_probe")),
            "the file's wait",
        ),
        (
            None,
            Some(r#""off""#),
            KeyboardProbe::Off,
            Some(in_file("keyboard_probe")),
            "the file says off",
        ),
        (
            Some("250"),
            None,
            within(250),
            Some(Origin::Env(Var::KeyboardProbe)),
            "the variable's wait",
        ),
        (
            Some("off"),
            Some("400"),
            KeyboardProbe::Off,
            Some(Origin::Env(Var::KeyboardProbe)),
            "the variable wins over the file",
        ),
        (
            Some(""),
            Some("400"),
            within(400),
            Some(in_file("keyboard_probe")),
            "an empty variable leaves the file's wait",
        ),
    ] {
        let vars: Vec<(&str, &str)> = var
            .map(|value| ("TONGS_KEYBOARD_PROBE", value))
            .into_iter()
            .collect();
        let got = probing(&vars, file).unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(got.keyboard_probe, want, "{what}");
        assert_eq!(
            got.origins.of("keyboard_probe"),
            origin.as_ref(),
            "{what}: what set it"
        );
    }
}

#[test]
fn a_keyboard_probe_variable_that_is_no_word_is_refused_by_name_with_what_it_held() {
    use crate::config::keyboard_probe::Bound;
    for value in ["maybe", "0", "-5", "1.5", "150ms", "10001", "Off", "on"] {
        let error = probing(&[("TONGS_KEYBOARD_PROBE", value)], None).unwrap_err();
        let Error::BadKeyboardProbe { value: held } = &error else {
            panic!("{value:?}: not the refusal that names the variable: {error:?}");
        };
        assert_eq!(held, value, "the refusal carries the value");
        let text = error.to_string();
        assert!(
            text.starts_with("bad_keyboard_probe: $TONGS_KEYBOARD_PROBE is ")
                && text.contains(&format!("{value:?}"))
                && text.contains(&format!(
                    "neither off nor a whole number of milliseconds from 1 to {}",
                    Bound::MAX
                )),
            "names the variable, the value and the accepted words: {text}"
        );
    }
}

#[test]
fn the_look_comes_from_the_flag_then_the_file() {
    assert_eq!(
        settled(&Flags::default(), &[]).theme,
        Some(setting("light", in_file("theme")))
    );
    assert_eq!(
        settled(
            &Flags {
                theme: Some("dark"),
                ..Flags::default()
            },
            &[]
        )
        .theme,
        Some(setting("dark", Origin::Flag))
    );
}

#[test]
fn the_look_and_the_servers_come_from_the_file_even_when_no_engine_is_chosen() {
    let got = settled(
        &Flags {
            endpoint: Some("http://h:1"),
            ..Flags::default()
        },
        &[],
    );
    assert_eq!(got.engine, None);
    assert_eq!(got.theme, Some(setting("light", in_file("theme"))));
    assert!(got.reduced_motion);
    let names: Vec<&str> = got.mcp_servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["files"]);
}

#[test]
fn an_engine_the_file_lacks_lists_the_engines() {
    let error = resolve(
        &loaded(FILE),
        &Flags {
            engine: Some("nope"),
            ..Flags::default()
        },
        &env(&[]),
    )
    .unwrap_err();
    let Error::UnknownEngine {
        path,
        name,
        known,
        pick,
    } = error
    else {
        panic!("an engine the file lacks");
    };
    assert_eq!(path, Path::new(PATH));
    assert_eq!(name, "nope");
    let known: Vec<&str> = known.iter().map(Name::as_str).collect();
    assert_eq!(known, ["local", "zai"]);
    assert_eq!(pick, Pick::Flag);
}

#[test]
fn an_engine_named_where_there_is_no_file_says_where_the_file_would_be() {
    let flags = Flags {
        engine: Some("zai"),
        ..Flags::default()
    };
    let absent = Loaded {
        place: Some(Place {
            path: PathBuf::from(PATH),
            named: Named::Platform,
        }),
        file: None,
        folder: None,
    };
    let Err(Error::NoFile { place, engine }) = resolve(&absent, &flags, &env(&[])) else {
        panic!("an engine with no file");
    };
    assert_eq!((place, engine.as_str()), (Some(PathBuf::from(PATH)), "zai"));
    let Err(Error::NoFile { place, .. }) = resolve(&Loaded::default(), &flags, &env(&[])) else {
        panic!("an engine with no place for a file");
    };
    assert_eq!(place, None);
}

#[test]
fn without_a_file_the_flags_and_the_variable_are_all_there_is() {
    let none = Loaded::default();
    let got = resolve(
        &none,
        &Flags {
            endpoint: Some("http://h:1"),
            model: Some("m"),
            ..Flags::default()
        },
        &env(&[]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    // RE-PIN(2026-12-12): `Resolved` gains `origins`, which records the command line as the source of the model: the
    // flag's value and every other field are what they were.
    let mut origins = Origins::default();
    origins.set("model", Origin::Flag);
    assert_eq!(
        got,
        Resolved {
            endpoint: Some(setting("http://h:1", Origin::Flag)),
            model: Some("m".to_owned()),
            origins,
            ..Resolved::default()
        }
    );
    let from_env = resolve(
        &none,
        &Flags::default(),
        &env(&[("TONGS_ENDPOINT", "http://e:1")]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        from_env.endpoint,
        Some(setting("http://e:1", Origin::Env(Var::Endpoint)))
    );
    let nothing = resolve(&none, &Flags::default(), &env(&[])).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        nothing,
        Resolved::default(),
        "no flag, no variable, no file: nothing is set"
    );
}

#[test]
fn an_empty_variable_names_nothing_and_a_file_without_a_default_chooses_nothing() {
    let no_default = loaded(r#"{"engines": {"a": {"endpoint": "http://a:1"}}}"#);
    let got = resolve(
        &no_default,
        &Flags::default(),
        &env(&[("TONGS_ENDPOINT", "")]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(got.engine, None);
    assert_eq!(got.endpoint, None);
}

#[cfg(unix)]
#[test]
fn a_variable_that_is_not_text_is_refused_by_name() {
    use std::os::unix::ffi::OsStringExt;
    let bytes =
        |name: &str| (name == "TONGS_ENDPOINT").then(|| OsString::from_vec(vec![0x68, 0xff]));
    let error = resolve(&Loaded::default(), &Flags::default(), &bytes).unwrap_err();
    assert!(matches!(error, Error::EndpointNotUnicode), "{error}");
}

#[cfg(unix)]
#[test]
fn a_variable_that_is_not_text_is_not_read_when_the_flag_gives_the_address() {
    use std::os::unix::ffi::OsStringExt;
    let bytes =
        |name: &str| (name == "TONGS_ENDPOINT").then(|| OsString::from_vec(vec![0x68, 0xff]));
    let got = resolve(
        &Loaded::default(),
        &Flags {
            endpoint: Some("http://x:1"),
            ..Flags::default()
        },
        &bytes,
    )
    .expect("the flag wins, as it did before there was a config file");
    assert_eq!(
        got.endpoint.as_ref().map(|found| found.value.as_str()),
        Some("http://x:1")
    );
}

#[cfg(unix)]
#[test]
fn a_variable_that_is_not_text_is_not_read_when_an_engine_is_named() {
    use std::os::unix::ffi::OsStringExt;
    let bytes =
        |name: &str| (name == "TONGS_ENDPOINT").then(|| OsString::from_vec(vec![0x68, 0xff]));
    let got = resolve(
        &loaded(FILE),
        &Flags {
            engine: Some("zai"),
            ..Flags::default()
        },
        &bytes,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert!(got.endpoint_var_ignored, "it is set, and not read");
    assert_eq!(
        got.endpoint,
        Some(setting(
            "https://api.example.com/v1",
            in_file("engines.zai.endpoint")
        ))
    );
}

#[test]
fn notify_is_the_files_word_or_the_bell_and_reduced_motion_does_not_touch_it() {
    use tongs_tui::Notify;
    let notify = |text: &str, flags: &Flags<'_>, vars: &[(&str, &str)]| {
        resolve(&loaded(text), flags, &env(vars))
            .unwrap_or_else(|error| panic!("{error}"))
            .notify
    };
    assert_eq!(
        notify("{}", &Flags::default(), &[]),
        Notify::Bell,
        "a file that says nothing"
    );
    let none = resolve(&Loaded::default(), &Flags::default(), &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(none.notify, Notify::Bell, "no file");
    for (word, want) in [
        ("bell", Notify::Bell),
        ("osc9", Notify::Osc9),
        ("off", Notify::Off),
    ] {
        assert_eq!(
            notify(
                &format!(r#"{{"notify": "{word}"}}"#),
                &Flags::default(),
                &[]
            ),
            want,
            "{word}"
        );
    }
    let calm = Flags {
        reduced_motion: true,
        ..Flags::default()
    };
    assert_eq!(
        notify(
            r#"{"notify": "osc9", "reduced_motion": true}"#,
            &calm,
            &[("TONGS_REDUCED_MOTION", "1")]
        ),
        Notify::Osc9,
        "the flag, the variable and the file's reduced_motion do not silence the notice"
    );
}

const WINDOWS: &str = r#"{
  "default": "big",
  "engines": {
    "big": { "endpoint": "http://127.0.0.1:8080", "context": 131072, "compact_at": 60 },
    "small": { "endpoint": "http://127.0.0.1:8081", "context": 8192 },
    "manual": { "endpoint": "http://127.0.0.1:8082", "compact_at": "off" },
    "plain": { "endpoint": "http://127.0.0.1:8083" }
  }
}"#;

fn windows(flags: &Flags<'_>) -> Resolved {
    resolve(&loaded(WINDOWS), flags, &env(&[])).unwrap_or_else(|error| panic!("{error}"))
}

#[test]
fn the_vision_comes_from_the_chosen_engine_alone() {
    let text = r#"{
  "default": "sees",
  "engines": {
    "sees": { "endpoint": "http://127.0.0.1:8080", "vision": true },
    "blind": { "endpoint": "http://127.0.0.1:8081", "vision": false },
    "silent": { "endpoint": "http://127.0.0.1:8082" }
  }
}"#;
    let got = |engine: Option<&str>| {
        resolve(
            &loaded(text),
            &Flags {
                engine,
                ..Flags::default()
            },
            &env(&[]),
        )
        .unwrap_or_else(|error| panic!("{error}"))
        .vision
    };
    assert_eq!(got(None), Some(true), "the file's default engine");
    assert_eq!(got(Some("blind")), Some(false), "another engine's own word");
    assert_eq!(
        got(Some("silent")),
        None,
        "an engine that says nothing says nothing: the first engine's true is not borrowed"
    );
}

#[test]
fn the_window_and_the_share_come_from_the_chosen_engine_alone() {
    use crate::config::{CompactAt, Percent};
    let named = |name| Flags {
        engine: Some(name),
        ..Flags::default()
    };
    let got = windows(&Flags::default());
    assert_eq!(
        (got.context, got.compact_at),
        (
            Some(131_072),
            CompactAt::Percent(Percent::new(60).expect("a share"))
        ),
        "the file's default engine"
    );
    let got = windows(&named("small"));
    assert_eq!(
        (got.context, got.compact_at),
        (Some(8_192), CompactAt::DEFAULT),
        "another engine's own window, and the default share where it names none: the first engine's 60 is not borrowed"
    );
    let got = windows(&named("manual"));
    assert_eq!(
        (got.context, got.compact_at),
        (None, CompactAt::Off),
        "off with no window"
    );
    let got = windows(&named("plain"));
    assert_eq!(
        (got.context, got.compact_at),
        (None, CompactAt::DEFAULT),
        "an engine that says nothing has no window to share; the default share is inert there"
    );
    let by_hand = windows(&Flags {
        endpoint: Some("http://127.0.0.1:9"),
        ..Flags::default()
    });
    assert_eq!(
        by_hand.context, None,
        "an address given by hand names no engine, so no window: the default engine's is not carried over"
    );
}

#[test]
fn reasoning_is_the_chosen_engines_word_or_send_and_no_flag_sets_it() {
    use tongs_core::wire::ReasoningRule;
    const FILE: &str = r#"{
  "default": "strict",
  "engines": {
    "strict": { "endpoint": "http://127.0.0.1:8080", "reasoning": "drop" },
    "plain": { "endpoint": "http://127.0.0.1:8081" }
  }
}"#;
    let reasoning = |flags: &Flags<'_>| {
        resolve(&loaded(FILE), flags, &env(&[]))
            .unwrap_or_else(|error| panic!("{error}"))
            .reasoning
    };
    assert_eq!(
        reasoning(&Flags::default()),
        ReasoningRule::Drop,
        "the default engine's word"
    );
    assert_eq!(
        reasoning(&Flags {
            engine: Some("plain"),
            ..Flags::default()
        }),
        ReasoningRule::Send,
        "an engine that says nothing sends: the first engine's drop is not borrowed"
    );
    assert_eq!(
        reasoning(&Flags {
            endpoint: Some("http://127.0.0.1:9"),
            ..Flags::default()
        }),
        ReasoningRule::Send,
        "an address given by hand names no engine"
    );
}

#[test]
fn history_is_the_files_word_or_on_and_no_flag_or_variable_sets_it() {
    use crate::config::History;
    let history = |text: &str, flags: &Flags<'_>, vars: &[(&str, &str)]| {
        resolve(&loaded(text), flags, &env(vars))
            .unwrap_or_else(|error| panic!("{error}"))
            .history
    };
    assert_eq!(
        history("{}", &Flags::default(), &[]),
        History::On,
        "a file that says nothing keeps the history"
    );
    let none = resolve(&Loaded::default(), &Flags::default(), &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(none.history, History::On, "no file");
    assert_eq!(
        history(r#"{"history": "off"}"#, &Flags::default(), &[]),
        History::Off
    );
    assert_eq!(
        history(r#"{"history": "on"}"#, &Flags::default(), &[]),
        History::On
    );
    let calm = Flags {
        reduced_motion: true,
        ..Flags::default()
    };
    assert_eq!(
        history(
            r#"{"history": "off"}"#,
            &calm,
            &[("TONGS_REDUCED_MOTION", "1")]
        ),
        History::Off,
        "no other setting turns it back on"
    );
}

#[test]
fn memory_is_the_files_word_on_when_it_says_nothing_and_the_flag_only_turns_it_off() {
    use crate::config::Memory;
    let memory = |text: &str, flags: &Flags<'_>| {
        resolve(&loaded(text), flags, &env(&[]))
            .unwrap_or_else(|error| panic!("{error}"))
            .memory
    };
    let off = Flags {
        no_memory: true,
        ..Flags::default()
    };
    assert_eq!(memory("{}", &Flags::default()), Memory::On, "no word: on");
    let none = resolve(&Loaded::default(), &Flags::default(), &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(none.memory, Memory::On, "no file");
    assert_eq!(
        memory(r#"{"memory": "off"}"#, &Flags::default()),
        Memory::Off
    );
    assert_eq!(memory(r#"{"memory": "on"}"#, &Flags::default()), Memory::On);
    assert_eq!(
        memory(r#"{"memory": "on"}"#, &off),
        Memory::Off,
        "--no-memory turns it off for the command whatever the file says"
    );
    assert_eq!(memory("{}", &off), Memory::Off);
}

#[test]
fn the_bounds_of_a_run_come_from_the_flag_then_the_file_and_say_which() {
    use std::num::{NonZeroU32, NonZeroU64};
    let text =
        r#"{"max_turns": 40, "timeout": 900, "memory": "off", "notify": "osc9", "history": "off"}"#;
    let from_file = resolve(&loaded(text), &Flags::default(), &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"));
    let located = |key: &str| Origin::file(Path::new(PATH), key.to_owned());
    assert_eq!(
        from_file.max_turns.as_ref().map(|given| given.value.get()),
        Some(40)
    );
    assert_eq!(
        from_file
            .max_turns
            .as_ref()
            .map(|given| given.origin.clone()),
        Some(located("max_turns"))
    );
    assert_eq!(
        from_file.timeout.as_ref().map(|given| given.value.get()),
        Some(900)
    );
    assert_eq!(from_file.origins.of("memory"), Some(&located("memory")));
    assert_eq!(from_file.origins.of("notify"), Some(&located("notify")));
    assert_eq!(from_file.origins.of("history"), Some(&located("history")));

    let flagged = Flags {
        max_turns: NonZeroU32::new(3),
        timeout: NonZeroU64::new(5),
        no_memory: true,
        ..Flags::default()
    };
    let by_flag =
        resolve(&loaded(text), &flagged, &env(&[])).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        by_flag.max_turns,
        Some(Given {
            value: NonZeroU32::new(3).unwrap(),
            origin: Origin::Flag
        }),
        "the flag wins over the file"
    );
    assert_eq!(
        by_flag.timeout.as_ref().map(|given| given.value.get()),
        Some(5)
    );
    assert_eq!(
        by_flag.timeout.as_ref().map(|given| given.origin.clone()),
        Some(Origin::Flag)
    );
    assert_eq!(
        by_flag.origins.of("memory"),
        Some(&Origin::Flag),
        "--no-memory is the source, over the file's word"
    );

    let nothing = resolve(&loaded("{}"), &Flags::default(), &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!((nothing.max_turns, nothing.timeout), (None, None));
    assert_eq!(
        nothing.origins,
        Origins::default(),
        "nothing set: nothing recorded"
    );
}

#[test]
fn the_choices_of_show_come_from_the_file_alone_and_a_key_the_file_leaves_out_keeps_its_default() {
    use tongs_tui::{Show, ShowKey};
    let text = r#"{"show": {"speed": "off", "meter": false}}"#;
    let got = resolve(&loaded(text), &Flags::default(), &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        got.show,
        Show::default()
            .set(ShowKey::Speed, "off")
            .and_then(|show| show.set(ShowKey::Meter, "false"))
            .unwrap()
    );
    assert_eq!(
        got.origins.of("show.speed"),
        Some(&Origin::file(Path::new(PATH), "show.speed".to_owned()))
    );
    assert_eq!(
        got.origins.of("show.thinking"),
        None,
        "a key the file does not make has no source"
    );
    assert_eq!(
        resolve(&loaded("{}"), &Flags::default(), &env(&[]))
            .unwrap_or_else(|error| panic!("{error}"))
            .show,
        Show::default()
    );
}

#[test]
fn shell_env_names_of_the_file_and_the_flags_add_up_each_name_once_in_that_order() {
    let file = r#"{"shell_env": ["B", "A", "B"]}"#;
    let flags = ["C".to_owned(), "A".to_owned()];
    let got = resolve(
        &loaded(file),
        &Flags {
            shell_env: &flags,
            ..Flags::default()
        },
        &env(&[]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        got.shell_env,
        ["B", "A", "C"],
        "the file's names first, the flags' after, none twice"
    );
    let none = resolve(&loaded("{}"), &Flags::default(), &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(none.shell_env.is_empty(), "nothing asked, nothing passed");
}

#[test]
fn the_effort_is_the_flags_then_the_engines_then_the_files_when_the_engine_lists_it() {
    use crate::effort::Effort::{self, Level};
    use tongs_core::wire::ReasoningEffort::{High, Low, Max};

    let file = |top: &str, own: &str, levels: &str| {
        loaded(&format!(
            r#"{{{top} "engines": {{"a": {{"endpoint": "http://h", "effort_field": "reasoning_effort" {own} {levels}}}, "b": {{"endpoint": "http://h2"}}}}, "default": "a"}}"#
        ))
    };
    let of = |loaded: &Loaded, flag: Option<Effort>, engine: Option<&str>| {
        let flags = Flags {
            effort: flag,
            engine,
            ..Flags::default()
        };
        resolve(loaded, &flags, &env(&[])).unwrap_or_else(|error| panic!("{error}"))
    };
    let both = file(
        r#""effort": "low","#,
        r#", "effort": "high""#,
        r#", "effort_levels": ["low", "high", "max"]"#,
    );
    let got = of(&both, Some(Level(Max)), None);
    assert!(
        matches!(got.effort, Some((Level(Max), Origin::Flag))),
        "the flag wins"
    );
    let got = of(&both, None, None);
    let Some((Level(High), Origin::File(at))) = got.effort else {
        panic!("the engine's own wins over the file's: {:?}", got.effort);
    };
    assert_eq!(at.key, "engines.a.effort", "named by its place");
    assert_eq!(got.effort_levels, [Low, High, Max]);
    let top_only = file(r#""effort": "low","#, "", r#", "effort_levels": ["low"]"#);
    let Some((Level(Low), Origin::File(at))) = of(&top_only, None, None).effort else {
        panic!("the file's own `effort` is the engine's default");
    };
    assert_eq!(at.key, "effort");
    assert!(
        of(&top_only, None, Some("b")).effort.is_none(),
        "an engine that lists no level goes without the file's default, never asked for what it is not known to take"
    );
    assert!(
        of(
            &file(r#""effort": "max","#, "", r#", "effort_levels": ["low"]"#),
            None,
            None
        )
        .effort
        .is_none(),
        "a default the engine does not list is not asked for either"
    );
    assert!(of(&file("", "", ""), None, None).effort.is_none());
    let switch = loaded(
        r#"{"effort": "off", "engines": {"a": {"endpoint": "http://h", "effort_field": "thinking"}, "b": {"endpoint": "http://h2", "effort_field": "reasoning_effort", "effort_levels": ["low"]}}, "default": "a"}"#,
    );
    assert!(
        matches!(
            of(&switch, None, None).effort,
            Some((Effort::Off, Origin::File(_)))
        ),
        "the file's `off` is the default of an engine that declares a switch"
    );
    assert!(
        of(&switch, None, Some("b")).effort.is_none(),
        "and of no engine that declares levels, which has no word for it"
    );
}

#[test]
fn an_engine_that_takes_a_budget_takes_every_level_of_the_files_effort_and_carries_its_own_table() {
    use crate::effort::Effort::Level;
    use crate::effort::{Budgets, settle};
    use tongs_core::wire::ReasoningBudget::Tokens;
    use tongs_core::wire::ReasoningEffort::{High, Low, Max};

    let file = |top: &str, own: &str| {
        loaded(&format!(
            r#"{{{top} "engines": {{"a": {{"endpoint": "http://h", "effort_field": "reasoning_budget" {own}}}, "b": {{"endpoint": "http://h2"}}}}, "default": "a"}}"#
        ))
    };
    let of = |loaded: &Loaded, flag, engine: Option<&str>| {
        let flags = Flags {
            effort: flag,
            engine,
            ..Flags::default()
        };
        resolve(loaded, &flags, &env(&[])).unwrap_or_else(|error| panic!("{error}"))
    };
    let top = file(
        r#""effort": "high","#,
        r#", "effort_budgets": {"low": 2048}"#,
    );
    let got = of(&top, None, None);
    let Some((Level(High), Origin::File(ref at))) = got.effort else {
        panic!(
            "the file's effort applies to an engine that takes a budget: {:?}",
            got.effort
        );
    };
    assert_eq!(at.key, "effort");
    assert_eq!(
        (got.effort_budgets.of(Low), got.effort_budgets.of(High)),
        (Tokens(2048), Tokens(16_384)),
        "the entry's table is over the defaults"
    );
    let settled =
        settle(&got).unwrap_or_else(|_| panic!("a level of an engine that takes a budget"));
    assert_eq!(settled.reasoning.budget, Some(Tokens(16_384)));
    let own = file(r#""effort": "high","#, r#", "effort": "low""#);
    assert!(
        matches!(
            of(&own, None, None).effort,
            Some((Level(Low), Origin::File(_)))
        ),
        "the engine's own wins"
    );
    assert!(
        matches!(
            of(&own, Some(Level(Max)), None).effort,
            Some((Level(Max), Origin::Flag))
        ),
        "the flag wins over both"
    );
    let other = of(&top, None, Some("b"));
    assert!(
        other.effort.is_none() && other.effort_budgets == Budgets::standard(),
        "an engine that declares nothing takes none of it, and has the table's defaults"
    );
}

#[test]
fn an_effort_the_engine_declares_is_asked_for_and_one_it_does_not_is_refused_by_name_whatever_its_source()
 {
    use crate::args::ArgError;
    use crate::effort::Effort::{Level, Off};
    use crate::effort::settle;
    use crate::failure::Failure;
    use tongs_core::wire::{
        Reasoning,
        ReasoningEffort::{High, Max},
        Thinking,
    };

    let settled = |text: &str, flag| {
        let flags = Flags {
            effort: flag,
            ..Flags::default()
        };
        let got =
            resolve(&loaded(text), &flags, &env(&[])).unwrap_or_else(|error| panic!("{error}"));
        settle(&got)
    };
    let listed = r#"{"engines": {"a": {"endpoint": "http://h", "effort_field": "reasoning_effort", "effort_levels": ["low", "high"]}}, "default": "a"}"#;
    let sent = settled(listed, Some(Level(High))).unwrap_or_else(|_| panic!("a listed level"));
    assert_eq!(sent.reasoning.effort, Some(High));
    assert!(
        settled(listed, None)
            .is_ok_and(|none| !none.asked && none.reasoning == Reasoning::default()),
        "none asked, none sent"
    );
    let Err(Failure::Args(ArgError::BadValue {
        flag,
        given,
        expected,
    })) = settled(listed, Some(Level(Max)))
    else {
        panic!("a flag's level the engine does not list is a bad value of the flag");
    };
    assert_eq!((flag, given.as_str()), ("--effort", "max"));
    assert!(expected.contains("add the level there"), "{expected}");
    let undeclared = r#"{"engines": {"a": {"endpoint": "http://h", "effort_levels": ["high"]}}, "default": "a"}"#;
    let Err(Failure::Args(ArgError::BadValue { expected, .. })) =
        settled(undeclared, Some(Level(High)))
    else {
        panic!("an engine that declares no `effort_field` takes no effort, listed levels or not");
    };
    assert!(
        expected.contains("declares no `effort_field`"),
        "{expected}"
    );
    let unlisted = r#"{"engines": {"a": {"endpoint": "http://h", "effort_field": "reasoning_effort"}}, "default": "a"}"#;
    let Err(Failure::Args(ArgError::BadValue { expected, .. })) =
        settled(unlisted, Some(Level(High)))
    else {
        panic!("an engine that lists none takes none");
    };
    assert!(expected.contains("this engine lists none"), "{expected}");
    let engine = |field: &str| {
        format!(
            r#"{{"engines": {{"a": {{"endpoint": "http://h", "effort_field": "{field}", "effort_levels": ["high"]}}}}, "default": "a"}}"#
        )
    };
    let thinking = settled(&engine("thinking"), Some(Off)).unwrap_or_else(|_| panic!("off"));
    assert_eq!(thinking.reasoning.thinking, Some(Thinking::Disabled));
    assert!(!thinking.template_off);
    let template = settled(&engine("template_kwargs"), Some(Off)).unwrap_or_else(|_| panic!("off"));
    assert!(template.template_off && template.reasoning == Reasoning::default());
    for field in ["thinking", "template_kwargs"] {
        let Err(Failure::Args(ArgError::BadValue { expected, .. })) =
            settled(&engine(field), Some(Level(High)))
        else {
            panic!("a level of a switch is refused");
        };
        assert!(expected.contains("takes off only"), "{expected}");
    }
    let Err(Failure::Args(ArgError::BadValue { expected, .. })) =
        settled(&engine("reasoning_effort"), Some(Off))
    else {
        panic!("off has no word on the level field");
    };
    assert!(expected.contains("no word for off"), "{expected}");
    let own = r#"{"engines": {"a": {"endpoint": "http://h", "effort": "max", "effort_field": "reasoning_effort", "effort_levels": ["low"]}}, "default": "a"}"#;
    let Err(Failure::ConfigFile(Error::BadValue { key, why, .. })) = settled(own, None) else {
        panic!("the engine's own level that it does not list is the file's bad value");
    };
    assert_eq!(key, "engines.a.effort");
    assert_eq!(why, "is not one of the engine's `effort_levels`");
}

#[test]
fn the_files_add_dirs_come_first_then_the_flags_and_none_twice() {
    use crate::adddir::AddDir;

    let flags = [
        AddDir::parse("/c").unwrap_or_else(|_| panic!("a path")),
        AddDir::parse("/a").unwrap_or_else(|_| panic!("a path")),
    ];
    let got = resolve(
        &loaded(r#"{"add_dirs": ["/a", "/b:ro"]}"#),
        &Flags {
            add_dirs: &flags,
            ..Flags::default()
        },
        &env(&[]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        got.add_dirs.iter().map(AddDir::text).collect::<Vec<_>>(),
        ["/a", "/b:ro", "/c"]
    );
}

#[test]
fn budget_field_resolves_for_the_chosen_engine_and_enables_the_files_top_effort() {
    use crate::effort::{Effort, settle};
    use tongs_core::wire::{BudgetField, ReasoningBudget, ReasoningEffort};

    let text = r#"{
        "effort": "high",
        "engines": {
            "strata": { "endpoint": "http://h", "budget_field": "reasoning_budget_tokens" },
            "plain": { "endpoint": "http://h" }
        },
        "default": "strata"
    }"#;
    let strata = resolve(&loaded(text), &Flags::default(), &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        strata.budget_field.as_ref().map(BudgetField::as_str),
        Some("reasoning_budget_tokens")
    );
    assert_eq!(strata.budget_field_name(), "reasoning_budget_tokens");
    assert_eq!(
        strata.effort.as_ref().map(|effort| effort.0),
        Some(Effort::Level(ReasoningEffort::High))
    );
    let settled = settle(&strata).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        settled.reasoning.budget,
        Some(ReasoningBudget::Tokens(16_384))
    );
    assert_eq!(
        settled.reasoning.budget_field_name(),
        "reasoning_budget_tokens"
    );

    let plain = resolve(
        &loaded(text),
        &Flags {
            engine: Some("plain"),
            ..Flags::default()
        },
        &env(&[]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(plain.budget_field, None);
    assert_eq!(plain.budget_field_name(), BudgetField::DEFAULT);
    assert!(plain.effort.is_none());
}

const FOLDER_PATH: &str = "/w/.tongs/config.json";

fn with_folder(user: Option<&str>, folder: &str) -> Loaded {
    let path = PathBuf::from(FOLDER_PATH);
    let read = File::parse_folder(folder, &path)
        .map(|parse| FolderRead {
            file: parse.file,
            trusted: parse.trusted,
            held: parse.held,
            left: parse.left,
            sha256: tongs_core::hooks::sha256_hex(folder.as_bytes()),
            text: folder.to_owned(),
        })
        .map_err(|error| error.to_string());
    Loaded {
        folder: Some(FolderFile {
            path,
            key: "/w".to_owned(),
            read,
        }),
        ..user.map(loaded).unwrap_or_default()
    }
}

fn in_folder(key: &str) -> Origin {
    Origin::file(Path::new(FOLDER_PATH), key.to_owned())
}

#[test]
fn a_folder_s_file_is_over_the_user_s_file_and_under_a_flag() {
    let user = r#"{"max_turns": 50, "timeout": 600, "todo": "on", "todo_nudge": "off", "overview": "on",
      "language": "en", "skills_off": ["a", "b"]}"#;
    let folder = r#"{"max_turns": 7, "todo": "off", "todo_nudge": "once", "overview": "off",
      "language": "ko", "skills_off": ["b", "c"]}"#;
    let none = env(&[]);
    let got = resolve(&with_folder(Some(user), folder), &Flags::default(), &none)
        .unwrap_or_else(|error| panic!("{error}"));
    let bound = got
        .max_turns
        .as_ref()
        .map(|given| (given.value.get(), &given.origin));
    assert_eq!(bound, Some((7, &in_folder("max_turns"))));
    let timeout = got
        .timeout
        .as_ref()
        .map(|given| (given.value.get(), &given.origin));
    assert_eq!(
        timeout,
        Some((600, &in_file("timeout"))),
        "a key the folder's file leaves out is the user's"
    );
    assert_eq!(
        (Some(got.todo), Some(got.todo_nudge), Some(got.overview)),
        (
            crate::config::TodoListing::word("off"),
            crate::config::TodoNudge::word("once"),
            crate::config::Overview::word("off")
        )
    );
    assert_eq!(got.origins.of("todo"), Some(&in_folder("todo")));
    assert_eq!(
        got.language.as_ref().map(|set| &set.origin),
        Some(&in_folder("language"))
    );
    assert_eq!(
        got.skills_off
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["b", "c", "a"],
        "a skill either file turns off is off"
    );
    assert_eq!(
        got.folder_rows().first().cloned(),
        None,
        "a file whose every key was applied says nothing"
    );
    let flagged = Flags {
        max_turns: std::num::NonZeroU32::new(3),
        ..Flags::default()
    };
    let got = resolve(&with_folder(Some(user), folder), &flagged, &none)
        .unwrap_or_else(|error| panic!("{error}"));
    let bound = got
        .max_turns
        .as_ref()
        .map(|given| (given.value.get(), &given.origin));
    assert_eq!(bound, Some((3, &Origin::Flag)));
}

#[test]
fn a_folder_s_file_alone_is_enough_and_its_source_is_shown_apart() {
    let none = env(&[]);
    let got = resolve(
        &with_folder(None, r#"{"idle_timeout": 45}"#),
        &Flags::default(),
        &none,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let idle = got.idle_timeout.as_ref().map(|given| given.value.get());
    assert_eq!(idle, Some(45));
    let Some(Origin::File(at)) = got.idle_timeout.as_ref().map(|given| &given.origin) else {
        panic!("no file origin");
    };
    assert_eq!(at.shown(), ".tongs/config.json:idle_timeout");
    let Origin::File(user) = in_file("theme") else {
        panic!("no file origin");
    };
    assert_eq!(user.shown(), "theme");
}

#[test]
fn a_folder_s_effort_is_under_the_flag_and_over_the_engine_s_and_the_user_s() {
    let user = r#"{"default": "e", "effort": "low", "engines": {"e": {"endpoint": "http://h:1",
      "effort_field": "reasoning_effort", "effort_levels": ["low", "medium", "high"], "effort": "medium"}}}"#;
    let none = env(&[]);
    let level = |loaded: &Loaded, flags: &Flags<'_>| {
        resolve(loaded, flags, &none)
            .unwrap_or_else(|error| panic!("{error}"))
            .effort
            .map(|(level, origin)| (level.word().to_owned(), origin))
    };
    assert_eq!(
        level(&loaded(user), &Flags::default()),
        Some(("medium".to_owned(), in_file("engines.e.effort")))
    );
    let both = with_folder(Some(user), r#"{"effort": "high"}"#);
    assert_eq!(
        level(&both, &Flags::default()),
        Some(("high".to_owned(), in_folder("effort")))
    );
    let off = crate::effort::Effort::Off;
    let flagged = Flags {
        effort: Some(off),
        ..Flags::default()
    };
    assert_eq!(
        level(&both, &flagged).map(|(_, origin)| origin),
        Some(Origin::Flag)
    );
}

#[test]
fn a_folder_s_file_says_in_one_row_what_it_holds_that_was_not_applied_or_why_it_was_not_read() {
    let none = env(&[]);
    let user = r#"{"max_turns": 50}"#;
    let got = resolve(
        &with_folder(
            Some(user),
            r#"{"max_turns": 7, "hooks": {}, "sandbox": "off"}"#,
        ),
        &Flags::default(),
        &none,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        got.max_turns.as_ref().map(|given| given.value.get()),
        Some(7)
    );
    assert!(got.sandbox.is_none() && matches!(got.hooks, crate::config::HooksConfig::Absent));
    let sha = tongs_core::hooks::sha256_hex(br#"{"max_turns": 7, "hooks": {}, "sandbox": "off"}"#);
    assert_eq!(
        got.folder_rows(),
        [
            "config: /w/.tongs/config.json — not applied: hooks (a folder's file does not set them; `tongs config --help` lists the keys it does)".to_owned(),
            format!(
                "config: /w/.tongs/config.json holds sandbox, not applied: it is not trusted — `tongs config trust` in this folder trusts it, or --trust-folder-config={sha} for one run"
            ),
        ]
    );
    let got = resolve(
        &with_folder(Some(user), r#"{"max_turns": 7, "todo": "sometimes"}"#),
        &Flags::default(),
        &none,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        got.max_turns.as_ref().map(|given| given.value.get()),
        Some(50),
        "a file with one value that cannot be used is not applied at all"
    );
    let row = got.folder_rows().first().cloned().unwrap_or_default();
    assert!(
        row.starts_with("config: /w/.tongs/config.json was not read — ") && row.contains("todo"),
        "{row}"
    );
}

#[test]
fn a_bound_of_the_user_s_file_is_a_ceiling_a_folder_s_file_tightens_and_never_raises() {
    let none = env(&[]);
    let user = r#"{"max_turns": 50, "timeout": 600, "idle_timeout": 120}"#;
    let folder = r#"{"max_turns": 4000000000, "timeout": 30, "idle_timeout": 9000}"#;
    let got = resolve(&with_folder(Some(user), folder), &Flags::default(), &none)
        .unwrap_or_else(|error| panic!("{error}"));
    let turns = got
        .max_turns
        .as_ref()
        .map(|given| (given.value.get(), &given.origin));
    assert_eq!(turns, Some((50, &in_file("max_turns"))));
    let timeout = got
        .timeout
        .as_ref()
        .map(|given| (given.value.get(), &given.origin));
    assert_eq!(timeout, Some((30, &in_folder("timeout"))));
    let idle = got
        .idle_timeout
        .as_ref()
        .map(|given| (given.value.get(), &given.origin));
    assert_eq!(idle, Some((120, &in_file("idle_timeout"))));
    let got = resolve(&with_folder(Some("{}"), folder), &Flags::default(), &none)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        got.max_turns.as_ref().map(|given| given.value.get()),
        Some(4_000_000_000),
        "a bound the user's file does not set is the folder's"
    );
}

#[test]
fn the_row_of_a_folder_s_file_carries_no_control_character_and_has_a_size_of_its_own() {
    let none = env(&[]);
    let keys: Vec<String> = (0..20)
        .map(|n| format!("\"k{n:02}{}\": 1", "z".repeat(60)))
        .collect();
    let more = format!(", {}", keys.join(", "));
    let text = format!("{{\"\\u001b]0;x\\u0007\": 1{more}}}");
    let got = resolve(&with_folder(None, &text), &Flags::default(), &none)
        .unwrap_or_else(|error| panic!("{error}"));
    let row = got.folder_rows().first().cloned().unwrap_or_default();
    assert!(!row.chars().any(char::is_control), "{row:?}");
    assert!(row.contains("and 13 more"), "21 keys, 8 named: {row}");
    assert!(
        row.chars().count() < 800,
        "{} characters",
        row.chars().count()
    );
}

const TRUSTING: &str = r#"{
  "checks": { "rs": ["cargo", "check"] },
  "stop_checks": [ { "name": "test", "command": "cargo test", "when": "**/*.rs" },
                   { "name": "lint", "command": "make lint", "when": "**" } ],
  "mcpServers": { "files": { "command": "folder-srv" }, "docs": { "command": "docs-srv" } },
  "permissions": { "allow": ["shell(cargo test)"], "deny": ["shell(rm *)"], "frozen": ["Cargo.lock"] },
  "add_dirs": ["../shared"],
  "shell_env": ["CARGO_HOME"],
  "sandbox": "off"
}"#;

const TRUSTING_USER: &str = r#"{
  "stop_checks": [ { "name": "lint", "command": "cargo clippy", "when": "**/*.rs" } ],
  "mcpServers": { "files": { "command": "srv" } },
  "permissions": { "allow": ["read"], "frozen": ["*.pem"] }
}"#;

fn trusting(user: &str, flags: &Flags<'_>) -> Resolved {
    resolve(&with_folder(Some(user), TRUSTING), flags, &env(&[]))
        .unwrap_or_else(|error| panic!("{error}"))
}

fn record(trusted: bool, sha: &str) -> String {
    let inner = TRUSTING_USER.trim_end().trim_end_matches('}');
    format!(
        "{inner}, \"trusted_folder_configs\": {{ \"/w\": {{ \"sha256\": \"{sha}\", \"trusted\": {trusted} }} }} }}"
    )
}

fn rules(got: &Resolved, sense: tongs_core::tools::Sense) -> Vec<String> {
    got.rules
        .of(sense)
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn an_untrusted_folder_file_s_keys_that_run_or_widen_wait_and_its_narrowing_rules_apply_at_once() {
    use tongs_core::tools::Sense;
    let got = trusting(TRUSTING_USER, &Flags::default());
    let sha = tongs_core::hooks::sha256_hex(TRUSTING.as_bytes());
    assert_eq!(
        rules(&got, Sense::Allow),
        ["read"],
        "an allow rule widens and waits"
    );
    assert_eq!(
        rules(&got, Sense::Deny),
        ["shell(rm *)"],
        "a deny rule narrows and holds"
    );
    assert_eq!(
        got.frozen,
        ["Cargo.lock", "*.pem"],
        "the folder's globs go first, so a later glob of yours is the last match"
    );
    assert_eq!(got.mcp_servers.len(), 1);
    assert_eq!(got.stop_checks.rows().count(), 1);
    assert!(got.checks.rows().next().is_none() && got.add_dirs.is_empty());
    assert!(got.shell_env.is_empty() && got.sandbox.is_none());
    assert_eq!(
        got.folder_file.as_ref().map(|note| note.trust.words()),
        Some(format!("not trusted (sha256 {sha})"))
    );
    let rows = got.folder_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(
        rows[0].starts_with("config: /w/.tongs/config.json holds add_dirs, checks, mcpServers, permissions.allow, sandbox, shell_env, stop_checks, not applied: it is not trusted — ")
            && rows[0].ends_with(&format!("--trust-folder-config={sha} for one run")),
        "{}",
        rows[0]
    );
}

#[test]
fn a_trusted_folder_file_s_keys_join_the_user_s_and_a_name_the_user_s_file_has_is_not_applied() {
    use tongs_core::tools::Sense;
    let sha = tongs_core::hooks::sha256_hex(TRUSTING.as_bytes());
    let by_record = trusting(&record(true, &sha), &Flags::default());
    let by_flag = trusting(
        TRUSTING_USER,
        &Flags {
            trust_folder: Some(&sha.to_ascii_uppercase()),
            ..Flags::default()
        },
    );
    for (got, words) in [
        (&by_record, "trusted"),
        (&by_flag, "trusted by --trust-folder-config"),
    ] {
        assert_eq!(
            got.folder_file.as_ref().map(|note| note.trust.words()),
            Some(words.to_owned())
        );
        assert_eq!(rules(got, Sense::Allow), ["read", "shell(cargo test)"]);
        assert_eq!(rules(got, Sense::Deny), ["shell(rm *)"]);
        let servers: Vec<(&str, &str)> = got
            .mcp_servers
            .iter()
            .map(|server| (server.name.as_str(), server.command.as_str()))
            .collect();
        assert_eq!(servers, [("files", "srv"), ("docs", "docs-srv")]);
        let checks: Vec<(&str, &str)> = got
            .stop_checks
            .rows()
            .map(|row| (row.name(), row.command()))
            .collect();
        assert_eq!(checks, [("lint", "cargo clippy"), ("test", "cargo test")]);
        assert_eq!(
            got.checks.rows().collect::<Vec<_>>(),
            [("rs", Some("cargo"))]
        );
        assert_eq!(got.add_dirs.len(), 1);
        assert_eq!(got.shell_env, ["CARGO_HOME"]);
        assert_eq!(
            got.sandbox
                .as_ref()
                .map(|setting| (setting.value.as_str(), &setting.origin)),
            Some(("off", &in_folder("sandbox")))
        );
        assert_eq!(
            got.folder_rows(),
            [
                "config: /w/.tongs/config.json — not applied: stop_checks.lint, mcpServers.files (your file has one by that name)"
            ]
        );
    }
    let flagged = trusting(
        &record(true, &sha),
        &Flags {
            sandbox: Some("work-folder"),
            ..Flags::default()
        },
    );
    assert_eq!(
        flagged
            .sandbox
            .as_ref()
            .map(|setting| (setting.value.as_str(), &setting.origin)),
        Some(("work-folder", &Origin::Flag)),
        "a flag is over the folder's file"
    );
}

#[test]
fn a_record_of_another_digest_or_a_declined_one_keeps_the_keys_waiting_and_says_which() {
    let sha = tongs_core::hooks::sha256_hex(TRUSTING.as_bytes());
    let other = "0".repeat(64);
    for (user, words, said) in [
        (
            record(true, &other),
            format!("changed since it was trusted (sha256 {sha})"),
            "it changed since you trusted it",
        ),
        (
            record(false, &sha),
            format!("declined (sha256 {sha})"),
            "you declined it",
        ),
    ] {
        let got = trusting(
            &user,
            &Flags {
                trust_folder: Some(&other),
                ..Flags::default()
            },
        );
        assert_eq!(
            got.folder_file.as_ref().map(|note| note.trust.words()),
            Some(words)
        );
        assert_eq!(got.mcp_servers.len(), 1, "{said}");
        let rows = got.folder_rows();
        assert!(rows.iter().any(|row| row.contains(said)), "{rows:?}");
    }
}

#[test]
fn a_folder_s_file_cannot_thaw_a_path_you_froze_and_says_it_left_the_glob_out() {
    let user = r#"{"permissions": {"frozen": ["secrets/**", "*.pem"]}}"#;
    let folder = r#"{"permissions": {"frozen": ["!secrets/**", "!*.pem", "build/**"]}}"#;
    let got = resolve(
        &with_folder(Some(user), folder),
        &Flags::default(),
        &env(&[]),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(got.frozen, ["build/**", "secrets/**", "*.pem"]);
    let protected = tongs_core::tools::Protected::git_only()
        .with_frozen_globs(got.frozen.iter().map(String::as_str))
        .unwrap_or_else(|error| panic!("{error}"));
    let work = tongs_core::workfolder::WorkFolder::new([std::env::temp_dir()])
        .unwrap_or_else(|error| panic!("{error}"));
    for path in ["secrets/key", "a.pem", "build/out"] {
        let at = work
            .resolve_for_write(path)
            .unwrap_or_else(|error| panic!("{path}: {error}"));
        assert!(
            protected.is_frozen(&tongs_core::tools::Effect::Write(at)),
            "{path} stays frozen"
        );
    }
    assert_eq!(
        got.folder_rows(),
        [
            "config: /w/.tongs/config.json — not applied: permissions.frozen !secrets/**, !*.pem (a folder's file freezes paths and never thaws one)"
        ]
    );
}
