use tongs_tui::{Show, ShowKey};

use super::{Kind, Listed, chat_text, every_key, kind_of, path_of, settable};
use crate::config::{SHOW, TOP};

#[test]
fn every_key_the_file_takes_has_a_kind_and_every_kind_names_a_key_the_file_takes() {
    let table: Vec<&str> = every_key().into_iter().map(|(name, _)| name).collect();
    for name in TOP.names() {
        assert!(
            table.contains(&name),
            "`{name}` is a key of the file and has no kind in KEYS: a key without a kind has no `tongs config set`, no \
             `/set` answer and no row the parity tests hold"
        );
    }
    for name in SHOW.names() {
        assert!(
            table.contains(&format!("show.{name}").as_str()),
            "`show.{name}` is a key of the file and has no row in ShowKey's table"
        );
    }
    for choice in ShowKey::ALL {
        assert!(
            SHOW.names().contains(&choice.word()),
            "`{}` is a row of ShowKey's table and the file takes no such key",
            choice.path()
        );
    }
    for name in &table {
        let top = name.split('.').next().unwrap_or_default();
        assert!(
            TOP.names().contains(&top),
            "`{name}` is in KEYS but the file takes no key `{top}`"
        );
    }
}

#[test]
fn a_show_choice_is_known_by_its_bare_name_and_by_its_path() {
    for choice in ShowKey::ALL {
        let path = format!("show.{}", choice.word());
        assert_eq!(kind_of(choice.word()), Some(Kind::Shown(choice)));
        assert_eq!(kind_of(&path), Some(Kind::Shown(choice)));
        assert_eq!(path_of(choice.word()), path);
        assert_eq!(path_of(&path), path);
    }
    assert_eq!(kind_of("nothing"), None);
}

#[test]
fn set_takes_a_show_choice_and_refuses_every_other_key_by_name_with_its_reason() {
    for choice in ShowKey::ALL {
        assert_eq!(settable(choice.word()), Ok(choice));
    }
    let said = |key: &str| settable(key).unwrap_err();
    let (reason, next) = said("theme");
    assert!(
        reason.contains("`theme` is read when the chat starts"),
        "{reason}"
    );
    assert!(next.contains("tongs config set theme VALUE"), "{next}");
    let (reason, next) = said("memory");
    assert!(
        reason.contains("`memory` changes what the session sends or does"),
        "{reason}"
    );
    assert!(next.contains("start a chat with its flag"), "{next}");
    let (reason, _) = said("max_turns");
    assert!(
        reason.contains("`max_turns` changes what the session"),
        "{reason}"
    );
    let (reason, next) = said("engines");
    assert!(
        reason.contains("`engines` holds several values"),
        "{reason}"
    );
    assert!(next.contains("edit the config file"), "{next}");
    let (reason, next) = said("colour");
    assert!(
        reason.contains("`colour` is not a setting /set takes"),
        "{reason}"
    );
    assert!(
        next.contains(&ShowKey::ALL.map(ShowKey::word).join(", ")),
        "an unknown key is answered with the keys it takes: {next}"
    );
    let (reason, next) = said("engines.glm.context");
    assert!(
        reason.contains("`engines.glm.context` changes what the session"),
        "engine keys are session keys: {reason}"
    );
    assert!(
        next.contains("tongs config set engines.glm.context VALUE"),
        "refusal points to tongs config set: {next}"
    );
    let (reason, _) = said("engines.glm");
    assert!(
        reason.contains("`engines.glm` holds several values"),
        "an engine entry as a whole is structured: {reason}"
    );
}

#[test]
fn the_chat_lists_each_setting_with_its_source_and_names_this_chat_for_what_set_changed() {
    let entries = vec![
        Listed {
            key: "memory",
            value: "off".to_owned(),
            source: Some("flag".to_owned()),
        },
        Listed {
            key: "show.speed",
            value: "all".to_owned(),
            source: None,
        },
        Listed {
            key: "show.meter",
            value: "true".to_owned(),
            source: Some("show.meter".to_owned()),
        },
    ];
    let made = Show::default().set(ShowKey::Speed, "off").unwrap();
    assert_eq!(
        chat_text(&entries, made, &[ShowKey::Speed]),
        "memory off  (flag)\nshow.speed off  (this chat)\nshow.meter false  (show.meter)\n",
        "a setting set by a flag says flag; one `/set` changed says this chat and its new value; one the file set says its \
         key; the value of a show choice is what the chat draws now (the entry's own words are the start's)"
    );
    assert_eq!(
        chat_text(&entries, Show::default(), &[]),
        "memory off  (flag)\nshow.speed all  (default)\nshow.meter false  (show.meter)\n",
        "a setting nothing set says default"
    );
}
