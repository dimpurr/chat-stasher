//! The session-provenance sidecar grows with the machine, so a collect pass
//! reads it once and writes it once rather than once per session.
//!
//! The fixtures are synthetic `claude-code` files in `tempfile` directories.

use crate::activity::{load_session_provenance, SessionProvenanceBatch, SESSION_PROVENANCE_LOADS};
use crate::collect::{self, CollectReport, DestinationView};
use crate::config::Config;
use crate::models::HarnessSource;
use crate::provenance::{
    append_scan_observation, read_observations, ObservationIndex, SessionProvenance,
};
use crate::scanner;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MACHINE: &str = "fixture-machine";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(sessions: usize) -> Self {
        let dir = tempfile::TempDir::new().unwrap();
        let project = dir.path().join("projects/fixture");
        std::fs::create_dir_all(&project).unwrap();
        for n in 0..sessions {
            std::fs::write(
                project.join(format!("00000000-0000-4000-8000-{n:012}.jsonl")),
                "{\"fixture\":\"synthetic\"}\n",
            )
            .unwrap();
        }
        Fixture { dir }
    }

    fn stage(&self) -> PathBuf {
        self.dir.path().join("stage")
    }

    fn sidecar(&self) -> PathBuf {
        self.stage()
            .join("meta")
            .join(MACHINE)
            .join("session-provenance-v1.jsonl")
    }

    fn collect(&self) -> anyhow::Result<CollectReport> {
        let cell = serde_json::json!({
            "template": "$HOME/.claude/projects",
            "format": "jsonl",
            "confidence": "source-confirmed",
            "source": "synthetic fixture"
        });
        let paths = BTreeMap::from([(scanner::current_platform(), cell)]);
        let registry = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "generated": "synthetic",
            "harnesses": [{"id": "claude-code", "display_name": "synthetic", "paths": paths}]
        }))?;
        let config = Config {
            harness_roots: BTreeMap::from([(
                "claude-code".to_string(),
                self.dir
                    .path()
                    .join("projects")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            ..Config::default()
        };
        let scan = scanner::scan_with_registry(&config, &registry)?;
        collect::collect_scan_report(
            &scan,
            &self.stage(),
            MACHINE,
            &self.dir.path().join("state"),
            20,
            &DestinationView::unreachable("fixture-destination"),
        )
    }
}

fn loads() -> usize {
    SESSION_PROVENANCE_LOADS.with(std::cell::Cell::get)
}

fn rows(stage: &Path) -> usize {
    load_session_provenance(stage, MACHINE).unwrap().len()
}

#[test]
fn a_pass_reads_the_sidecar_once_and_an_unchanged_pass_writes_nothing() {
    let fx = Fixture::new(5);
    let before = loads();
    fx.collect().unwrap();
    // Once at the first session, once more to merge at the one write.
    assert_eq!(loads() - before, 2);
    assert_eq!(rows(&fx.stage()), 5);

    let written = std::fs::metadata(fx.sidecar()).unwrap().modified().unwrap();
    let before = loads();
    fx.collect().unwrap();
    assert_eq!(loads() - before, 1);
    assert_eq!(
        std::fs::metadata(fx.sidecar()).unwrap().modified().unwrap(),
        written
    );
}

/// A pass killed before its end leaves sealed shards and neither the sidecar
/// nor the ledger.
#[test]
fn the_next_pass_restores_the_rows_a_killed_pass_never_wrote() {
    let fx = Fixture::new(3);
    fx.collect().unwrap();
    let complete = std::fs::read(fx.sidecar()).unwrap();
    std::fs::remove_file(fx.sidecar()).unwrap();
    std::fs::remove_dir_all(fx.dir.path().join("state")).unwrap();

    fx.collect().unwrap();
    assert_eq!(std::fs::read(fx.sidecar()).unwrap(), complete);
}

#[test]
fn a_malformed_sidecar_stops_the_pass_and_is_left_alone() {
    let fx = Fixture::new(2);
    std::fs::create_dir_all(fx.sidecar().parent().unwrap()).unwrap();
    std::fs::write(fx.sidecar(), b"not json\n").unwrap();

    let error = fx.collect().unwrap_err();
    assert!(format!("{error:#}").contains("parse session provenance line 1"));
    assert_eq!(std::fs::read(fx.sidecar()).unwrap(), b"not json\n");
}

#[test]
fn two_writers_of_one_stage_keep_each_others_rows() {
    let stage = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(stage.path()).unwrap();
    let mut first = SessionProvenanceBatch::new(stage.path(), MACHINE);
    let mut second = SessionProvenanceBatch::new(stage.path(), MACHINE);
    let source = Path::new("projects/fixture/session.jsonl");
    first
        .record("one", HarnessSource::ClaudeCode, source)
        .unwrap();
    second
        .record("two", HarnessSource::ClaudeCode, source)
        .unwrap();
    first.flush().unwrap();
    second.flush().unwrap();
    assert_eq!(rows(stage.path()), 2);
}

#[test]
fn scan_observations_are_read_once_until_another_writer_appends() {
    let stage = tempfile::TempDir::new().unwrap();
    let dir = crate::store::session_shard_dir(stage.path(), MACHINE, "claude-code.one").join("000");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(crate::store::shard_filename(1)), b"abc").unwrap();
    // SHA-256 of "abc".
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let seen_on = |surface: &str| SessionProvenance {
        surface: vec![surface.to_string()],
        ..SessionProvenance::default()
    };
    let mut index = ObservationIndex::default();
    let append = |index: &mut ObservationIndex, surface: &str| {
        index
            .append(
                stage.path(),
                MACHINE,
                "claude-code.one",
                &seen_on(surface),
                1,
                sha,
            )
            .unwrap();
    };
    append(&mut index, "cli");
    append(&mut index, "cli");
    append(&mut index, "ide");
    assert_eq!(index.loads, 0, "what this index wrote is not read back");

    append_scan_observation(
        stage.path(),
        MACHINE,
        "claude-code.one",
        &seen_on("web"),
        1,
        sha,
    )
    .unwrap();
    append(&mut index, "web");
    assert_eq!(index.loads, 1);
    assert_eq!(read_observations(stage.path(), MACHINE).unwrap().len(), 3);
}
