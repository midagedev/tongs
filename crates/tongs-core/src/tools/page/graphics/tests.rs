use super::{Found, Graphics, Memory};

#[test]
fn the_looks_of_a_run_share_what_the_first_found() {
    let memory = Memory::new();
    let other = memory.clone();
    assert_eq!(other.get(), Found::Untried);
    memory.set(Found::Software);
    assert_eq!(other.get(), Found::Software, "a clone reads the same value");
    other.set(Found::Card);
    assert_eq!(memory.get(), Found::Card);
    assert_eq!(
        Memory::new(),
        Memory::new(),
        "seats compare by what they found"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_look_asks_for_the_card_only_while_the_setting_is_on_and_the_run_has_not_found_software() {
    assert!(Graphics::Card.asks(Found::Untried));
    assert!(Graphics::Card.asks(Found::Card));
    assert!(
        !Graphics::Card.asks(Found::Software),
        "software was found: not asked again"
    );
    assert!(!Graphics::Software.asks(Found::Untried));
    assert!(!Graphics::Software.asks(Found::Card));
}

#[cfg(not(target_os = "linux"))]
#[test]
fn a_look_off_linux_never_asks_for_the_card() {
    assert!(!Graphics::Card.asks(Found::Untried));
}

#[test]
fn a_seat_asks_for_nothing_until_the_host_says_so() {
    assert_eq!(Graphics::default(), Graphics::Software);
}

#[test]
fn the_nodes_listed_are_device_nodes_of_the_dri_folder_and_the_nvidia_driver_and_nothing_else() {
    use std::path::{Path, PathBuf};

    let found = [
        ("null", true),
        ("tty", true),
        ("dri", false),
        ("dri/card0", true),
        ("dri/renderD128", true),
        ("dri/by-path", false),
        ("dri/by-path/pci-0000:01:00.0-card", false),
        ("dri/not-a-node", false),
        ("nvidiactl", true),
        ("nvidia0", true),
        ("nvidia-uvm", true),
        ("nvidia-caps", false),
        ("nvidia-caps/nvidia-cap1", true),
        ("nvidia-link", false),
        ("fb0", true),
        ("sda", true),
    ]
    .map(|(path, is_node)| (PathBuf::from(path), is_node));
    assert_eq!(
        super::nodes(Path::new("/dev/"), found),
        [
            "/dev/dri/card0",
            "/dev/dri/renderD128",
            "/dev/nvidia-uvm",
            "/dev/nvidia0",
            "/dev/nvidiactl"
        ]
        .map(PathBuf::from),
        "node by node in a fixed order: no folder, no link, no disk, framebuffer or terminal, nothing two folders down"
    );
    assert!(super::nodes(Path::new("/dev/"), [(PathBuf::from("null"), true)]).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn a_look_asks_for_the_card_when_the_setting_is_on_and_a_node_was_found_or_nothing_confines_it() {
    use std::path::PathBuf;

    use super::{Plan, plan};
    use crate::tools::page::report::{Card, NotUsed};

    let nodes = || vec![PathBuf::from("/dev/dri/renderD128")];
    assert_eq!(
        plan(Graphics::Card, Found::Untried, true, nodes),
        Plan {
            asks: true,
            devices: nodes(),
            card: Card::NotAsked
        }
    );
    assert!(
        plan(Graphics::Card, Found::Card, true, nodes).asks,
        "a run that found the card keeps asking"
    );
    assert_eq!(
        plan(Graphics::Card, Found::Untried, false, Vec::new),
        Plan {
            asks: true,
            devices: Vec::new(),
            card: Card::NotAsked
        },
        "nothing confines the browser: it needs no node"
    );
    assert_eq!(
        plan(Graphics::Card, Found::Untried, true, Vec::new),
        Plan {
            asks: false,
            devices: Vec::new(),
            card: Card::NotUsed(NotUsed::NoNode)
        },
        "confined and no node found: not asked, and the report says why"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_look_that_does_not_ask_lists_no_node() {
    use super::{Plan, plan};
    use crate::tools::page::report::Card;

    for (graphics, found) in [
        (Graphics::Software, Found::Untried),
        (Graphics::Software, Found::Card),
        (Graphics::Card, Found::Software),
    ] {
        let looked = plan(graphics, found, true, || {
            panic!("a look that does not ask does not even read the device folder")
        });
        assert_eq!(
            looked,
            Plan {
                asks: false,
                devices: Vec::new(),
                card: Card::NotAsked
            },
            "{graphics:?} {found:?}"
        );
    }
}
