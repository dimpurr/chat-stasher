//! ADR-067 D2/D3/D6: the automatic step, in process, with everything it judges
//! stated. Local repositories in temp directories, synthetic lines. Whether a
//! repository is off the stage's disk is stated by the test: temp directories
//! share one.

use super::*;
use chat_stasher::reclaimstate::{self, StageOutcome, StageRecord, StageRecordRead};
use chat_stasher::stagelock::{self, LockTiming};
use chat_stasher::stagepolicy::{stage_id, UnitActivity};
use chat_stasher::stagereclaim::{self, NamedStore};
use std::cell::Cell;
use std::time::SystemTime;

const MACHINE: &str = "m-step";
const DAY: u64 = 86_400;

struct Rig {
    dir: tempfile::TempDir,
    retired: Cell<usize>,
    off_disk: Cell<bool>,
}

impl Rig {
    /// A stage holding one pushed session, sealed an hour ago.
    fn new() -> Rig {
        let rig = Rig {
            dir: tempfile::tempdir().unwrap(),
            retired: Cell::new(0),
            off_disk: Cell::new(true),
        };
        rig.seal(&rig.stage(), "s-one");
        rig.push_to("a");
        rig
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn stage(&self) -> PathBuf {
        self.root().join("stage")
    }

    fn state(&self) -> PathBuf {
        self.root().join("state")
    }

    fn id(&self) -> String {
        stage_id(&self.stage()).unwrap()
    }

    fn seal(&self, stage: &Path, session: &str) {
        store::write_sealed_shard(
            store::StageWriter::Collect,
            stage,
            MACHINE,
            session,
            &[format!("{{\"line\":\"{session}\"}}")],
        )
        .unwrap();
        let dir = store::session_shard_dir(stage, MACHINE, session);
        for (_, shard) in store::sealed_shard_entries(&dir).unwrap() {
            fs::OpenOptions::new()
                .write(true)
                .open(shard)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(3600))
                .unwrap();
        }
    }

    fn cfg(&self, name: &str) -> StoreConfig {
        StoreConfig {
            repo_root: self
                .root()
                .join(format!("repo-{name}"))
                .to_string_lossy()
                .into_owned(),
            key_file: self.root().join(format!("key-{name}.json")),
            connections: 1,
            options: BTreeMap::new(),
            cache_dir: None,
            no_cache: true,
        }
    }

    fn push_to(&self, name: &str) {
        let cfg = self.cfg(name);
        let mk = match store::load_key_file(&cfg) {
            Ok(mk) => mk,
            Err(_) => {
                let mk = MasterKey::new();
                store::persist_key_file(&cfg, &mk).unwrap();
                mk
            }
        };
        BackupStore::new(cfg, MACHINE.to_string())
            .push(&self.stage(), &mk)
            .unwrap();
    }

    /// The push record health and the cut-off read.
    fn pushed_at(&self, name: &str, at: u64) {
        chat_stasher::pushstate::record_success_started(
            &self.state(),
            name,
            MACHINE,
            1,
            Some(at),
            at,
        )
        .unwrap();
    }

    fn destination_toml(&self, name: &str) -> String {
        let cfg = self.cfg(name);
        format!(
            "[destinations.{name}]\nrepo = '{}'\nkey_file = '{}'\nno_cache = true\n",
            cfg.repo_root,
            cfg.key_file.display()
        )
    }

    /// `stage` is the body of the `[stage]` table after `path`.
    fn config(&self, stage: &str) -> Config {
        let text = format!(
            "[stage]\npath = '{}'\n{stage}\n{}",
            self.stage().display(),
            self.destination_toml("a")
        );
        toml::from_str(&text).unwrap()
    }

    fn step_on(
        &self,
        config: &Config,
        stage: &Path,
        now: u64,
        units: Vec<WeeklyUnit>,
        scheduler_readable: bool,
    ) -> String {
        let off = |_: &StoreConfig, _: &Path| self.off_disk.get();
        let retire = |_: &Config, _: &Path, _: &str| {
            self.retired.set(self.retired.get() + 1);
            Ok(())
        };
        stage_reclaim_step(
            config,
            stage,
            &ReclaimOverrides::default(),
            &StageStepEnv {
                state_dir: self.state(),
                data_root: self.root().join("data"),
                units,
                scheduler_readable,
                now_unix: Some(now),
                off_this_disk: &off,
                timing: LockTiming {
                    wait: Duration::from_millis(60),
                    poll: Duration::from_millis(10),
                },
                retire_weekly_unit: &retire,
            },
        )
    }

    fn step(&self, config: &Config, now: u64) -> String {
        self.step_on(config, &self.stage(), now, Vec::new(), true)
    }

    /// Eight days of hourly-ish passes, each with a fresh push on record.
    fn passes(&self, config: &Config, units: &[WeeklyUnit], readable: bool) -> Vec<String> {
        let start = unix_now_secs().unwrap();
        (0..5u64)
            .map(|pass| {
                let now = start + pass * 8 * DAY;
                self.pushed_at("a", now - 60);
                self.step_on(config, &self.stage(), now, units.to_vec(), readable)
            })
            .collect()
    }

    /// A stage whose clock started long enough ago that it is due now.
    fn make_due(&self) -> u64 {
        let now = unix_now_secs().unwrap();
        reclaimstate::note_first_seen(&self.state(), &self.id(), None, now - 30 * DAY).unwrap();
        reclaimstate::note_auto(&self.state(), &self.id(), None, now - 30 * DAY).unwrap();
        self.pushed_at("a", now - 60);
        now
    }

    fn shards_in(&self, stage: &Path, session: &str) -> usize {
        store::sealed_shard_entries(&store::session_shard_dir(stage, MACHINE, session))
            .unwrap()
            .len()
    }

    fn shards(&self) -> usize {
        self.shards_in(&self.stage(), "s-one")
    }

    fn record(&self) -> StageRecord {
        match reclaimstate::load_stage(&self.state(), &self.id(), None) {
            StageRecordRead::Present(record) => record,
            other => panic!("expected a record, got {other:?}"),
        }
    }

    fn unit(&self, stage: &Path, activity: UnitActivity, extra: &[&str]) -> WeeklyUnit {
        let mut tokens = vec![
            "chat-stasher".to_string(),
            "reclaim-stage".to_string(),
            "--stage".to_string(),
            stage.display().to_string(),
            "--apply".to_string(),
        ];
        tokens.extend(extra.iter().map(ToString::to_string));
        WeeklyUnit::from_command_tokens("unit", &tokens, activity)
    }

    /// The same config with no `reclaim` key: an upgraded machine.
    fn upgraded(&self) -> Config {
        self.config("")
    }
}

#[test]
fn nothing_is_deleted_on_the_day_the_policy_is_first_seen_and_it_is_when_due() {
    let rig = Rig::new();
    let config = rig.config("reclaim = 'auto'");
    let start = unix_now_secs().unwrap();
    rig.pushed_at("a", start - 60);
    for days in [0, 3, 6] {
        let line = rig.step(&config, start + days * DAY);
        assert!(
            line.starts_with("auto (set in the config) · next due "),
            "{line}"
        );
        assert_eq!(rig.shards(), 1);
    }
    rig.pushed_at("a", start + 8 * DAY - 60);
    let line = rig.step(&config, start + 8 * DAY);
    assert!(line.starts_with("reclaimed 1 session(s)"), "{line}");
    assert_eq!(rig.shards(), 0);
    assert_eq!(
        rig.record().last_attempt.unwrap().outcome,
        Some(StageOutcome::Ok)
    );
}

/// Required by the lead under its own name (acceptance 5).
#[test]
fn upgraded_never_installed_the_weekly_unit_many_due_passes_delete_nothing() {
    let rig = Rig::new();
    for line in rig.passes(&rig.upgraded(), &[], true) {
        assert!(line.starts_with("undecided"), "{line}");
        assert!(line.contains("chat-stasher stage reclaim auto"), "{line}");
    }
    assert_eq!(rig.shards(), 1);
    let record = rig.record();
    assert_eq!(
        (
            record.first_seen_unix,
            record.auto_since_unix,
            record.last_attempt
        ),
        (None, None, None)
    );
    // The control: the same machine deletes once the answer is `auto`.
    rig.passes(&rig.config("reclaim = 'auto'"), &[], true);
    assert_eq!(rig.shards(), 0);
}

#[test]
fn upgrade_matrix_without_consent_deletes_nothing() {
    let rig = Rig::new();
    let other = rig.root().join("other");
    fs::create_dir_all(&other).unwrap();
    let active = rig.unit(&rig.stage(), UnitActivity::Active, &[]);
    let cases: Vec<(&str, Config, Vec<WeeklyUnit>, bool)> = vec![
        (
            "unit for another stage",
            rig.upgraded(),
            vec![rig.unit(&other, UnitActivity::Active, &[])],
            true,
        ),
        (
            "stopped job, file remains",
            rig.upgraded(),
            vec![rig.unit(&rig.stage(), UnitActivity::Inactive, &[])],
            true,
        ),
        (
            "probe failed",
            rig.upgraded(),
            vec![rig.unit(&rig.stage(), UnitActivity::Unknown, &[])],
            true,
        ),
        (
            "unreadable scheduler",
            rig.upgraded(),
            vec![active.clone()],
            false,
        ),
        (
            "off with a unit",
            rig.config("reclaim = 'off'"),
            vec![active.clone()],
            true,
        ),
    ];
    for (name, config, units, readable) in cases {
        rig.passes(&config, &units, readable);
        assert_eq!(rig.shards(), 1, "{name}");
    }
    // A typo, as the loader reports it.
    let mut typo = rig.config("reclaim = 'auto'");
    typo.stage_error = Some("unknown value".to_string());
    for line in rig.passes(&typo, &[active], true) {
        assert!(
            line.starts_with("[stage] unknown value: nothing is reclaimed"),
            "{line}"
        );
    }
    assert_eq!((rig.shards(), rig.retired.get()), (1, 0));
}

#[test]
fn an_answer_for_one_stage_never_deletes_from_another() {
    let rig = Rig::new();
    let other = rig.root().join("copy");
    rig.seal(&other, "s-one");
    let config = rig.config("reclaim = 'auto'");
    let now = rig.make_due();
    let line = rig.step_on(&config, &other, now, Vec::new(), true);
    assert!(line.starts_with("undecided"), "{line}");
    assert_eq!(rig.shards_in(&other, "s-one"), 1);
}

#[test]
fn an_active_weekly_unit_keeps_it_auto_and_is_retired_after_the_first_deletion() {
    let rig = Rig::new();
    let now = rig.make_due();
    let units = vec![rig.unit(&rig.stage(), UnitActivity::Active, &[])];
    let line = rig.step_on(&rig.upgraded(), &rig.stage(), now, units, true);
    assert!(line.contains("removed the weekly reclaim job"), "{line}");
    assert_eq!((rig.shards(), rig.retired.get()), (0, 1));
}

#[test]
fn a_weekly_unit_with_flags_of_its_own_is_left_in_place() {
    let rig = Rig::new();
    let now = rig.make_due();
    let units = vec![rig.unit(&rig.stage(), UnitActivity::Active, &["--connections", "2"])];
    let line = rig.step_on(&rig.upgraded(), &rig.stage(), now, units, true);
    assert!(line.contains("left in place"), "{line}");
    assert_eq!((rig.shards(), rig.retired.get()), (0, 0));
}

#[test]
fn a_repository_on_the_stages_own_disk_waits() {
    let rig = Rig::new();
    let config = rig.config("reclaim = 'auto'");
    let now = rig.make_due();
    rig.off_disk.set(false);
    let line = rig.step(&config, now);
    assert!(
        line.starts_with("[stage] no destination holds a copy off the disk"),
        "{line}"
    );
    assert_eq!(rig.shards(), 1);
    assert_eq!(rig.record().last_attempt, None);
}

#[test]
fn what_counts_as_off_the_stages_disk() {
    let rig = Rig::new();
    let stage = rig.stage();
    let with = |root: &str| StoreConfig {
        repo_root: root.to_string(),
        ..rig.cfg("a")
    };
    #[cfg(unix)]
    assert!(!chat_stasher::stagepolicy::destination_is_off_the_stage_disk(&rig.cfg("a"), &stage));
    for root in [
        "opendal:fs",
        "opendal:memory",
        "rest:http://127.0.0.1:8000/r",
        "/nowhere/at/all",
    ] {
        assert!(
            !chat_stasher::stagepolicy::destination_is_off_the_stage_disk(&with(root), &stage),
            "{root}"
        );
    }
    let mut sftp = with("opendal:sftp");
    assert!(chat_stasher::stagepolicy::destination_is_off_the_stage_disk(&sftp, &stage));
    sftp.options
        .insert("endpoint".to_string(), "ssh://u@localhost:22".to_string());
    assert!(!chat_stasher::stagepolicy::destination_is_off_the_stage_disk(&sftp, &stage));
}

#[test]
fn a_blocked_attempt_deletes_nothing_and_waits_a_day() {
    let rig = Rig::new();
    rig.seal(&rig.stage(), "s-unpushed");
    let config = rig.config("reclaim = 'auto'");
    let now = rig.make_due();
    let line = rig.step(&config, now);
    assert!(line.starts_with("blocked: a not-held"), "{line}");
    assert_eq!(rig.shards(), 1);
    assert_eq!(rig.record().consecutive_blocked, 1);
    let line = rig.step(&config, now + 3600);
    assert!(line.contains("retrying"), "{line}");
    assert_eq!(rig.record().consecutive_blocked, 1);
}

#[test]
fn an_unreachable_destination_deletes_nothing() {
    let rig = Rig::new();
    fs::remove_dir_all(rig.root().join("repo-a")).unwrap();
    let now = rig.make_due();
    let line = rig.step(&rig.config("reclaim = 'auto'"), now);
    assert!(line.starts_with("blocked: a "), "{line}");
    assert_eq!(rig.shards(), 1);
}

#[test]
fn a_stage_in_use_is_retried_on_the_next_pass() {
    let rig = Rig::new();
    let config = rig.config("reclaim = 'auto'");
    let now = rig.make_due();
    let writer = stagelock::lock_stage_shared(&rig.state(), &rig.id()).unwrap();
    let line = rig.step(&config, now);
    assert!(line.starts_with("deferred: "), "{line}");
    assert_eq!(rig.shards(), 1);
    drop(writer);
    let line = rig.step(&config, now + 1);
    assert!(line.starts_with("reclaimed 1 "), "{line}");
}

#[test]
fn a_second_pass_while_one_reclaims_leaves() {
    let rig = Rig::new();
    let now = rig.make_due();
    let held = stagelock::try_reclaim_lock(&rig.state(), &rig.id())
        .unwrap()
        .unwrap();
    let line = rig.step(&rig.config("reclaim = 'auto'"), now);
    assert_eq!(line, "another reclaim of this stage is running");
    assert_eq!(rig.shards(), 1);
    drop(held);
}

#[test]
fn two_stages_keep_separate_records_and_never_touch_each_other() {
    let rig = Rig::new();
    let second = rig.root().join("second");
    rig.seal(&second, "s-two");
    let now = rig.make_due();
    rig.step(&rig.config("reclaim = 'auto'"), now);
    assert_eq!(rig.shards(), 0);
    assert_eq!(rig.shards_in(&second, "s-two"), 1);
    let second_id = stage_id(&second).unwrap();
    assert_ne!(second_id, rig.id());
    assert_eq!(
        reclaimstate::load_stage(&rig.state(), &second_id, None),
        StageRecordRead::Missing
    );
}

#[test]
fn a_skipped_destination_stays_owed_after_it_is_pushed_again() {
    let rig = Rig::new();
    let text = format!(
        "[stage]\npath = '{}'\nreclaim = 'auto'\n{}{}",
        rig.stage().display(),
        rig.destination_toml("a"),
        rig.destination_toml("b")
    );
    let config: Config = toml::from_str(&text).unwrap();
    let now = rig.make_due();
    rig.step(&config, now);
    assert_eq!(rig.shards(), 0);
    assert!(rig.record().skipped_destinations.contains("b"));
    rig.pushed_at("b", now);
    rig.step(&config, now + 1);
    assert!(rig.record().skipped_destinations.contains("b"));
}

#[test]
fn a_stage_over_the_cap_is_named_on_the_line() {
    let rig = Rig::new();
    let config = rig.config("reclaim = 'off'\nwarn_over = '1B'");
    let line = rig.step(&config, unix_now_secs().unwrap());
    assert!(line.contains("warning: the stage holds"), "{line}");
}

#[test]
fn a_weekly_unit_that_cannot_be_retired_is_left_in_place_and_said() {
    let rig = Rig::new();
    let now = rig.make_due();
    let off = |_: &StoreConfig, _: &Path| true;
    let retire = |_: &Config, _: &Path, _: &str| Err("synthetic refusal".to_string());
    let line = stage_reclaim_step(
        &rig.upgraded(),
        &rig.stage(),
        &ReclaimOverrides::default(),
        &StageStepEnv {
            state_dir: rig.state(),
            data_root: rig.root().join("data"),
            units: vec![rig.unit(&rig.stage(), UnitActivity::Active, &[])],
            scheduler_readable: true,
            now_unix: Some(now),
            off_this_disk: &off,
            timing: LockTiming::default(),
            retire_weekly_unit: &retire,
        },
    );
    assert!(
        line.ends_with("the weekly reclaim job is left in place: synthetic refusal"),
        "{line}"
    );
}

const CHILD: &str = "CHAT_STASHER_TEST_RUN_ONCE_CHILD";

/// Run only as the child of the test below: one real `run-once` of this build.
#[test]
fn run_once_child() {
    let Some(stage) = std::env::var_os(CHILD) else {
        return;
    };
    let code = cmd_run_once(
        Path::new(&stage),
        Some(MACHINE.to_string()),
        store::DEFAULT_SHARD_BUCKET_CAP,
        None,
        None,
        None,
        None,
        &[],
        false,
        true,
    );
    println!("\nCHILD_EXIT_SUCCESS={}", code == ExitCode::SUCCESS);
}

#[test]
fn a_panic_in_the_reclaim_step_leaves_the_pass_as_it_was() {
    let mut outcomes = Vec::new();
    for panic in [false, true] {
        let rig = Rig::new();
        let config = rig.root().join("config/chat-stasher");
        fs::create_dir_all(&config).unwrap();
        // One repository named the old way: `run-once` needs no --destination.
        let cfg = rig.cfg("a");
        fs::write(
            config.join("config.toml"),
            format!(
                "push_only_if_changed = false\nrustic_repo = '{}'\nrustic_key_file = '{}'\n\
                 rustic_no_cache = true\n[sources]\n[stage]\npath = '{}'\nreclaim = 'auto'\n",
                cfg.repo_root,
                cfg.key_file.display(),
                rig.stage().display()
            ),
        )
        .unwrap();
        let registry = rig.root().join("registry.json");
        fs::write(
            &registry,
            r#"{"schema_version":1,"generated":"synthetic","harnesses":[]}"#,
        )
        .unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "stage_reclaim_step_tests::run_once_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, rig.stage())
            .env("HOME", rig.root().join("home"))
            .env("USERPROFILE", rig.root().join("home"))
            .env("XDG_CONFIG_HOME", rig.root().join("config"))
            .env("XDG_DATA_HOME", rig.root().join("data"))
            .env("XDG_STATE_HOME", rig.root().join("xdg-state"))
            .env("XDG_CACHE_HOME", rig.root().join("cache"))
            .env(
                test_support::RUSTIC_CACHE_DIR_ENV,
                test_support::rustic_cache_root(rig.root()),
            )
            .env("CHAT_STASHER_REGISTRY", &registry);
        if panic {
            child.env("CHAT_STASHER_TEST_PANIC_IN_RECLAIM_STEP", "1");
        }
        let out = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            stdout.contains("stage reclaim: stopped by an unexpected panic"),
            panic,
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.contains("CHILD_EXIT_SUCCESS=true"), "{stdout}");
        let state = rig.root().join("data/chat-stasher/state");
        let chat_stasher::runstate::RunStateRead::Present(run) =
            chat_stasher::runstate::load(&state)
        else {
            panic!("no run state");
        };
        assert_eq!(rig.shards(), 1);
        outcomes.push((run.outcome, run.failed_step));
    }
    assert_eq!(outcomes[0], outcomes[1]);
    assert_eq!(outcomes[0].0, chat_stasher::runstate::RunOutcome::Completed);
}

/// W5 finding 3: what was reclaimed long ago does not make a delete due the
/// day `auto` is switched back on, also after a hand edit.
#[test]
fn switching_auto_back_on_starts_a_whole_interval() {
    for off in ["reclaim = 'off'", "", "reclaim = 'auto'\nbogus = 1"] {
        let rig = Rig::new();
        let now = rig.make_due();
        rig.step(&rig.config("reclaim = 'auto'"), now);
        assert_eq!(rig.shards(), 0, "the old answer reclaimed");
        rig.seal(&rig.stage(), "s-one");
        rig.push_to("a");
        let month = now + 30 * DAY;
        let mut other = rig.config(if off.contains("bogus") { "" } else { off });
        if off.contains("bogus") {
            other.stage_error = Some("unknown key".to_string());
        }
        rig.pushed_at("a", month - 60);
        rig.step(&other, month);
        let auto = rig.config("reclaim = 'auto'");
        for days in [0, 6] {
            rig.pushed_at("a", month + days * DAY);
            let line = rig.step(&auto, month + 1 + days * DAY);
            assert!(line.contains("switched on"), "{off}: {line}");
            assert_eq!(rig.shards(), 1, "{off}");
        }
        rig.pushed_at("a", month + 8 * DAY);
        rig.step(&auto, month + 1 + 8 * DAY);
        assert_eq!(rig.shards(), 0, "{off}");
    }
}

/// The weekly job fires every Sunday and run-once every hour, over three
/// weeks of a simulated clock: the pass comes first, retires the job once,
/// and reclaims once a day, never more often.
#[test]
fn a_weekly_job_is_retired_once_and_no_day_is_skipped() {
    let rig = Rig::new();
    let installed = Cell::new(true);
    let retired = Cell::new(0);
    // The job's last success: it fires again seven days later.
    let start = unix_now_secs().unwrap();
    let destinations = |now: u64| {
        rig.pushed_at("a", now - 60);
        vec![NamedStore {
            name: "a".to_string(),
            cfg: rig.cfg("a"),
            health: chat_stasher::destdiag::DestinationHealth::Healthy,
        }]
    };
    let timer = |now: u64| {
        let stage = rig.stage();
        stagereclaim::reclaim_stage_locked(stagereclaim::LockedRequest {
            stage: &stage,
            destinations: &destinations(now),
            apply: true,
            mirror: None,
            state_dir: &rig.state(),
            legacy_owner: None,
            sealed_before: None,
            timing: LockTiming::default(),
            still_due: None,
            now_unix: Some(now),
        })
        .unwrap()
    };
    timer(start);
    let off = |_: &StoreConfig, _: &Path| true;
    let retire = |_: &Config, _: &Path, _: &str| {
        retired.set(retired.get() + 1);
        installed.set(false);
        take_over_weekly_clock(&rig.state(), &rig.id())
    };
    let mut reclaimed_at = Vec::new();
    for hour in 1..=21 * 24u64 {
        let now = start + hour * 3600;
        // Something new to reclaim every day, already pushed.
        if hour % 24 == 1 {
            rig.seal(&rig.stage(), "s-one");
            rig.push_to("a");
        }
        let before = rig.shards();
        // The timer's slot comes before the pass of the same hour.
        if installed.get() && hour % (7 * 24) == 0 {
            timer(now);
        }
        rig.pushed_at("a", now - 60);
        let config = if installed.get() {
            rig.upgraded()
        } else {
            rig.config("reclaim = 'auto'")
        };
        let units = if installed.get() {
            vec![rig.unit(&rig.stage(), UnitActivity::Active, &[])]
        } else {
            Vec::new()
        };
        stage_reclaim_step(
            &config,
            &rig.stage(),
            &ReclaimOverrides::default(),
            &StageStepEnv {
                state_dir: rig.state(),
                data_root: rig.root().join("data"),
                units,
                scheduler_readable: true,
                now_unix: Some(now),
                off_this_disk: &off,
                timing: LockTiming::default(),
                retire_weekly_unit: &retire,
            },
        );
        if before > 0 && rig.shards() == 0 {
            reclaimed_at.push(hour);
        }
    }
    assert_eq!(retired.get(), 1);
    assert!(reclaimed_at[0] <= 24, "{reclaimed_at:?}");
    for pair in reclaimed_at.windows(2) {
        assert!((24..=48).contains(&(pair[1] - pair[0])), "{reclaimed_at:?}");
    }
    assert!(
        21 * 24 - reclaimed_at.last().unwrap() < 48,
        "{reclaimed_at:?}"
    );
}
