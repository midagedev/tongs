use tongs_tui::{Key, KeyCode, Mods, NodeId};

use super::{Facts, Route, Turn, route};

const IDLE: Facts = Facts {
    tree: None,
    turn: Turn::Idle,
};
const RUNNING: Facts = Facts {
    tree: None,
    turn: Turn::Running,
};
const CANCELLING: Facts = Facts {
    tree: None,
    turn: Turn::Cancelling,
};
const TREE: Facts = Facts {
    tree: Some(NodeId(4)),
    turn: Turn::Idle,
};

/// The keys a person presses most, each plain or with a modifier.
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
        tree: Some(NodeId(1)),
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
    assert_eq!(route(Key::char('r'), TREE), Route::Retry(NodeId(4)));
    assert_eq!(route(Key::char('R'), TREE), Route::Retry(NodeId(4)));
    let running = Facts {
        turn: Turn::Running,
        ..TREE
    };
    assert_eq!(
        route(Key::char('r'), running),
        Route::Retry(NodeId(4)),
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
