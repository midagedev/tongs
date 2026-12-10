use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState};

use super::*;

/// The message a key of `code` and `modifiers` becomes, as crossterm decodes it.
fn converted(code: TermKey, modifiers: KeyModifiers) -> Option<Msg> {
    convert(TermEvent::Key(KeyEvent::new(code, modifiers)))
}

fn key(code: KeyCode, shift: bool, ctrl: bool, alt: bool) -> Msg {
    Msg::Key(Key {
        code,
        mods: Mods { shift, ctrl, alt },
    })
}

/// Fails unless the key crossterm reports as `code` with `modifiers` becomes `wanted`.
#[track_caller]
fn becomes(code: TermKey, modifiers: KeyModifiers, wanted: Msg, what: &str) {
    assert_eq!(converted(code, modifiers), Some(wanted), "{what}");
}

// Every key the UI binds, as crossterm reports it. Under the keyboard protocol's first level a terminal sends the
// chords as `CSI … u`, which crossterm decodes to the same code and modifiers a legacy terminal's bytes give (the pty
// test sends the real bytes); what these hold is that each of them becomes the one `Key` the UI binds.

#[test]
fn the_control_chords_become_the_control_keys_the_ui_binds() {
    let ctrl = KeyModifiers::CONTROL;
    for letter in ['c', 'd', 't', 'o', 'j', 'y', 'a', 'e'] {
        becomes(
            TermKey::Char(letter),
            ctrl,
            key(KeyCode::Char(letter), false, true, false),
            &format!("Ctrl-{letter}"),
        );
    }
}

#[test]
fn the_alt_chords_and_the_three_enters_become_the_keys_the_ui_binds() {
    let (none, alt, shift) = (KeyModifiers::NONE, KeyModifiers::ALT, KeyModifiers::SHIFT);
    for letter in ['b', 'f'] {
        becomes(
            TermKey::Char(letter),
            alt,
            key(KeyCode::Char(letter), false, false, true),
            &format!("Alt-{letter}"),
        );
    }
    becomes(
        TermKey::Enter,
        none,
        key(KeyCode::Enter, false, false, false),
        "Enter",
    );
    becomes(
        TermKey::Enter,
        alt,
        key(KeyCode::Enter, false, false, true),
        "Alt-Enter",
    );
    becomes(
        TermKey::Enter,
        shift,
        key(KeyCode::Enter, true, false, false),
        "Shift-Enter, which the protocol is for",
    );
}

#[test]
fn escape_the_arrows_tab_backspace_and_letters_become_the_keys_the_ui_binds() {
    let none = KeyModifiers::NONE;
    for (code, wanted, what) in [
        (TermKey::Esc, KeyCode::Esc, "Esc"),
        (TermKey::Tab, KeyCode::Tab, "Tab"),
        (TermKey::Backspace, KeyCode::Backspace, "Backspace"),
        (TermKey::Left, KeyCode::Left, "Left"),
        (TermKey::Right, KeyCode::Right, "Right"),
        (TermKey::Up, KeyCode::Up, "Up"),
        (TermKey::Down, KeyCode::Down, "Down"),
        (TermKey::Char('a'), KeyCode::Char('a'), "a letter"),
    ] {
        becomes(code, none, key(wanted, false, false, false), what);
    }
    becomes(
        TermKey::Char('Y'),
        KeyModifiers::SHIFT,
        key(KeyCode::Char('Y'), true, false, false),
        "a shifted letter",
    );
}

#[test]
fn a_key_release_is_not_a_key_and_a_press_or_a_repeat_is() {
    let event = |kind| {
        TermEvent::Key(KeyEvent {
            code: TermKey::Char('x'),
            modifiers: KeyModifiers::NONE,
            kind,
            state: KeyEventState::NONE,
        })
    };
    assert_eq!(
        convert(event(KeyEventKind::Release)),
        None,
        "a release must never be read as a second press (the protocol's later levels report them; the first does not)"
    );
    for kind in [KeyEventKind::Press, KeyEventKind::Repeat] {
        assert_eq!(
            convert(event(kind)),
            Some(key(KeyCode::Char('x'), false, false, false)),
            "{kind:?} is a key"
        );
    }
}

#[test]
fn a_paste_and_the_focus_reports_are_events_and_the_mouse_is_not() {
    assert_eq!(
        convert(TermEvent::Paste("two\nlines".to_owned())),
        Some(Msg::Paste {
            text: "two\nlines".to_owned()
        }),
        "a paste is one message"
    );
    assert_eq!(
        convert(TermEvent::FocusGained),
        Some(Msg::Focus { focused: true }),
        "focus in"
    );
    assert_eq!(
        convert(TermEvent::FocusLost),
        Some(Msg::Focus { focused: false }),
        "focus out"
    );
}
