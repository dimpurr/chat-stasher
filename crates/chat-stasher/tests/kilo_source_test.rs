//! Kilo is a fork of opencode: same tables, same reader, its own source id.
//!
//! Pinned here on synthetic databases against the shipped registry entries:
//! the two stores share one stage and state directory without disturbing each
//! other, and a Kilo body is never labelled or rendered as opencode.

use chat_stasher::activity;
use chat_stasher::collect::{self, CollectReport, DestinationView};
use chat_stasher::config::Config;
use chat_stasher::destdiag::DestinationHealth;
use chat_stasher::normalize;
use chat_stasher::scanner::{self, ScanReport};
use chat_stasher::stagereclaim::{self, NamedStore};
use chat_stasher::store::{self, BackupStore, StoreConfig};
use rusqlite::Connection;
use rustic_core::repofile::MasterKey;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const MACHINE: &str = "fixture-machine";
/// The same native ids in both stores, as a database copied from opencode has.
const NATIVE: &str = "ses_shared";
const OPENCODE: &str = "opencode.fixture-machine.ses_shared";
const KILO: &str = "kilo.fixture-machine.ses_shared";

fn create_store(db: &Path, text: &str) {
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(
        "CREATE TABLE session (id TEXT PRIMARY KEY, time_created INTEGER NOT NULL,
             time_updated INTEGER NOT NULL, title TEXT);
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
             time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);
         CREATE TABLE part (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
             message_id TEXT NOT NULL, time_created INTEGER NOT NULL,
             time_updated INTEGER NOT NULL, data TEXT NOT NULL);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO session VALUES (?1, 1770000000000, 1770000000000, 'fixture')",
        [NATIVE],
    )
    .unwrap();
    conn.execute(
        r#"INSERT INTO message VALUES ('m1', ?1, 1770000000000, 1770000000000, '{"role":"user"}')"#,
        [NATIVE],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO part VALUES ('p1', ?1, 'm1', 1770000000000, 1770000000000, ?2)",
        [NATIVE, &format!(r#"{{"type":"text","text":"{text}"}}"#)],
    )
    .unwrap();
}

/// Rewrite a row without moving any timestamp: only a full sweep sees it.
fn rewrite_quietly(db: &Path, text: &str) {
    Connection::open(db)
        .unwrap()
        .execute(
            "UPDATE part SET data = ?1 WHERE id = 'p1'",
            [format!(r#"{{"type":"text","text":"{text}"}}"#)],
        )
        .unwrap();
}

struct Fixture {
    _dir: tempfile::TempDir,
    opencode: PathBuf,
    kilo: PathBuf,
    stage: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        // An exported database name would outrank the fixture's paths.
        std::env::remove_var("OPENCODE_DB");
        std::env::remove_var("KILO_DB");
        let dir = tempfile::TempDir::new().unwrap();
        let opencode = dir.path().join("opencode.db");
        let kilo = dir.path().join("kilo.db");
        create_store(&opencode, "synthetic opencode");
        create_store(&kilo, "synthetic kilo");
        let stage = dir.path().join("stage");
        let state = dir.path().join("state");
        Fixture {
            _dir: dir,
            opencode,
            kilo,
            stage,
            state,
        }
    }

    fn scan(&self, ids: &[&str]) -> ScanReport {
        let mut roots = BTreeMap::new();
        for (id, db) in [("opencode", &self.opencode), ("kilo", &self.kilo)] {
            roots.insert(id.to_string(), db.to_string_lossy().into_owned());
        }
        let config = Config {
            harness_roots: roots,
            ..Config::default()
        };
        let mut registry = scanner::load_registry_from_repo().unwrap();
        registry
            .harnesses
            .retain(|harness| ids.contains(&harness.id.as_str()));
        assert_eq!(registry.harnesses.len(), ids.len());
        scanner::scan_with_registry_and_machine(&config, &registry, MACHINE).unwrap()
    }

    fn collect(&self, ids: &[&str], full_sweep: bool) -> CollectReport {
        let report = collect::collect_scan_report_with_relocation(
            &self.scan(ids),
            &self.stage,
            MACHINE,
            &self.state,
            20,
            &DestinationView::unreachable("fixture-destination"),
            None,
            full_sweep,
        )
        .unwrap();
        assert!(report.errors.is_empty());
        report
    }

    fn staged(&self, id: &str) -> String {
        let dir = store::session_shard_dir(&self.stage, MACHINE, id);
        String::from_utf8(store::concat_shards_in_dir(&dir).unwrap()).unwrap()
    }
}

#[test]
fn a_change_in_one_of_two_stores_leaves_the_other_alone() {
    let fixture = Fixture::new();
    let both = ["opencode", "kilo"];
    let first = fixture.collect(&both, false);
    assert_eq!(first.shards_written, 2);
    assert_eq!(first.scanned_opencode_records, 2);
    let opencode = fixture.staged(OPENCODE);
    let kilo = fixture.staged(KILO);
    assert!(opencode.contains("synthetic opencode") && !opencode.contains("synthetic kilo"));
    assert!(kilo.contains("synthetic kilo") && !kilo.contains("synthetic opencode"));
    for id in [OPENCODE, KILO] {
        assert!(
            collect::opencode_record_map_meta_path(&fixture.stage, MACHINE, id)
                .unwrap()
                .exists(),
            "each session keeps its own increment map"
        );
    }

    assert_eq!(fixture.collect(&both, false).shards_written, 0);
    assert_eq!(fixture.collect(&both, true).shards_written, 0);

    // One sweep pass covers both stores and writes only what changed.
    rewrite_quietly(&fixture.kilo, "synthetic kilo rewritten");
    let swept = fixture.collect(&both, true);
    assert_eq!(swept.shards_written, 1);
    assert_eq!(fixture.staged(OPENCODE), opencode);
    assert!(fixture.staged(KILO).contains("synthetic kilo rewritten"));

    rewrite_quietly(&fixture.opencode, "synthetic opencode rewritten");
    let kilo = fixture.staged(KILO);
    assert_eq!(fixture.collect(&both, true).shards_written, 1);
    assert_eq!(fixture.staged(KILO), kilo);
    assert_eq!(fixture.collect(&both, false).shards_written, 0);
}

#[test]
fn collecting_kilo_does_not_change_one_byte_of_opencode() {
    let alone = Fixture::new();
    alone.collect(&["opencode"], false);
    let beside = Fixture::new();
    beside.collect(&["opencode", "kilo"], false);
    assert_eq!(alone.staged(OPENCODE), beside.staged(OPENCODE));
}

#[test]
fn a_kilo_body_is_read_and_labelled_as_kilo() {
    let fixture = Fixture::new();
    fixture.collect(&["kilo"], false);
    let body = fixture.staged(KILO);

    let conversation = normalize::normalize("kilo", &body);
    assert_eq!(conversation.messages.len(), 1);
    let lines: Vec<&str> = body.lines().collect();
    let row = activity::build_row(KILO, MACHINE, "kilo", &lines);
    assert_eq!(row.harness, "kilo");
    assert!(
        row.first_unix.is_some(),
        "kilo times are read like opencode"
    );
    assert!(chat_stasher::opencode_records::harness_is_opencode(KILO));
    assert_eq!(
        chat_stasher::sidecar::infer_harness(KILO).as_deref(),
        Some("kilo")
    );
    fs::remove_file(&fixture.kilo).unwrap();
}

/// The nightly reclaim rebuilds a missing increment map before it deletes a
/// body; Kilo's bodies owe one like opencode's.
#[test]
fn reclaim_rebuilds_a_missing_increment_map_for_kilo() {
    let fixture = Fixture::new();
    fixture.collect(&["kilo"], false);
    let map = collect::opencode_record_map_meta_path(&fixture.stage, MACHINE, KILO).unwrap();
    fs::remove_file(&map).unwrap();

    let cfg = StoreConfig {
        repo_root: fixture
            .kilo
            .with_file_name("repo")
            .to_string_lossy()
            .into_owned(),
        key_file: fixture.kilo.with_file_name("repo.key"),
        connections: 1,
        options: BTreeMap::new(),
        cache_dir: None,
        no_cache: true,
    };
    let key = MasterKey::new();
    store::persist_key_file(&cfg, &key).unwrap();
    BackupStore::new(cfg.clone(), MACHINE.to_string())
        .push(&fixture.stage, &key)
        .unwrap();
    let destination = NamedStore {
        name: "repo".to_string(),
        cfg,
        health: DestinationHealth::Healthy,
    };
    let report = stagereclaim::reclaim_stage(&fixture.stage, &[destination], true, None).unwrap();
    assert!(!report.blocked(), "reclaim blocked: {:?}", report.blocked);
    assert!(map.exists(), "the map is rebuilt before the body goes");
}
