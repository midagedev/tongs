#![cfg(test)]
//! The fact store (design §4.2, M1): an engine's facts as a fact file, kept by both stores, refused by name when it does
//! not read as that engine's, and merged under the facts a host configures.

#[path = "common/disk.rs"]
mod disk;

use std::sync::Arc;

use disk::{TempDir, lines};
use tongs_core::engine::{EngineId, ModelName};
use tongs_core::entry::FactSource;
use tongs_core::facts::{
    Echo, EngineFacts, FACT_FILE_VERSION, Fact, FactFileError, PastReasoning, PrefillRate, Tenancy,
    ThinkingBudget,
};
use tongs_core::ids::SessionId;
use tongs_core::store::{DirStore, FactStore, Holder, MemStore, Store, StoreError};
use tongs_core::units::Tokens;

/// Every fact set, from three sources.
fn probed() -> EngineFacts {
    let probe = FactSource::Probed {
        requests: 12,
        server_version: "b1234".into(),
    };
    EngineFacts {
        reuse: Some(Fact {
            value: "doubling:256".parse().unwrap(),
            source: probe.clone(),
        }),
        echo: Fact {
            value: Echo {
                short_by: Tokens::new(2),
                past_reasoning: PastReasoning::Dropped,
            },
            source: FactSource::Declared {
                route: "/props".into(),
            },
        },
        tenancy: Fact::configured(Tenancy::Exclusive),
        prefill: Some(Fact {
            value: PrefillRate::per_second(Tokens::new(460)).unwrap(),
            source: probe,
        }),
        budget: Some(Fact::declared(ThinkingBudget::PerRequest, "/props")),
    }
}

fn engine() -> EngineId {
    EngineId {
        backend: "bloomery".into(),
        served_model: ModelName::new("m"),
        fingerprint: "abc".into(),
    }
}

fn other_engine() -> EngineId {
    EngineId {
        fingerprint: "another".into(),
        ..engine()
    }
}

#[test]
fn a_fact_file_reads_back_as_written_and_a_wrong_one_is_refused_by_name() {
    let facts = probed();
    let file = facts.to_file(&engine());
    assert_eq!(file.last(), Some(&b'\n'), "one line");
    assert_eq!(
        EngineFacts::from_file(&file, &engine()),
        Ok(facts),
        "every fact and its source read back"
    );
    let defaults = EngineFacts::default();
    assert_eq!(
        EngineFacts::from_file(&defaults.to_file(&engine()), &engine()),
        Ok(defaults),
        "no reuse fact and no rate read back as none"
    );

    let text = String::from_utf8(file).unwrap();
    let cases = [
        (b"not json".to_vec(), "unreadable"),
        (
            text.replace(&format!("\"v\":{FACT_FILE_VERSION}"), "\"v\":2")
                .into_bytes(),
            "version",
        ),
        (
            text.replace("\"value\":460", "\"value\":0").into_bytes(),
            "zero",
        ),
        (
            text.replace("doubling:256", "doubling:0").into_bytes(),
            "reuse",
        ),
        (
            text.replace(
                "\"source\":\"configured\"",
                "\"source\":\"configured\",\"x\":1",
            )
            .into_bytes(),
            "unreadable",
        ),
        (
            text.replace("\"value\":\"request\"", "\"value\":\"param\"")
                .into_bytes(),
            "budget",
        ),
    ];
    for (bytes, name) in cases {
        let error = EngineFacts::from_file(&bytes, &engine()).unwrap_err();
        let matched = match &error {
            FactFileError::Unreadable { .. } => "unreadable",
            FactFileError::Version { found: 2 } => "version",
            FactFileError::ZeroRate => "zero",
            FactFileError::Reuse { .. } => "reuse",
            FactFileError::Budget { .. } => "budget",
            FactFileError::Version { .. } | FactFileError::OtherEngine { .. } => "other",
        };
        assert_eq!(matched, name, "refused as {name}: {error}");
    }
    assert!(
        matches!(
            EngineFacts::from_file(text.as_bytes(), &other_engine()),
            Err(FactFileError::OtherEngine { found }) if found == engine()
        ),
        "a file about another engine is refused, not read as this one's"
    );
}

#[test]
fn configured_facts_win_over_stored_ones_and_stored_ones_fill_the_rest() {
    let stored = probed();
    let configured = EngineFacts::from_flags(Some("live-append:1"), None).unwrap();
    let merged = configured.over(&stored);
    assert_eq!(
        merged.reuse, configured.reuse,
        "the host's --reuse wins over the probe's"
    );
    assert_eq!(
        merged.echo, configured.echo,
        "and the echo --reuse sets with it"
    );
    assert_eq!(
        merged.tenancy, stored.tenancy,
        "a fact the host left at its default is the store's"
    );
    assert_eq!(
        merged.prefill, stored.prefill,
        "as is one the host has none of"
    );
    assert_eq!(
        merged.budget, stored.budget,
        "the declared thinking budget is the store's: no flag sets it"
    );
    assert_eq!(
        EngineFacts::default().over(&stored),
        stored,
        "no configured fact: the store's, whole"
    );
}

#[tokio::test]
async fn both_stores_keep_facts_per_engine_and_refuse_a_bad_file() {
    let dir = TempDir::new();
    let on_disk = Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)));
    let in_memory = Arc::new(MemStore::new());
    let stores: [(&str, Arc<dyn FactStore>); 2] = [
        ("DirStore", Arc::clone(&on_disk) as _),
        ("MemStore", Arc::clone(&in_memory) as _),
    ];
    for (name, store) in stores {
        assert_eq!(
            store.read_facts(&engine()).await.unwrap(),
            None,
            "{name}: no file, no facts"
        );
        store.write_facts(&engine(), &probed()).await.unwrap();
        let replaced = EngineFacts::from_flags(Some("whole"), None).unwrap();
        store.write_facts(&other_engine(), &replaced).await.unwrap();
        assert_eq!(
            store.read_facts(&engine()).await.unwrap(),
            Some(probed()),
            "{name}: an engine's facts read back"
        );
        assert_eq!(
            store.read_facts(&other_engine()).await.unwrap(),
            Some(replaced.clone()),
            "{name}: each engine has its own"
        );
        store.write_facts(&engine(), &replaced).await.unwrap();
        assert_eq!(
            store.read_facts(&engine()).await.unwrap(),
            Some(replaced),
            "{name}: a write replaces the file whole"
        );
    }

    in_memory.plant_facts(&engine(), b"{\"v\":1}");
    let error = in_memory.read_facts(&engine()).await.unwrap_err();
    assert!(
        matches!(error, StoreError::BadFacts { .. })
            && error.to_string().starts_with("bad_facts: "),
        "a file that does not read is a named error, never defaults: {error}"
    );

    // On disk: the facts directory is not a session, and a corrupt file is refused by name.
    let id = SessionId::from_bytes([1; 16]);
    // The journal's bytes do not matter to the listing: no entries.
    on_disk.create(&id, &lines(&[])).await.unwrap();
    assert_eq!(
        on_disk.list().await.unwrap(),
        [id],
        "the facts directory is not listed as a session"
    );
    let facts_dir = dir.path().join("sessions").join("facts");
    let mut files: Vec<_> = std::fs::read_dir(&facts_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    assert_eq!(files.len(), 2, "one file an engine, no temporary left");
    for file in &files {
        std::fs::write(file, b"{\"v\":1,").unwrap();
    }
    let error = on_disk.read_facts(&engine()).await.unwrap_err();
    assert!(
        error.to_string().starts_with("bad_facts: ") && error.to_string().contains(" — "),
        "{error}"
    );
}

#[tokio::test]
async fn overlapping_fact_writes_of_one_engine_leave_nothing_and_sweep_what_a_dead_process_left() {
    let dir = TempDir::new();
    let root = dir.path().join("sessions");
    let store = Arc::new(DirStore::new(root.clone(), Holder::fixed(1)));
    store.write_facts(&engine(), &probed()).await.unwrap();
    // What a process that died mid-write left in the facts directory: its own pid and token in the name.
    let facts_dir = root.join("facts");
    let leftover = facts_dir.join(format!(".tmp-4242-{}-0-x.json", Holder::fixed(9).token()));
    std::fs::write(&leftover, b"half").unwrap();
    // Two writes of one engine in one process, one holder: each has a temporary file of its own.
    let replaced = EngineFacts::from_flags(Some("whole"), None).unwrap();
    let (id, original) = (engine(), probed());
    let (first, second) = tokio::join!(
        store.write_facts(&id, &original),
        store.write_facts(&id, &replaced)
    );
    first.unwrap();
    second.unwrap();
    let kept = store.read_facts(&engine()).await.unwrap();
    assert!(
        kept == Some(original) || kept == Some(replaced),
        "the file is one write's, whole: {kept:?}"
    );
    assert!(
        !leftover.exists(),
        "the write that ended last found no write in flight and swept the dead one's file"
    );
    let files: Vec<_> = std::fs::read_dir(&facts_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        files.len(),
        1,
        "one file an engine and no temporary: {files:?}"
    );
}
