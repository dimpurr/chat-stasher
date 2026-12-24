//! ADR-067 D3–D5: the candidate cut-off, the sequence-number proof and the
//! locked, recorded reclaim. Local repositories in temp directories, synthetic
//! lines; the kill tests re-run this test binary as the child they kill.

use super::{tests_support, *};
use crate::reclaimstate::{self, StageRecord, StageRecordRead};
use crate::stagepolicy::stage_id;
use rustic_core::repofile::MasterKey;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

const MACHINE: &str = "m-locked";
const CHILD_ENV: &str = "CHAT_STASHER_TEST_RECLAIM_CHILD";
const SESSIONS: [&str; 2] = ["s-one", "s-two"];
const SHORT: LockTiming = LockTiming {
    wait: Duration::from_millis(60),
    poll: Duration::from_millis(10),
};

struct Rig {
    root: PathBuf,
}

impl Rig {
    fn stage(&self) -> PathBuf {
        self.root.join("stage")
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn id(&self) -> String {
        stage_id(&self.stage()).unwrap()
    }

    fn cfg(&self) -> StoreConfig {
        StoreConfig {
            repo_root: self.root.join("repo").to_string_lossy().into_owned(),
            key_file: self.root.join("key.json"),
            connections: 1,
            options: BTreeMap::new(),
            cache_dir: None,
            no_cache: true,
        }
    }

    fn destinations(&self) -> Vec<NamedStore> {
        vec![NamedStore {
            name: "d".to_string(),
            cfg: self.cfg(),
            health: DestinationHealth::Healthy,
        }]
    }

    fn seal(&self, session: &str, text: &str) {
        store::write_sealed_shard(
            store::StageWriter::Collect,
            &self.stage(),
            MACHINE,
            session,
            &[format!("{{\"line\":\"{text}\"}}")],
        )
        .unwrap();
    }

    /// Two sessions, both pushed.
    fn new(root: &Path) -> Rig {
        let rig = Rig {
            root: root.to_path_buf(),
        };
        for session in SESSIONS {
            rig.seal(session, session);
        }
        let mk = MasterKey::new();
        store::persist_key_file(&rig.cfg(), &mk).unwrap();
        rig.push();
        rig
    }

    fn push(&self) {
        let mk = store::load_key_file(&self.cfg()).unwrap();
        BackupStore::new(self.cfg(), MACHINE.to_string())
            .push(&self.stage(), &mk)
            .unwrap();
    }

    fn shards(&self) -> usize {
        SESSIONS
            .iter()
            .map(|session| {
                store::sealed_shard_entries(&store::session_shard_dir(
                    &self.stage(),
                    MACHINE,
                    session,
                ))
                .unwrap()
                .len()
            })
            .sum()
    }

    fn run(&self) -> Result<LockedRun, NotStarted> {
        let destinations = self.destinations();
        let state = self.state();
        let stage = self.stage();
        reclaim_stage_locked(LockedRequest {
            stage: &stage,
            destinations: &destinations,
            apply: true,
            mirror: None,
            state_dir: &state,
            legacy_owner: None,
            sealed_before: None,
            timing: SHORT,
            still_due: None,
            now_unix: None,
        })
    }

    fn record(&self) -> StageRecord {
        match reclaimstate::load_stage(&self.state(), &self.id(), None) {
            StageRecordRead::Present(record) => record,
            other => panic!("expected a record, got {other:?}"),
        }
    }
}

fn set_modified(path: &Path, to: SystemTime) {
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(to)
        .unwrap();
}

fn shard_path(stage: &Path, session: &str, seq: u64) -> PathBuf {
    store::sealed_shard_entries(&store::session_shard_dir(stage, MACHINE, session))
        .unwrap()
        .into_iter()
        .find(|(n, _)| *n == seq)
        .unwrap()
        .1
}

#[test]
fn sessions_sealed_after_the_push_started_are_left_for_next_time() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let now = SystemTime::now();
    let push_started = now - Duration::from_secs(100);
    for session in SESSIONS {
        set_modified(
            &shard_path(&rig.stage(), session, 1),
            now - Duration::from_secs(1000),
        );
    }
    // One session sealed since, never pushed: it must not block the others.
    rig.seal("s-new", "unpushed");
    // One dated ahead of the clock.
    rig.seal("s-future", "ahead");
    set_modified(
        &shard_path(&rig.stage(), "s-future", 1),
        now + Duration::from_secs(1000),
    );
    let destinations = rig.destinations();
    let options = || ReclaimOptions {
        now: Some(SystemTime::now()),
        sealed_before: Some(push_started),
        before_delete: None,
    };
    let report = reclaim_stage_with(&rig.stage(), &destinations, true, None, options()).unwrap();
    assert!(!report.blocked(), "{:?}", report.blocked);
    assert_eq!(report.reclaimed.len(), 2);
    assert_eq!((report.recent_sessions, report.already_reclaimed), (2, 0));
    assert_eq!(rig.shards(), 0);
    for session in ["s-new", "s-future"] {
        assert!(shard_path(&rig.stage(), session, 1).is_file());
    }

    // Without the cut-off they are candidates again, and all or nothing.
    let report = reclaim_stage(&rig.stage(), &destinations, true, None).unwrap();
    assert!(report.blocked());
    assert!(shard_path(&rig.stage(), "s-new", 1).is_file());
}

#[test]
fn a_candidate_the_archive_lacks_still_blocks_everything() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    rig.seal("s-old-unpushed", "never pushed");
    let old = SystemTime::now() - Duration::from_secs(1000);
    set_modified(&shard_path(&rig.stage(), "s-old-unpushed", 1), old);
    let report = reclaim_stage_with(
        &rig.stage(),
        &rig.destinations(),
        true,
        None,
        ReclaimOptions {
            now: Some(SystemTime::now()),
            sealed_before: Some(SystemTime::now()),
            before_delete: None,
        },
    )
    .unwrap();
    assert!(report.blocked());
    assert_eq!(rig.shards(), 2);
}

#[test]
fn the_same_bytes_under_another_sequence_number_are_not_proof() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let shard = shard_path(&rig.stage(), "s-one", 1);
    fs::rename(&shard, shard.with_file_name("000002.jsonl")).unwrap();
    let report = reclaim_stage(&rig.stage(), &rig.destinations(), true, None).unwrap();
    assert!(
        matches!(
            report.blocked.first().map(|b| &b.kind),
            Some(BlockedKind::TripleMismatch)
        ),
        "{:?}",
        report.blocked
    );
    assert_eq!(rig.shards(), 2);
}

#[test]
fn a_stage_in_use_defers_and_the_next_run_reclaims() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let writer = stagelock::lock_stage_shared(&rig.state(), &rig.id()).unwrap();
    let run = rig.run().unwrap();
    assert_eq!(run.outcome, StageOutcome::Deferred);
    assert!(run.report.unwrap().reclaimed.is_empty());
    // The run still holds the reclaim lock until it is gone.
    drop(run.reclaim_lock);
    assert_eq!(rig.shards(), 2);
    let record = rig.record();
    assert_eq!(
        (record.consecutive_blocked, record.last_applied_ok_unix),
        (0, None)
    );
    drop(writer);
    assert_eq!(rig.run().unwrap().outcome, StageOutcome::Ok);
    assert!(rig.record().last_attempt.unwrap().duration_ms.is_some());
    assert_eq!(rig.shards(), 0);
}

#[test]
fn a_second_reclaim_says_so_and_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let first = stagelock::try_reclaim_lock(&rig.state(), &rig.id())
        .unwrap()
        .unwrap();
    assert!(matches!(rig.run(), Err(NotStarted::Busy)));
    assert_eq!(rig.shards(), 2);
    drop(first);
    assert_eq!(rig.run().unwrap().outcome, StageOutcome::Ok);
}

#[test]
fn a_lock_that_cannot_be_taken_deletes_nothing() {
    for lock in ["reclaim", "stage"] {
        let dir = tempfile::tempdir().unwrap();
        let rig = Rig::new(dir.path());
        fs::create_dir_all(rig.state().join(format!("{lock}-{}.lock", rig.id()))).unwrap();
        match rig.run() {
            Err(NotStarted::Cannot(_)) => assert_eq!(lock, "reclaim"),
            Ok(run) => {
                assert_eq!(lock, "stage");
                assert_eq!(run.outcome, StageOutcome::Refused);
                assert!(run.not_deleted.is_some());
            }
            Err(other) => panic!("{other:?}"),
        }
        assert_eq!(rig.shards(), 2, "{lock}");
    }
}

#[test]
fn a_destination_left_out_is_owed_before_the_first_delete() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let mut destinations = rig.destinations();
    destinations.push(NamedStore {
        name: "behind".to_string(),
        cfg: rig.cfg(),
        health: DestinationHealth::Lagging,
    });
    let (state, id) = (rig.state(), rig.id());
    let seen = std::rc::Rc::new(std::cell::Cell::new(false));
    let saw = seen.clone();
    tests_support::set_before_session_delete(Some(Box::new(move |_, _| {
        let StageRecordRead::Present(record) = reclaimstate::load_stage(&state, &id, None) else {
            panic!("no record before the delete");
        };
        assert!(record.skipped_destinations.contains("behind"));
        saw.set(true);
    })));
    let stage = rig.stage();
    let state_dir = rig.state();
    let run = reclaim_stage_locked(LockedRequest {
        stage: &stage,
        destinations: &destinations,
        apply: true,
        mirror: None,
        state_dir: &state_dir,
        legacy_owner: None,
        sealed_before: None,
        timing: SHORT,
        still_due: None,
        now_unix: None,
    })
    .unwrap();
    tests_support::set_before_session_delete(None);
    assert_eq!(run.outcome, StageOutcome::Ok);
    assert!(seen.get());
    // A later successful reclaim does not settle it.
    assert!(rig.record().skipped_destinations.contains("behind"));
}

#[test]
fn a_panic_between_two_deletes_releases_the_locks() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let mut deletes = 0;
    tests_support::set_before_session_delete(Some(Box::new(move |_, _| {
        deletes += 1;
        assert!(deletes < 2, "synthetic panic");
    })));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rig.run().is_ok()));
    tests_support::set_before_session_delete(None);
    assert!(panicked.is_err());
    assert_eq!(rig.shards(), 1);
    assert_eq!(rig.record().last_attempt.unwrap().outcome, None);
    assert!(stagelock::try_reclaim_lock(&rig.state(), &rig.id())
        .unwrap()
        .is_some());
    assert!(
        stagelock::lock_stage_exclusive_with(&rig.state(), &rig.id(), SHORT)
            .unwrap()
            .is_some()
    );
}

/// Run only as the child of the two tests below.
#[test]
fn killed_reclaim_child() {
    let Some(spec) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    let spec = spec.to_string_lossy().into_owned();
    let (point, root) = spec.split_once(':').unwrap();
    let rig = Rig {
        root: PathBuf::from(root),
    };
    let hold = || {
        println!("HELD");
        std::thread::sleep(Duration::from_secs(60));
    };
    if point == "mark" {
        tests_support::set_after_mark(Some(Box::new(hold)));
    } else {
        let mut deletes = 0;
        tests_support::set_before_session_delete(Some(Box::new(move |_, _| {
            deletes += 1;
            if deletes == 2 {
                hold();
            }
        })));
    }
    rig.run().unwrap();
}

fn kill_at(point: &str, rig: &Rig) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "stagereclaim::locked_tests::killed_reclaim_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, format!("{point}:{}", rig.root.display()))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let held = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .any(|line| line.unwrap().contains("HELD"));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(held, "the child never reached `{point}`");
}

#[test]
fn killed_between_the_mark_and_the_proof() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    kill_at("mark", &rig);
    assert_eq!(rig.shards(), 2);
    let attempt = rig.record().last_attempt.unwrap();
    assert_eq!((attempt.outcome, attempt.finished_at_unix), (None, None));
    // The kernel released the locks; the unfinished attempt joins the streak.
    assert_eq!(rig.run().unwrap().outcome, StageOutcome::Ok);
    assert_eq!(rig.shards(), 0);
}

#[test]
fn killed_between_two_deletes_the_next_run_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    kill_at("delete", &rig);
    assert_eq!(rig.shards(), 1);
    assert_eq!(rig.record().last_attempt.unwrap().outcome, None);
    assert_eq!(rig.run().unwrap().outcome, StageOutcome::Ok);
    assert_eq!(rig.shards(), 0);
    // Nothing was lost: both sessions are still in the archive.
    let mk = store::load_key_file(&rig.cfg()).unwrap();
    let archived = BackupStore::new(rig.cfg(), MACHINE.to_string())
        .read_latest_per_machine(&mk)
        .unwrap();
    assert_eq!(archived.machines[0].sessions.len(), 2);
}

/// Two passes that both found it due: the second asks again under the lock.
#[test]
fn a_run_no_longer_due_once_it_holds_the_lock_deletes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let destinations = rig.destinations();
    let (state, stage) = (rig.state(), rig.stage());
    let run = reclaim_stage_locked(LockedRequest {
        stage: &stage,
        destinations: &destinations,
        apply: true,
        mirror: None,
        state_dir: &state,
        legacy_owner: None,
        sealed_before: None,
        timing: SHORT,
        still_due: Some(&|_| false),
        now_unix: None,
    });
    assert!(matches!(run, Err(NotStarted::NotDue)));
    assert_eq!(rig.shards(), 2);
}
