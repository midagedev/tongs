#![cfg(test)]
//! The sight a session gets: what the host configured for the engine and what the engine's server declared, read when
//! the session starts and when it is opened (the vision design §d). The truth table itself is `Sight::decide`'s unit
//! test; here is that the harness feeds it both inputs, for the engine the session runs on.

use tongs_core::sight::{Declared, Route, Sight, SightSource};

use super::support::{Step, rig};

/// A configuration, a declaration, and the sight a session gets from the two.
struct Case {
    configured: Option<bool>,
    declared: Option<bool>,
    want: fn(Sight) -> bool,
    row: &'static str,
}

#[tokio::test]
async fn a_session_takes_its_sight_from_the_config_and_the_servers_declaration_together() {
    let cases = [
        Case {
            configured: Some(false),
            declared: Some(true),
            want: |sight| sight == Sight::Blind(SightSource::Configured),
            row: "configured false wins over a declaration of vision",
        },
        Case {
            configured: Some(true),
            declared: Some(false),
            want: |sight| {
                sight
                    == Sight::Blind(SightSource::Declared {
                        route: Route::Props,
                    })
            },
            row: "a server that declares none is believed over a configuration of true",
        },
        Case {
            configured: None,
            declared: Some(true),
            want: |sight| sight.sees().is_some(),
            row: "a declaration of vision is enough",
        },
        Case {
            configured: Some(true),
            declared: None,
            want: |sight| sight.sees().is_some(),
            row: "a configuration of true is enough when nothing is declared",
        },
        Case {
            configured: None,
            declared: None,
            want: |sight| sight == Sight::Unknown,
            row: "neither is unknown",
        },
    ];
    for case in cases {
        let mut builder = rig();
        if let Some(vision) = case.configured {
            builder = builder.vision(vision);
        }
        let rig = builder.build(vec![Step::reply(&["Hello."])]);
        if let Some(vision) = case.declared {
            rig.engine.declare(Declared {
                vision,
                route: Route::Props,
            });
        }
        let session = rig
            .harness
            .new_session(tongs_core::run::SessionSpec::new())
            .await
            .unwrap();
        let sight = session.sight().unwrap();
        assert!(
            (case.want)(sight),
            "{}: configured {:?}, declared {:?} gave {sight:?}",
            case.row,
            case.configured,
            case.declared
        );
        let id = session.id();
        drop(session);
        let opened = rig.harness.open_session(&id).await.unwrap();
        assert_eq!(
            opened.sight().unwrap(),
            sight,
            "{}: a session opened again is decided the same way",
            case.row
        );
    }
}
