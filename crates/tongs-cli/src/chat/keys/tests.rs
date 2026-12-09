use tongs_tui::{Key, KeyCode, Mods};

use super::{Facts, Route, route};

const IDLE: Facts = Facts {
    asking: false,
    running: false,
    cancelling: false,
};
const RUNNING: Facts = Facts {
    asking: false,
    running: true,
    cancelling: false,
};
const ASKING: Facts = Facts {
    asking: true,
    running: true,
    cancelling: false,
};
const CANCELLING: Facts = Facts {
    asking: false,
    running: true,
    cancelling: true,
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
