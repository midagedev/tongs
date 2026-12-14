use std::sync::Arc;

use tongs_core::tools::{AllPermit, ModeSeat};
use tongs_tui::SandboxShown;

use super::*;

fn told(shown: Option<SandboxShown>) -> Rig {
    let mut rig = Rig::new();
    rig.chat.modes(Arc::new(ModeSeat::new(AllPermit::Withheld)));
    if let Some(shown) = shown {
        rig.chat.sandbox(shown);
    }
    rig.chat.open(opening(Began::New));
    drop(rig.prompts());
    rig
}

fn rule(text: &str) -> Vec<&str> {
    text.lines().filter(|line| line.contains('─')).collect()
}

#[test]
fn a_sandbox_the_machine_could_not_give_is_named_on_the_rule_beside_the_mode() {
    let mut rig = told(Some(SandboxShown::Unconfined {
        reason: "sandbox_kernel_too_old".to_owned(),
    }));
    let text = rig.draw();
    assert!(
        rule(&text)
            .iter()
            .any(|line| line.contains("no sandbox: sandbox_kernel_too_old · mode ask")),
        "the rule names it:\n{text}"
    );
}

#[test]
fn a_refused_sandbox_is_named_as_refused() {
    let mut rig = told(Some(SandboxShown::Refused {
        reason: "sandbox_nested".to_owned(),
    }));
    let text = rig.draw();
    assert!(
        rule(&text)
            .iter()
            .any(|line| line.contains("sandbox refused: sandbox_nested · mode ask")),
        "{text}"
    );
}

#[test]
fn a_sandbox_that_works_or_was_asked_off_says_nothing_on_the_rule() {
    for shown in [None, Some(SandboxShown::Quiet)] {
        let mut rig = told(shown);
        let text = rig.draw();
        assert!(
            !text.contains("sandbox"),
            "nothing of it on screen:\n{text}"
        );
    }
}
