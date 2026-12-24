//! `[harness_extra_roots]`: a second Codex home scanned beside the default one.
//!
//! The contract pinned here, on synthetic trees only and against the shipped
//! registry:
//!
//! - both homes are scanned, and a declared home brings its `sessions/` and
//!   `archived_sessions/`;
//! - a declared home that cannot be measured is unknown, never zero;
//! - one rollout id with different bytes in two places is neither lost nor
//!   merged;
//! - archiving a thread inside the extra home behaves as in the default one.

use chat_stasher::collect::{self, CollectReport, DestinationView};
use chat_stasher::config::{Config, SourceChoice};
use chat_stasher::destdiag::DestinationHealth;
use chat_stasher::scanner::{self, HarnessProbe, ProbeState};
use chat_stasher::stagereclaim::{self, NamedStore};
use chat_stasher::store::{self, BackupStore, StoreConfig};
use rustic_core::repofile::MasterKey;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

static ENV_LOCK: Mutex<()> = Mutex::new(());

const MACHINE: &str = "fixture-machine";
const STEM: &str = "rollout-2026-09-01T10-00-00-019bf00d-0000-7000-8000-00000000000a";
const OTHER: &str = "rollout-2026-09-02T10-00-00-019bf00d-0000-7000-8000-00000000000b";
const THIRD: &str = "rollout-2026-09-03T10-00-00-019bf00d-0000-7000-8000-00000000000c";

fn session_id(stem: &str) -> String {
    format!("codex.{MACHINE}.{stem}")
}

fn line(tag: &str) -> String {
    format!("{{\"type\":\"synthetic\",\"tag\":\"{tag}\"}}\n")
}

struct Fixture {
    _lock: MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    stage: PathBuf,
    state: PathBuf,
    config: Config,
}

impl Fixture {
    fn new() -> Self {
        let lock = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        for name in ["HOME", "USERPROFILE"] {
            std::env::set_var(name, &home);
        }
        for (name, sub) in [
            ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_CACHE_HOME", "cache"),
        ] {
            std::env::set_var(name, home.join(sub));
        }
        std::env::remove_var("CODEX_HOME");
        std::env::remove_var(scanner::REGISTRY_ENV);

        let mut config = Config::default();
        config.sources = Some([("codex".to_string(), SourceChoice::On)].into());
        config.harness_extra_roots.insert(
            "codex".to_string(),
            vec![dir
                .path()
                .join("second-home")
                .to_string_lossy()
                .into_owned()],
        );
        let stage = dir.path().join("stage");
        let state = dir.path().join("collect-state");
        Self {
            _lock: lock,
            dir,
            stage,
            state,
            config,
        }
    }

    fn default_home(&self) -> PathBuf {
        self.dir.path().join("home/.codex")
    }

    fn second_home(&self) -> PathBuf {
        self.dir.path().join("second-home")
    }

    fn collect(&self) -> CollectReport {
        collect::collect(
            &self.config,
            &self.stage,
            MACHINE,
            &self.state,
            20,
            &DestinationView::unreachable("fixture-destination"),
        )
        .unwrap()
    }

    fn codex_probe(&self) -> (HarnessProbe, Vec<String>) {
        let report = scanner::scan_with_machine(&self.config, MACHINE).unwrap();
        let ids = report
            .records
            .iter()
            .filter(|record| record.id.starts_with("codex."))
            .map(|record| record.id.clone())
            .collect();
        let probe = report
            .probes
            .into_iter()
            .find(|probe| probe.id == "codex")
            .expect("codex probe");
        (probe, ids)
    }

    /// The staged body of one session, its shards concatenated in order.
    fn staged(&self, id: &str) -> String {
        let dir = store::session_shard_dir(&self.stage, MACHINE, id);
        String::from_utf8(store::concat_shards_in_dir(&dir).unwrap()).unwrap()
    }

    /// Every session directory the stage holds for this machine.
    fn staged_ids(&self) -> Vec<String> {
        fs::read_dir(self.stage.join("sessions").join(MACHINE))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }
}

fn rollout(home: &Path, root: &str, stem: &str) -> PathBuf {
    home.join(root)
        .join("2026/09/01")
        .join(format!("{stem}.jsonl"))
}

fn plant(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn a_declared_home_is_scanned_beside_the_default_with_both_directories() {
    let fixture = Fixture::new();
    plant(
        &rollout(&fixture.default_home(), "sessions", STEM),
        &line("default"),
    );
    plant(
        &rollout(&fixture.second_home(), "sessions", OTHER),
        &line("second"),
    );
    plant(
        &rollout(&fixture.second_home(), "archived_sessions", THIRD),
        &line("second-archived"),
    );

    let (probe, ids) = fixture.codex_probe();
    assert_eq!(probe.record_count, Some(3), "note: {}", probe.note);
    assert_eq!(ids.len(), 3);

    let report = fixture.collect();
    assert!(report.errors.is_empty());
    for (stem, tag) in [
        (STEM, "default"),
        (OTHER, "second"),
        (THIRD, "second-archived"),
    ] {
        assert_eq!(fixture.staged(&session_id(stem)), line(tag));
    }
}

#[test]
fn the_exported_codex_home_does_not_capture_a_declared_home() {
    let fixture = Fixture::new();
    let exported = fixture.dir.path().join("exported-home");
    plant(&rollout(&exported, "sessions", STEM), &line("exported"));
    plant(
        &rollout(&fixture.second_home(), "sessions", OTHER),
        &line("second"),
    );
    std::env::set_var("CODEX_HOME", &exported);
    let (probe, _) = fixture.codex_probe();
    std::env::remove_var("CODEX_HOME");
    assert_eq!(probe.record_count, Some(2), "note: {}", probe.note);
}

#[test]
fn a_declared_home_that_cannot_be_measured_is_unknown_not_zero() {
    let fixture = Fixture::new();
    plant(
        &rollout(&fixture.default_home(), "sessions", STEM),
        &line("default"),
    );

    // Missing altogether, then present but holding none of the layout.
    for create in [false, true] {
        if create {
            fs::create_dir_all(fixture.second_home()).unwrap();
        }
        let (probe, _) = fixture.codex_probe();
        assert!(
            probe
                .unverified_roots
                .iter()
                .any(|root| root.id == "extra-1" && root.state == ProbeState::Indeterminate),
            "the unmeasured home must be named beside the count: {}",
            probe.note
        );
        let row = probe
            .source_roots
            .iter()
            .find(|row| row.id == "extra-1")
            .expect("a row for the declared home");
        assert_eq!(row.record_count, None);
    }
}

#[test]
fn diverged_copies_of_one_rollout_are_kept_apart() {
    let fixture = Fixture::new();
    let first = rollout(&fixture.default_home(), "sessions", STEM);
    let second = rollout(&fixture.second_home(), "sessions", STEM);
    let mine = line("shared") + &line("default-branch");
    let theirs = line("shared") + &line("second-branch");
    plant(&first, &mine);
    plant(&second, &theirs);

    let report = fixture.collect();
    assert!(report.errors.is_empty());
    let shared = session_id(STEM);
    assert_eq!(fixture.staged(&shared), mine);
    let fork = fixture
        .staged_ids()
        .into_iter()
        .find(|id| id.starts_with(&format!("{shared}-fork-")))
        .expect("the second branch has its own session");
    assert_eq!(fixture.staged(&fork), theirs);

    assert_eq!(
        fixture.collect().shards_written,
        0,
        "a second pass is quiet"
    );

    // The other branch outlives the first one and keeps its own id, growing.
    fs::remove_file(&first).unwrap();
    let grown = theirs.clone() + &line("more");
    plant(&second, &grown);
    fixture.collect();
    assert_eq!(fixture.staged(&fork), grown);
    assert_eq!(fixture.staged(&shared), mine);
}

#[test]
fn a_stale_copy_adds_nothing_to_the_longer_one() {
    let fixture = Fixture::new();
    // Grown over three passes, so the stage holds it as three shards and no
    // single one of them matches the stale copy.
    let active = rollout(&fixture.default_home(), "sessions", STEM);
    let mut longer = String::new();
    for turn in ["one", "two", "three"] {
        longer += &line(turn);
        plant(&active, &longer);
        fixture.collect();
    }
    plant(
        &rollout(&fixture.second_home(), "sessions", STEM),
        &(line("one") + &line("two")),
    );
    let report = fixture.collect();
    assert_eq!(report.shards_written, 0);
    assert_eq!(fixture.staged(&session_id(STEM)), longer);
}

#[test]
fn archiving_inside_the_declared_home_keeps_one_session_and_one_copy() {
    let fixture = Fixture::new();
    let active = rollout(&fixture.second_home(), "sessions", STEM);
    let archived = rollout(&fixture.second_home(), "archived_sessions", STEM);
    plant(&active, &line("one"));
    fixture.collect();

    for (from, to) in [(&active, &archived), (&archived, &active)] {
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::rename(from, to).unwrap();
        let report = fixture.collect();
        assert!(report.errors.is_empty());
        assert_eq!(report.shards_written, 0, "a move seals nothing");
        assert_eq!(fixture.staged(&session_id(STEM)), line("one"));
        assert_eq!(fixture.staged_ids().len(), 1);
    }
}

impl Fixture {
    /// Every staged session, by id, with its body.
    fn sessions(&self) -> BTreeMap<String, String> {
        self.staged_ids()
            .into_iter()
            .map(|id| {
                let body = self.staged(&id);
                (id, body)
            })
            .collect()
    }

    fn bodies(&self) -> Vec<String> {
        let mut bodies: Vec<String> = self.sessions().into_values().collect();
        bodies.sort();
        bodies
    }

    /// Push the stage to a local repository and reclaim its bodies, as the
    /// scheduled job does.
    fn reclaim(&self) {
        let cfg = StoreConfig {
            repo_root: self.dir.path().join("repo").to_string_lossy().into_owned(),
            key_file: self.dir.path().join("repo.key"),
            connections: 1,
            options: BTreeMap::new(),
            cache_dir: None,
            no_cache: true,
        };
        if !cfg.key_file.exists() {
            store::persist_key_file(&cfg, &MasterKey::new()).unwrap();
        }
        let key = store::load_key_file(&cfg).unwrap();
        BackupStore::new(cfg.clone(), MACHINE.to_string())
            .push(&self.stage, &key)
            .unwrap();
        let destination = NamedStore {
            name: "repo".to_string(),
            cfg,
            health: DestinationHealth::Healthy,
        };
        let report = stagereclaim::reclaim_stage(&self.stage, &[destination], true, None).unwrap();
        assert!(!report.blocked(), "reclaim blocked: {:?}", report.blocked);
    }
}

fn text(tags: &[&str]) -> String {
    tags.iter().map(|tag| line(tag)).collect()
}

fn sorted(mut bodies: Vec<String>) -> Vec<String> {
    bodies.sort();
    bodies
}

#[test]
fn copies_that_diverge_one_after_the_other_never_share_an_id() {
    let fixture = Fixture::new();
    let first = rollout(&fixture.default_home(), "sessions", STEM);
    let second = rollout(&fixture.second_home(), "sessions", STEM);
    plant(&first, &text(&["meta", "common"]));
    plant(&second, &text(&["meta", "common"]));
    fixture.collect();
    plant(&second, &text(&["meta", "common", "extra"]));
    fixture.collect();
    plant(&first, &text(&["meta", "common", "default"]));
    let report = fixture.collect();
    assert!(report.errors.is_empty());

    let shared = session_id(STEM);
    let sessions = fixture.sessions();
    assert_eq!(sessions[&shared], text(&["meta", "common", "extra"]));
    assert_eq!(
        fixture.bodies(),
        sorted(vec![
            text(&["meta", "common", "extra"]),
            text(&["meta", "common", "default"]),
        ])
    );
    assert_eq!(fixture.collect().shards_written, 0);
}

#[test]
fn the_copy_left_behind_does_not_append_to_the_one_that_went_ahead() {
    let fixture = Fixture::new();
    let first = rollout(&fixture.default_home(), "sessions", STEM);
    let second = rollout(&fixture.second_home(), "sessions", STEM);
    plant(&first, &text(&["meta"]));
    plant(&second, &text(&["meta"]));
    fixture.collect();
    plant(&second, &text(&["meta", "extra"]));
    fixture.collect();
    fs::remove_file(&second).unwrap();
    assert_eq!(
        fixture.collect().shards_written,
        0,
        "a stale copy adds nothing"
    );

    plant(&first, &text(&["meta", "default"]));
    fixture.collect();
    assert_eq!(
        fixture.bodies(),
        sorted(vec![text(&["meta", "extra"]), text(&["meta", "default"])])
    );
}

#[test]
fn copies_never_seen_together_are_still_kept_apart() {
    let fixture = Fixture::new();
    let second = rollout(&fixture.second_home(), "sessions", STEM);
    plant(&second, &text(&["meta", "extra"]));
    fixture.collect();
    fs::remove_file(&second).unwrap();
    plant(
        &rollout(&fixture.default_home(), "sessions", STEM),
        &text(&["meta", "default"]),
    );
    fixture.collect();
    assert_eq!(
        fixture.bodies(),
        sorted(vec![text(&["meta", "extra"]), text(&["meta", "default"])])
    );
}

#[test]
fn three_branches_keep_three_names_while_they_grow_move_and_compress() {
    let fixture = Fixture::new();
    let main = rollout(&fixture.default_home(), "sessions", STEM);
    let one = rollout(&fixture.second_home(), "sessions", STEM);
    let two = fixture
        .second_home()
        .join("sessions/2026/09/02")
        .join(format!("{STEM}.jsonl"));
    plant(&main, &text(&["meta", "main"]));
    plant(&one, &text(&["meta", "branch", "one"]));
    plant(&two, &text(&["meta", "branch", "two"]));
    assert!(fixture.collect().errors.is_empty());
    let before = fixture.sessions();
    assert_eq!(
        fixture.bodies(),
        sorted(vec![
            text(&["meta", "main"]),
            text(&["meta", "branch", "one"]),
            text(&["meta", "branch", "two"]),
        ])
    );

    // One branch grows and is archived, another is compressed.
    fs::remove_file(&one).unwrap();
    let archived = rollout(&fixture.second_home(), "archived_sessions", STEM);
    plant(&archived, &text(&["meta", "branch", "one", "more"]));
    fs::remove_file(&two).unwrap();
    let compressed = two.with_extension("jsonl.zst");
    fs::write(
        &compressed,
        zstd::stream::encode_all(text(&["meta", "branch", "two"]).as_bytes(), 0).unwrap(),
    )
    .unwrap();
    assert!(fixture.collect().errors.is_empty());

    let after = fixture.sessions();
    assert_eq!(
        after.keys().collect::<Vec<_>>(),
        before.keys().collect::<Vec<_>>()
    );
    for (id, body) in &before {
        let expected = if *body == text(&["meta", "branch", "one"]) {
            text(&["meta", "branch", "one", "more"])
        } else {
            body.clone()
        };
        assert_eq!(after[id], expected);
    }
}

#[test]
fn copies_that_diverge_after_reclaim_are_placed_by_the_retained_digests() {
    let fixture = Fixture::new();
    let first = rollout(&fixture.default_home(), "sessions", STEM);
    let second = rollout(&fixture.second_home(), "sessions", STEM);
    plant(&first, &text(&["meta"]));
    fixture.collect();
    fixture.reclaim();
    plant(&first, &text(&["meta", "common"]));
    fixture.collect();
    // The second reclaim's summary names only the second shard.
    fixture.reclaim();

    // An identical copy adds nothing.
    plant(&second, &text(&["meta", "common"]));
    assert_eq!(fixture.collect().shards_written, 0);

    plant(&first, &text(&["meta", "common", "default"]));
    plant(&second, &text(&["meta", "common", "extra"]));
    let report = fixture.collect();
    assert!(report.errors.is_empty());
    // The reclaimed id receives one branch's new line only; the other branch
    // is archived whole under its own id.
    let sessions = fixture.sessions();
    assert_eq!(sessions[&session_id(STEM)], line("default"));
    assert_eq!(
        fixture.bodies(),
        sorted(vec![line("default"), text(&["meta", "common", "extra"])])
    );
}

#[test]
fn moving_the_holder_mid_pass_does_not_hand_its_id_to_the_other_branch() {
    let fixture = Fixture::new();
    let holder = rollout(&fixture.second_home(), "sessions", STEM);
    plant(&holder, &text(&["meta", "held"]));
    fixture.collect();
    let scan = scanner::scan_with_machine(&fixture.config, MACHINE).unwrap();
    // After the scan: the holder is archived and another branch turns up
    // where the relocation looks first.
    let archived = rollout(&fixture.second_home(), "archived_sessions", STEM);
    fs::create_dir_all(archived.parent().unwrap()).unwrap();
    fs::rename(&holder, &archived).unwrap();
    plant(
        &rollout(&fixture.default_home(), "sessions", STEM),
        &text(&["meta", "other"]),
    );

    let relocate = |_: &str| Ok(scanner::scan_with_machine(&fixture.config, MACHINE)?);
    let report = collect::collect_scan_report_with_relocation(
        &scan,
        &fixture.stage,
        MACHINE,
        &fixture.state,
        20,
        &DestinationView::unreachable("fixture-destination"),
        Some(&relocate),
        false,
    )
    .unwrap();
    assert!(report.errors.is_empty());
    assert_eq!(
        fixture.staged(&session_id(STEM)),
        text(&["meta", "held"]),
        "the other branch must not be appended to the holder's id"
    );
    fixture.collect();
    assert_eq!(
        fixture.bodies(),
        sorted(vec![text(&["meta", "held"]), text(&["meta", "other"])])
    );
}

#[test]
fn what_cannot_be_proven_is_reported_unread_and_nothing_is_appended() {
    let fixture = Fixture::new();
    let first = rollout(&fixture.default_home(), "sessions", STEM);
    plant(&first, &text(&["meta", "common"]));
    fixture.collect();
    // The sealed bytes are gone and nothing retained their digests.
    let dir = store::session_shard_dir(&fixture.stage, MACHINE, &session_id(STEM));
    for (_, path) in store::sealed_shard_entries(&dir).unwrap() {
        fs::remove_file(path).unwrap();
    }
    plant(&first, &text(&["meta", "common", "default"]));
    plant(
        &rollout(&fixture.second_home(), "sessions", STEM),
        &text(&["meta", "common", "extra"]),
    );
    let report = fixture.collect();
    assert_eq!(report.errors.len(), 2);
    assert_eq!(report.shards_written, 0);
    assert_eq!(fixture.staged_ids().len(), 1);
    assert_eq!(fixture.staged(&session_id(STEM)), "");
}

#[test]
fn a_config_without_the_new_table_still_parses_and_declares_no_extra_home() {
    let config: Config = toml::from_str("[harness_roots]\ncodex = \"/somewhere\"\n").unwrap();
    assert!(config.extra_harness_roots("codex").is_empty());
    let config: Config =
        toml::from_str("[harness_extra_roots]\ncodex = [\"/a\", \"/b\"]\n").unwrap();
    assert_eq!(config.extra_harness_roots("codex").len(), 2);
}
