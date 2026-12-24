//! A reader pays for packs no index file names only when it needs one of them.
//!
//! What a killed push leaves is packs without an index file (and no snapshot).
//! Readers used to download every such pack in full before answering anything.
//! They now open with the plain index and adopt only after an index miss.
//!
//! "Did this run adopt?" is observed with the survey rendezvous: the adopting
//! open writes `reached` into `CHAT_STASHER_TEST_HOLD_OPEN_AFTER_SURVEY`, after
//! it has downloaded and verified the unindexed packs.

#[path = "../src/test_support.rs"]
mod test_support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use chat_stasher::store::{self, BackupStore, StageWriter, StoreConfig};
use rustic_core::repofile::MasterKey;

struct Archive {
    dir: tempfile::TempDir,
    mk: MasterKey,
}

impl Archive {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive {
            dir,
            mk: MasterKey::new(),
        };
        store::persist_key_file(&archive.cfg(), &archive.mk).unwrap();
        fs::write(
            archive.dir.path().join("registry.json"),
            r#"{"schema_version":1,"generated":"synthetic","harnesses":[]}"#,
        )
        .unwrap();
        archive
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn cfg(&self) -> StoreConfig {
        StoreConfig {
            repo_root: self.repo().to_string_lossy().into_owned(),
            key_file: self.dir.path().join("repo.key"),
            connections: 1,
            options: BTreeMap::new(),
            cache_dir: None,
            no_cache: true,
        }
    }

    /// One new shard of `session`, then a whole push of that machine's stage.
    fn push(&self, machine: &str, session: &str) {
        let stage = self.dir.path().join(format!("stage-{machine}"));
        let lines: Vec<String> = (0..20)
            .map(|i| format!("{{\"session\":\"{session}\",\"i\":{i}}}"))
            .collect();
        store::write_sealed_shard(StageWriter::Collect, &stage, machine, session, &lines).unwrap();
        BackupStore::new(self.cfg(), machine.to_string())
            .push(&stage, &self.mk)
            .unwrap();
    }

    fn files(&self, sub: &str) -> BTreeSet<PathBuf> {
        fn walk(dir: &Path, out: &mut BTreeSet<PathBuf>) {
            for entry in fs::read_dir(dir).into_iter().flatten() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.insert(path);
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(&self.repo().join(sub), &mut out);
        out
    }

    /// A push whose index file is lost. With `keep_snapshot` false this is a
    /// killed push: packs and nothing that refers to them. With it true, the
    /// snapshot depends on packs no index names. Returns the new packs.
    fn unindexed_push(
        &self,
        machine: &str,
        session: &str,
        keep_snapshot: bool,
    ) -> BTreeSet<PathBuf> {
        let (index, snapshots, data) = (
            self.files("index"),
            self.files("snapshots"),
            self.files("data"),
        );
        self.push(machine, session);
        for path in self.files("index").difference(&index) {
            fs::remove_file(path).unwrap();
        }
        if !keep_snapshot {
            for path in self.files("snapshots").difference(&snapshots) {
                fs::remove_file(path).unwrap();
            }
        }
        self.files("data").difference(&data).cloned().collect()
    }

    /// Run the product and say whether it adopted the unindexed packs.
    fn run(&self, args: &[&str]) -> (i32, String, bool) {
        let home = self.dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let rendezvous = tempfile::tempdir().unwrap();
        fs::write(rendezvous.path().join("go"), b"").unwrap();
        let key = self.cfg().key_file;
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_chat-stasher"))
            .args(args)
            .arg("--repo")
            .arg(self.repo())
            .arg("--key-file")
            .arg(key)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env(
                test_support::RUSTIC_CACHE_DIR_ENV,
                test_support::rustic_cache_root(&home),
            )
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_DATA_HOME", self.dir.path().join("data"))
            .env("XDG_STATE_HOME", self.dir.path().join("state"))
            .env("XDG_CACHE_HOME", self.dir.path().join("cache"))
            .env(
                "CHAT_STASHER_REGISTRY",
                self.dir.path().join("registry.json"),
            )
            .env(
                "CHAT_STASHER_TEST_HOLD_OPEN_AFTER_SURVEY",
                rendezvous.path(),
            )
            .env("CHAT_STASHER_TEST_INDEX_RACE_WAIT_MS", "1")
            .env_remove("RUSTIC_REPO")
            .env_remove("RUSTIC_KEY_FILE")
            .output()
            .unwrap();
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (
            out.status.code().unwrap_or(-1),
            all,
            rendezvous.path().join("reached").exists(),
        )
    }

    fn read(&self, machine: &str, session: &str) -> (i32, String, bool) {
        self.run(&["read", "--machine", machine, "--session", session])
    }
}

const OLD: &str = "claude-code.older";
const NEW: &str = "claude-code.newer";

/// L1: after a killed push, reading a session it never touched downloads none
/// of the packs it left.
#[test]
fn a_killed_push_costs_a_read_of_an_older_session_no_pack_bytes() {
    let archive = Archive::new();
    archive.push("m", OLD);
    assert!(!archive.unindexed_push("m", NEW, false).is_empty());

    let (code, out, adopted) = archive.read("m", OLD);
    assert_eq!(code, 0, "{out}");
    assert!(!adopted, "the unindexed packs were downloaded: {out}");
}

/// L1: twenty such pushes, none needed by any snapshot, cost read, search and
/// export nothing.
#[test]
fn twenty_unindexed_pushes_nothing_depends_on_cost_readers_no_pack_bytes() {
    let archive = Archive::new();
    archive.push("m", OLD);
    for n in 0..20 {
        archive.unindexed_push("m", &format!("claude-code.lost-{n:02}"), false);
    }
    let out_dir = archive.dir.path().join("export");
    let out_dir = out_dir.to_str().unwrap();
    for args in [
        vec!["read", "--machine", "m", "--session", OLD],
        vec!["search"],
        vec!["export", "--session", OLD, "--out", out_dir],
    ] {
        let (code, out, adopted) = archive.run(&args);
        assert_eq!(code, 0, "{args:?}: {out}");
        assert!(!adopted, "{args:?} downloaded unindexed packs: {out}");
    }
}

/// L1: a snapshot that needs an unindexed pack is still read, and the run says
/// why it is slow.
#[test]
fn a_snapshot_depending_on_an_unindexed_pack_is_still_read() {
    let archive = Archive::new();
    archive.push("m", OLD);
    archive.unindexed_push("m", NEW, true);

    let (code, out, adopted) = archive.read("m", NEW);
    assert_eq!(code, 0, "{out}");
    assert!(adopted, "{out}");
    assert!(out.contains("[read] slow:"), "{out}");
    assert!(out.contains("bytes, are being downloaded"), "{out}");
}

/// L1: search adopts instead of filing the miss as a finished, unreadable
/// answer.
#[test]
fn a_search_adopts_before_it_calls_a_snapshot_unreadable() {
    let archive = Archive::new();
    archive.push("m", OLD);
    archive.unindexed_push("m", NEW, true);

    let (code, out, adopted) = archive.run(&["search"]);
    assert_eq!(code, 0, "{out}");
    assert!(adopted, "{out}");
    assert!(out.contains("[read] slow:"), "{out}");
    assert!(out.contains("sessions seen: 2"), "{out}");
    assert!(!out.contains("unreadable:"), "{out}");
}

/// L1: the deletion-control loader falls back to an older snapshot when one
/// cannot be listed. An unindexed pack must not let it do that silently, even
/// for another machine than the one being read.
#[test]
fn another_machines_unindexed_newest_snapshot_is_adopted_for_its_control_state() {
    let archive = Archive::new();
    archive.push("a", OLD);
    archive.push("b", OLD);
    archive.unindexed_push("b", NEW, true);

    let (code, out, adopted) = archive.read("a", OLD);
    assert_eq!(code, 0, "{out}");
    assert!(adopted, "{out}");
}

/// L1: a needed pack that does not verify leaves the read unfinished, exit 3,
/// and never "not there".
#[test]
fn a_read_that_cannot_adopt_what_it_needs_does_not_finish() {
    let archive = Archive::new();
    archive.push("m", OLD);
    for pack in archive.unindexed_push("m", NEW, true) {
        let mut bytes = fs::read(&pack).unwrap();
        bytes[0] ^= 0xff;
        let mut permissions = fs::metadata(&pack).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&pack, permissions).unwrap();
        fs::write(&pack, bytes).unwrap();
    }

    let (code, out, _) = archive.read("m", NEW);
    assert_eq!(code, 3, "{out}");
    assert!(!out.contains("holds no shards"), "{out}");
}

/// L1: verify never reports a clean archive without naming the packs it did not
/// examine.
#[test]
fn verify_names_the_packs_it_did_not_examine() {
    let archive = Archive::new();
    archive.push("m", OLD);
    let lost = archive.unindexed_push("m", NEW, false).len();

    let (_, out, _) = archive.run(&["verify", "--level", "l1"]);
    let result = out
        .lines()
        .find(|line| line.contains("RESULT"))
        .unwrap_or_default();
    assert!(
        result.contains(&format!(
            "{lost} pack(s) that no index names were not examined"
        )),
        "{out}"
    );
}
