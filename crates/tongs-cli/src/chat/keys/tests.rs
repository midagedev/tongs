use tongs_tui::{Key, KeyCode, Mods};

use super::{Facts, Route, Turn, overlay_after, route, writes};

const IDLE: Facts = Facts {
    overlay: false,
    asking: false,
    turn: Turn::Idle,
};
const RUNNING: Facts = Facts {
    overlay: false,
    asking: false,
    turn: Turn::Running,
};
const ASKING: Facts = Facts {
    overlay: false,
    asking: true,
    turn: Turn::Running,
};
const CANCELLING: Facts = Facts {
    overlay: false,
    asking: false,
    turn: Turn::Cancelling,
};

fn enter() -> Key {
    Key::plain(KeyCode::Enter)
}

fn esc() -> Key {
    Key::plain(KeyCode::Esc)
}

fn ctrl_c() -> Key {
    Key::ctrl('c')
}

fn alt_enter() -> Key {
    Key {
        code: KeyCode::Enter,
        mods: Mods {
            alt: true,
            ..Mods::default()
        },
    }
}

#[test]
fn an_open_prompt_takes_its_keys_before_the_turns_cancel() {
    assert_eq!(
        route(Key::char('a'), ASKING),
        Route::Always,
        "a: allow always"
    );
    assert_eq!(route(Key::char('A'), ASKING), Route::Always, "A as well");
    for key in [
        Key::char('y'),
        Key::char('n'),
        enter(),
        esc(),
        ctrl_c(),
        Key::char('x'),
    ] {
        assert_eq!(
            route(key, ASKING),
            Route::Ui(key),
            "{key:?} goes to the prompt, not to the running turn"
        );
    }
    assert_eq!(
        route(Key::ctrl('a'), ASKING),
        Route::Ui(Key::ctrl('a')),
        "Ctrl-A is not an answer"
    );
}

#[test]
fn a_running_turn_takes_its_cancel_before_the_composer_and_queues_a_send() {
    assert_eq!(route(esc(), RUNNING), Route::Cancel, "Esc cancels");
    assert_eq!(route(ctrl_c(), RUNNING), Route::Cancel, "Ctrl-C cancels");
    assert_eq!(
        route(enter(), RUNNING),
        Route::Queue,
        "Enter queues the composer's text"
    );
    for key in [
        Key::char('a'),
        alt_enter(),
        Key::ctrl('j'),
        Key::ctrl('d'),
        Key::plain(KeyCode::Backspace),
    ] {
        assert_eq!(
            route(key, RUNNING),
            Route::Ui(key),
            "{key:?} types in the composer"
        );
    }
}

#[test]
fn a_second_ctrl_c_while_the_cancel_lands_quits_whatever_is_open() {
    assert_eq!(
        route(ctrl_c(), CANCELLING),
        Route::Quit,
        "the second Ctrl-C quits"
    );
    assert_eq!(
        route(
            ctrl_c(),
            Facts {
                asking: true,
                ..CANCELLING
            }
        ),
        Route::Quit,
        "even with a prompt still on screen"
    );
    assert_eq!(
        route(esc(), CANCELLING),
        Route::Cancel,
        "Esc only cancels again"
    );
}

#[test]
fn with_no_run_on_every_key_is_the_composers() {
    for key in [enter(), esc(), ctrl_c(), Key::ctrl('d'), Key::char('a')] {
        assert_eq!(
            route(key, IDLE),
            Route::Ui(key),
            "{key:?} goes to the composer"
        );
    }
}

#[test]
fn the_open_tree_takes_every_key_before_the_prompt_and_the_cancel() {
    let open = Facts {
        overlay: true,
        ..ASKING
    };
    for key in [enter(), esc(), Key::char('y'), Key::char('a'), ctrl_c()] {
        assert_eq!(
            route(key, open),
            Route::Ui(key),
            "{key:?} is the overlay's, not the prompt's or the cancel's"
        );
    }
    assert_eq!(
        route(Key::char('r'), open),
        Route::Retry,
        "r retries the answer at the node"
    );
    assert_eq!(
        route(Key::char('r'), IDLE),
        Route::Ui(Key::char('r')),
        "with the tree closed, r is the composer's"
    );
    assert_eq!(
        route(
            ctrl_c(),
            Facts {
                overlay: true,
                ..CANCELLING
            }
        ),
        Route::Quit,
        "a second Ctrl-C still quits"
    );
}

#[test]
fn the_overlay_mirror_follows_the_uis_rule() {
    let ctrl_t = Key::ctrl('t');
    assert!(overlay_after(ctrl_t, false, false, true), "Ctrl-T opens it");
    assert!(
        !overlay_after(ctrl_t, false, false, false),
        "not with no tree to show"
    );
    assert!(
        !overlay_after(ctrl_t, false, true, true),
        "not while a prompt is asked"
    );
    for key in [
        enter(),
        esc(),
        Key::char('q'),
        Key::char('t'),
        Key::char('c'),
        ctrl_t,
    ] {
        assert!(!overlay_after(key, true, false, true), "{key:?} closes it");
    }
    for key in [Key::plain(KeyCode::Up), Key::char('j'), Key::char('r')] {
        assert!(
            overlay_after(key, true, false, true),
            "{key:?} keeps it open"
        );
    }
}

#[test]
fn a_key_that_may_leave_text_is_counted_and_one_that_removes_is_not() {
    for key in [
        Key::char('x'),
        Key::plain(KeyCode::Tab),
        alt_enter(),
        Key::ctrl('j'),
    ] {
        assert!(writes(key), "{key:?} may leave text");
    }
    for key in [
        enter(),
        Key::plain(KeyCode::Backspace),
        Key::ctrl('u'),
        Key::ctrl('t'),
        Key::plain(KeyCode::Up),
    ] {
        assert!(!writes(key), "{key:?} leaves none");
    }
}
