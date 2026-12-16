use tongs_tui::{Key, KeyCode, Mods, NodeId};

use super::{Facts, KEYS, Picked, Route, TreeKey, Turn, route};

const IDLE: Facts = Facts {
    tree: None,
    turn: Turn::Idle,
    tree_key: TreeKey::Opens,
};
const RUNNING: Facts = Facts {
    tree: None,
    turn: Turn::Running,
    tree_key: TreeKey::Opens,
};
const CANCELLING: Facts = Facts {
    tree: None,
    turn: Turn::Cancelling,
    tree_key: TreeKey::Opens,
};
const TREE: Facts = Facts {
    tree: Some(Picked::Chosen(NodeId(4))),
    turn: Turn::Idle,
    tree_key: TreeKey::Opens,
};

fn keys() -> Vec<Key> {
    let mut keys = vec![
        Key::plain(KeyCode::Enter),
        Key::plain(KeyCode::Esc),
        Key::plain(KeyCode::Up),
        Key::plain(KeyCode::Down),
        Key::plain(KeyCode::Tab),
        Key::ctrl('t'),
        Key::ctrl('d'),
        Key::ctrl('y'),
        Key::ctrl('j'),
    ];
    for c in ['y', 'a', 'n', 'e', 'q', 'x', ' '] {
        keys.push(Key::char(c));
    }
    keys
}

#[test]
fn a_second_ctrl_c_while_the_cancel_lands_quits_whatever_is_open() {
    assert_eq!(route(Key::ctrl('c'), CANCELLING), Route::Quit);
    let open = Facts {
        tree: Some(Picked::Here(NodeId(1))),
        ..CANCELLING
    };
    assert_eq!(route(Key::ctrl('c'), open), Route::Quit, "the tree too");
    assert_eq!(
        route(Key::ctrl('c'), RUNNING),
        Route::Ui,
        "the first Ctrl-C is the UI's stop"
    );
    assert_eq!(
        route(Key::ctrl('c'), IDLE),
        Route::Ui,
        "with no run, the UI clears or quits"
    );
    assert_eq!(
        route(Key::plain(KeyCode::Esc), CANCELLING),
        Route::Ui,
        "Esc is not a quit"
    );
}

#[test]
fn r_in_the_open_tree_retries_the_node_it_has_selected() {
    assert_eq!(
        route(Key::char('r'), TREE),
        Route::Retry(Picked::Chosen(NodeId(4)))
    );
    assert_eq!(
        route(Key::char('R'), TREE),
        Route::Retry(Picked::Chosen(NodeId(4)))
    );
    let here = Facts {
        tree: Some(Picked::Here(NodeId(2))),
        ..TREE
    };
    assert_eq!(
        route(Key::char('r'), here),
        Route::Retry(Picked::Here(NodeId(2))),
        "a selection left where the tree opened goes as it is: the retry reads it as where the conversation is"
    );
    let running = Facts {
        turn: Turn::Running,
        ..TREE
    };
    assert_eq!(
        route(Key::char('r'), running),
        Route::Retry(Picked::Chosen(NodeId(4))),
        "a run on is the retry's to refuse"
    );
    let alt = Key {
        code: KeyCode::Char('r'),
        mods: Mods {
            alt: true,
            ..Mods::default()
        },
    };
    assert_eq!(route(alt, TREE), Route::Ui, "Alt-r is not r");
    assert_eq!(route(Key::ctrl('r'), TREE), Route::Ui, "nor is Ctrl-R");
}

#[test]
fn r_with_no_tree_open_is_the_uis_whatever_else_is_open() {
    for facts in [IDLE, RUNNING, CANCELLING] {
        assert_eq!(
            route(Key::char('r'), facts),
            Route::Ui,
            "an r typed into the composer, or at an approval card: {facts:?}"
        );
    }
}

#[test]
fn every_other_key_goes_to_the_ui() {
    for facts in [IDLE, RUNNING, CANCELLING, TREE] {
        for key in keys() {
            assert_eq!(route(key, facts), Route::Ui, "{key:?} with {facts:?}");
        }
    }
}

#[test]
fn ctrl_t_with_no_tree_read_and_its_read_failed_is_the_chat_s_and_only_ctrl_t() {
    let unread = Facts {
        tree_key: TreeKey::Unread,
        ..IDLE
    };
    assert_eq!(route(Key::ctrl('t'), unread), Route::Unread);
    for key in keys() {
        let routed = route(key, unread);
        let want = if key == Key::ctrl('t') {
            Route::Unread
        } else {
            Route::Ui
        };
        assert_eq!(routed, want, "{key:?}");
    }
    assert_eq!(
        route(Key::ctrl('t'), IDLE),
        Route::Ui,
        "a tree read, or one being read, opens"
    );
}

#[test]
fn the_key_list_of_help_says_what_the_two_quit_keys_and_the_question_mark_do() {
    let row = |keys: &str| {
        KEYS.iter()
            .find(|(named, _)| *named == keys)
            .map_or("", |(_, what)| *what)
    };
    let ctrl_c = row("Ctrl-C");
    assert!(
        ctrl_c.contains("Ctrl-C again to quit")
            && ctrl_c.contains("a second within a second quits")
            && ctrl_c.contains("clear the text")
            && ctrl_c.contains("close an open menu or view")
            && ctrl_c.contains("while a stop lands"),
        "Ctrl-C's row is every rule of the key: {ctrl_c:?}"
    );
    assert!(
        row("Ctrl-D").contains("empty composer"),
        "{:?}",
        row("Ctrl-D")
    );
    let question = row("?");
    assert!(
        question.contains("keys") && question.contains("`exit`") && question.contains("`help`"),
        "the `?` row names the key card and the bare words: {question:?}"
    );
}
