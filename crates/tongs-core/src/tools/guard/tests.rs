use super::*;

#[test]
fn the_words_a_card_says_are_these_texts() {
    assert_eq!(
        Guard::Git.words(),
        "protected: .git",
        "git guard wording matches card"
    );
    assert_eq!(
        Guard::Config.words(),
        "protected: tongs config",
        "config guard wording matches card"
    );
    assert_eq!(
        Guard::State.words(),
        "protected: tongs state",
        "state guard wording matches card"
    );
}

#[test]
fn a_chat_with_nothing_placed_protects_git_only() {
    let none = Protected::git_only();
    assert_eq!(none, Protected::default(), "the default is the same value");
    assert_eq!(none.config, None, "no config file is placed");
    assert_eq!(none.state, None, "no state directory is placed");
    assert!(
        none.git.is_empty(),
        "no `.git` link or file is read for a target"
    );
}
