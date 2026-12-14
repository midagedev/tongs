#![cfg(test)]

use std::sync::Arc;

use tongs_core::run::SessionSpec;
use tongs_core::store::Store;

use super::support::rig;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement: it starts processes for as long as it runs"]
async fn the_race_between_a_drop_and_a_command_being_started_is_measured_and_the_open_survives_it()
{
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};

    use tongs_core::store::{DirStore, Holder};

    const ROUNDS: usize = 500;
    let dir = super::support::TempDir::new("close-loop");
    let store = Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)));
    let rig = rig().store(store as Arc<dyn Store>).build(vec![]);
    let stop = Arc::new(AtomicBool::new(false));
    let spawners: Vec<_> = (0..2)
        .map(|_| {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut started = 0_u64;
                while !stop.load(Ordering::Relaxed) {
                    if Command::new("true")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok()
                    {
                        started += 1;
                    }
                }
                started
            })
        })
        .collect();

    let mut failed = 0_usize;
    for _ in 0..ROUNDS {
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        let id = session.id();
        drop(session);
        match rig.harness.open_session(&id).await {
            Ok(session) => drop(session),
            Err(_held) => failed += 1,
        }
    }
    stop.store(true, Ordering::Relaxed);
    let started: u64 = spawners.into_iter().map(|t| t.join().unwrap_or(0)).sum();
    println!("rounds {ROUNDS}, processes started meanwhile {started}: reopens refused {failed}");
    assert_eq!(failed, 0, "an open straight after a drop is never refused");
}
