//! ADR-067 through the real binary: `run-once` carries the `[stage]` policy
//! out, the consent and path rules hold, and `setup` / `stage reclaim` record
//! the answer. Synthetic lines, local repositories, a fake scheduler.
//!
//! An automatic delete needs a repository on another device than the stage.
//! The tests that need one skip, saying so, where this machine offers none.

use chat_stasher::reclaimstate::{self, StageRecordRead};
use chat_stasher::stagepolicy::stage_id;
use chat_stasher::store::{self, BackupStore, StoreConfig};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[path = "../src/test_support.rs"]
mod test_support;

const MACHINE: &str = "m-policy";
const SESSION: &str = "claude-code.m-policy.019bf00d-97b6-7eb2-9bf8-eacbacc0a00a";
const DAY: u64 = 86_400;

struct Box_ {
    root: tempfile::TempDir,
    /// A directory on another device, removed with the sandbox.
    away: Option<tempfile::TempDir>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[cfg(unix)]
fn other_device_dir(than: &Path) -> Option<tempfile::TempDir> {
    use std::os::unix::fs::MetadataExt;
    let here = fs::metadata(than).unwrap().dev();
    [env!("CARGO_TARGET_TMPDIR"), "/dev/shm"]
        .iter()
        .filter(|dir| fs::metadata(dir).is_ok_and(|meta| meta.dev() != here))
        .find_map(|dir| tempfile::tempdir_in(dir).ok())
}

#[cfg(not(unix))]
fn other_device_dir(_: &Path) -> Option<tempfile::TempDir> {
    None
}

impl Box_ {
    fn new() -> Box_ {
        let root = tempfile::tempdir().unwrap();
        for dir in ["home", "data", "config/chat-stasher", "stage"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        fs::write(
            root.path().join("registry.json"),
            r#"{"schema_version":1,"generated":"synthetic","harnesses":[]}"#,
        )
        .unwrap();
        fs::write(root.path().join("scheduler.answer"), "0 enabled").unwrap();
        // Logs its arguments and answers with what `scheduler.answer` holds. The
        // tests that ask it are Unix only: this build reads no Windows scheduler.
        #[cfg(unix)]
        test_support::plant_executable(
            &root.path().join("scheduler"),
            "#!/bin/sh\nd=$(dirname \"$0\")\necho \"$@\" >> \"$d/scheduler.log\"\n\
             read code word < \"$d/scheduler.answer\"\necho \"$word\"\nexit $code\n",
        );
        let away = other_device_dir(root.path());
        Box_ { root, away }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn stage(&self) -> PathBuf {
        self.path("stage")
    }

    fn state(&self) -> PathBuf {
        self.path("data/chat-stasher/state")
    }

    /// The repository: on another device when this machine has one.
    fn repo(&self) -> StoreConfig {
        let base = self
            .away
            .as_ref()
            .map_or(self.root.path(), |dir| dir.path());
        StoreConfig {
            repo_root: base.join("repo").to_string_lossy().into_owned(),
            key_file: self.path("key.json"),
            connections: 1,
            options: Default::default(),
            cache_dir: None,
            no_cache: true,
        }
    }

    fn config_file(&self) -> PathBuf {
        self.path("config/chat-stasher/config.toml")
    }

    /// The config without its comments, which describe every key.
    fn config(&self) -> String {
        fs::read_to_string(self.config_file())
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `stage` is the body of the `[stage]` table after `path`; `None` writes
    /// no table (and `[native_host] stage`, so the stage is still named).
    fn write_config(&self, stage: Option<&str>) {
        let repo = self.repo();
        let table = match stage {
            Some(body) => format!("[stage]\npath = '{}'\n{body}\n", self.stage().display()),
            None => format!("[native_host]\nstage = '{}'\n", self.stage().display()),
        };
        fs::write(
            self.config_file(),
            format!(
                "push_only_if_changed = false\nrustic_repo = '{}'\nrustic_key_file = '{}'\n\
                 rustic_no_cache = true\n[sources]\n{table}",
                repo.repo_root,
                repo.key_file.display()
            ),
        )
        .unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chat-stasher"));
        command
            .args(args)
            .env("HOME", self.path("home"))
            .env("USERPROFILE", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("LOCALAPPDATA", self.path("home/AppData/Local"))
            .env(
                test_support::RUSTIC_CACHE_DIR_ENV,
                test_support::rustic_cache_root(self.root.path()),
            )
            .env("CHAT_STASHER_REGISTRY", self.path("registry.json"))
            .env("CHAT_STASHER_LAUNCHCTL", self.path("scheduler"))
            .env("CHAT_STASHER_SYSTEMCTL", self.path("scheduler"))
            .env("CHAT_STASHER_LAUNCHD_DOMAIN", "gui/test");
        command
    }

    /// One pass as a script calls it: no `--stage`.
    fn pass(&self) -> String {
        let out = self.run(&["run-once", "--machine", MACHINE, "--keep-ssh-masters"]);
        assert!(out.status.success(), "{}", text(&out));
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let lines: Vec<&str> = stdout
            .lines()
            .filter(|line| line.starts_with("[run-once] stage reclaim: "))
            .collect();
        assert_eq!(lines.len(), 1, "one line in every case: {stdout}");
        lines[0]["[run-once] stage reclaim: ".len()..].to_string()
    }

    fn seal(&self, line: &str) {
        store::write_sealed_shard(
            store::StageWriter::Collect,
            &self.stage(),
            MACHINE,
            SESSION,
            &[line.to_string()],
        )
        .unwrap();
        for (_, shard) in self.shards() {
            fs::OpenOptions::new()
                .write(true)
                .open(shard)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(3600))
                .unwrap();
        }
    }

    fn shards(&self) -> Vec<(u64, PathBuf)> {
        store::sealed_shard_entries(&store::session_shard_dir(&self.stage(), MACHINE, SESSION))
            .unwrap()
    }

    /// Start this stage's clock long enough ago that the next pass is due.
    fn make_due(&self) {
        let id = stage_id(&self.stage()).unwrap();
        fs::remove_file(reclaimstate::stage_record_path(&self.state(), &id)).ok();
        reclaimstate::note_first_seen(&self.state(), &id, None, now() - 30 * DAY).unwrap();
        reclaimstate::note_auto(&self.state(), &id, None, now() - 30 * DAY).unwrap();
    }

    fn install_weekly_unit(&self) -> PathBuf {
        use chat_stasher::schedule::{self, Format, Unit};
        let (format, dir) = if cfg!(target_os = "macos") {
            (Format::Launchd, "home/Library/LaunchAgents")
        } else {
            (Format::Systemd, "home/.config/systemd/user")
        };
        let dir = self.path(dir);
        fs::create_dir_all(&dir).unwrap();
        let files = schedule::render(
            Unit::ReclaimStage,
            format,
            &self.path("home/bin/chat-stasher"),
            &self.stage(),
            0,
            &schedule::RunOnceArgs::default(),
            &schedule::ReclaimStageArgs::default(),
            &self.path("home"),
        );
        for file in &files {
            fs::write(dir.join(&file.name), &file.content).unwrap();
        }
        dir.join(&files[0].name)
    }

    fn scheduler_answers(&self, answer: &str) {
        fs::write(self.path("scheduler.answer"), answer).unwrap();
    }

    /// The archive's copy of the session, merged across snapshots.
    fn archived_sha256(&self) -> String {
        let repo = self.repo();
        let mk = store::load_key_file(&repo).unwrap();
        let read = BackupStore::new(repo, MACHINE.to_string())
            .read_all_machines(&mk)
            .unwrap();
        read.machines
            .iter()
            .flat_map(|machine| &machine.sessions)
            .find(|session| session.session_id == SESSION)
            .unwrap()
            .sha256
            .clone()
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

macro_rules! needs_another_device {
    ($sandbox:ident) => {
        if $sandbox.away.is_none() {
            eprintln!("SKIPPED: this machine offers no directory on another device");
            return;
        }
    };
}

/// Acceptance 2 and 3: nothing but `run-once`, called by a script.
#[test]
fn a_script_calling_run_once_reclaims_when_due_and_the_archive_stays_whole() {
    let sandbox = Box_::new();
    needs_another_device!(sandbox);
    sandbox.write_config(Some("reclaim = 'auto'"));
    sandbox.seal("{\"n\":1}");
    let mut source = fs::read(&sandbox.shards()[0].1).unwrap();
    let line = sandbox.pass();
    assert!(
        line.starts_with("auto (set in the config) · next due "),
        "{line}"
    );
    assert_eq!(sandbox.shards().len(), 1);

    sandbox.make_due();
    let line = sandbox.pass();
    assert!(line.starts_with("reclaimed 1 session(s)"), "{line}");
    assert!(sandbox.shards().is_empty());
    assert_eq!(sandbox.archived_sha256(), sha(&source));

    sandbox.seal("{\"n\":2}");
    assert_eq!(sandbox.shards()[0].0, 2, "no sequence is reused");
    source.extend(fs::read(&sandbox.shards()[0].1).unwrap());
    let line = sandbox.pass();
    assert!(
        line.starts_with("auto (set in the config) · next due "),
        "{line}"
    );
    assert_eq!(sandbox.archived_sha256(), sha(&source));
}

#[test]
fn a_repository_on_the_stages_disk_is_never_the_only_proof() {
    let mut sandbox = Box_::new();
    sandbox.away = None;
    sandbox.write_config(Some("reclaim = 'auto'"));
    sandbox.seal("{\"n\":1}");
    sandbox.pass();
    sandbox.make_due();
    let line = sandbox.pass();
    #[cfg(unix)]
    assert!(
        line.starts_with("[stage] no destination holds a copy off the disk"),
        "{line}"
    );
    assert_eq!(sandbox.shards().len(), 1, "{line}");
}

#[cfg(unix)]
#[test]
fn upgraded_machines_and_stopped_jobs_stay_undecided() {
    let sandbox = Box_::new();
    sandbox.write_config(None);
    sandbox.seal("{\"n\":1}");
    sandbox.pass();
    for _ in 0..3 {
        sandbox.make_due();
        assert!(sandbox.pass().starts_with("undecided"));
    }
    // The weekly job's file is there and the scheduler does not have it.
    let unit = sandbox.install_weekly_unit();
    sandbox.scheduler_answers(if cfg!(target_os = "macos") {
        "113 none"
    } else {
        "1 disabled"
    });
    sandbox.make_due();
    let line = sandbox.pass();
    assert!(line.starts_with("undecided"), "{line}");
    assert!(unit.is_file());
    assert_eq!(sandbox.shards().len(), 1);
}

#[cfg(unix)]
#[test]
fn a_loaded_weekly_job_means_auto_and_is_replaced_after_the_first_deletion() {
    let sandbox = Box_::new();
    needs_another_device!(sandbox);
    sandbox.write_config(None);
    sandbox.seal("{\"n\":1}");
    sandbox.pass();
    let unit = sandbox.install_weekly_unit();
    sandbox.make_due();
    let line = sandbox.pass();
    assert!(line.contains("removed the weekly reclaim job"), "{line}");
    assert!(sandbox.shards().is_empty());
    assert!(!unit.exists());
    let config = sandbox.config();
    assert!(config.contains("reclaim = \"auto\""), "{config}");
    let log = fs::read_to_string(sandbox.path("scheduler.log")).unwrap();
    assert!(log.contains("bootout") || log.contains("disable"), "{log}");
    assert!(sandbox
        .pass()
        .starts_with("auto (set in the config) · next due "));
}

#[test]
fn an_answer_in_the_config_does_not_cover_another_stage() {
    let sandbox = Box_::new();
    sandbox.write_config(Some("reclaim = 'auto'"));
    let copy = sandbox.path("copy");
    fs::create_dir_all(&copy).unwrap();
    let out = sandbox.run(&[
        "run-once",
        "--stage",
        copy.to_str().unwrap(),
        "--machine",
        MACHINE,
    ]);
    assert!(
        text(&out).contains("stage reclaim: undecided"),
        "{}",
        text(&out)
    );
}

#[test]
fn stage_reclaim_records_the_answer_the_next_pass_reads() {
    let sandbox = Box_::new();
    sandbox.write_config(None);
    sandbox.seal("{\"n\":1}");
    let out = sandbox.run(&["stage", "reclaim", "off"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(sandbox.config().contains("reclaim = \"off\""));
    assert!(sandbox.pass().starts_with("off"));
    let out = sandbox.run(&["stage", "reclaim", "auto"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(sandbox.pass().starts_with("auto (set in the config)"));
}

#[test]
fn run_once_and_reclaim_stage_need_a_stage_from_somewhere() {
    let sandbox = Box_::new();
    fs::write(sandbox.config_file(), "[sources]\n").unwrap();
    for command in ["run-once", "reclaim-stage"] {
        let out = sandbox.run(&[command]);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
        assert!(text(&out).contains("--stage is required"), "{}", text(&out));
    }
    sandbox.write_config(Some(""));
    let out = sandbox.run(&["reclaim-stage"]);
    assert!(
        text(&out).contains(&sandbox.stage().display().to_string()),
        "{}",
        text(&out)
    );
}

#[test]
fn a_dry_run_records_nothing_and_a_second_apply_leaves() {
    let sandbox = Box_::new();
    sandbox.write_config(Some(""));
    sandbox.seal("{\"n\":1}");
    sandbox.pass();
    let id = stage_id(&sandbox.stage()).unwrap();
    let before = reclaimstate::load_stage(&sandbox.state(), &id, None);
    sandbox.run(&["reclaim-stage"]);
    assert_eq!(
        reclaimstate::load_stage(&sandbox.state(), &id, None),
        before
    );
    let held = chat_stasher::stagelock::try_reclaim_lock(&sandbox.state(), &id)
        .unwrap()
        .unwrap();
    let out = sandbox.run(&["reclaim-stage", "--apply"]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert!(text(&out).contains("another reclaim"), "{}", text(&out));
    assert_eq!(sandbox.shards().len(), 1);
    drop(held);
}

#[test]
fn a_stage_lock_that_cannot_be_taken_does_not_stop_a_writer() {
    let sandbox = Box_::new();
    sandbox.write_config(Some(""));
    let id = stage_id(&sandbox.stage()).unwrap();
    fs::create_dir_all(sandbox.state().join(format!("stage-{id}.lock"))).unwrap();
    let stage = sandbox.stage();
    let out = sandbox.run(&[
        "collect",
        "--stage",
        stage.to_str().unwrap(),
        "--machine",
        MACHINE,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        text(&out).contains("the stage lock could not be taken"),
        "{}",
        text(&out)
    );
}

#[test]
fn only_a_completed_dest_init_settles_a_skipped_destination() {
    let sandbox = Box_::new();
    let table = |name: &str| {
        format!(
            "[destinations.{name}]\nrepo = '{}'\nkey_file = '{}'\nno_cache = true\n",
            sandbox.path(&format!("repo-{name}")).display(),
            sandbox.path(&format!("key-{name}.json")).display()
        )
    };
    fs::write(
        sandbox.config_file(),
        format!("[sources]\n{}{}", table("a"), table("b")),
    )
    .unwrap();
    sandbox.seal("{\"n\":1}");
    let id = stage_id(&sandbox.stage()).unwrap();
    reclaimstate::record_skipped(&sandbox.state(), &id, None, &["b".to_string()]).unwrap();
    let owed = || match reclaimstate::load_stage(&sandbox.state(), &id, None) {
        StageRecordRead::Present(record) => record.skipped_destinations.contains("b"),
        other => panic!("{other:?}"),
    };
    let stage = sandbox.stage();
    let on = |command: &str, destination: &str| {
        let out = sandbox.run(&[
            command,
            "--destination",
            destination,
            "--stage",
            stage.to_str().unwrap(),
            "--machine",
            MACHINE,
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    };
    on("push", "a");
    on("push", "b");
    assert!(owed(), "a push does not settle it");
    on("dest-init", "b");
    assert!(!owed());
}

fn setup(sandbox: &Box_, extra: &[&str]) -> Output {
    let stage = sandbox.stage();
    let mut args = vec![
        "setup",
        "--json",
        "--all-detected",
        "--stage",
        stage.to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    sandbox.run(&args)
}

#[test]
fn setup_writes_the_answer_for_a_fresh_install_only() {
    for (extra, word) in [(&[][..], "auto"), (&["--no-stage-reclaim"][..], "off")] {
        let sandbox = Box_::new();
        let out = setup(&sandbox, extra);
        let config = sandbox.config();
        assert!(
            config.contains(&format!("reclaim = \"{word}\"")),
            "{config}\n{}",
            text(&out)
        );
    }
    // Sessions already in the stage: not fresh, nobody is answered for.
    let sandbox = Box_::new();
    sandbox.seal("{\"n\":1}");
    let out = setup(&sandbox, &["--masterkey-saved-elsewhere"]);
    let config = sandbox.config();
    assert!(!config.contains("reclaim ="), "{config}");
    assert!(
        text(&out).contains("chat-stasher stage reclaim auto"),
        "{}",
        text(&out)
    );
    assert_eq!(sandbox.shards().len(), 1);
}

/// Acceptance 6: a blocked reclaim is the reclaim's business, not the pass's.
/// D4: the old record file is read, never rewritten.
#[test]
fn a_blocked_reclaim_leaves_the_pass_and_the_old_record_as_they_were() {
    let sandbox = Box_::new();
    needs_another_device!(sandbox);
    let base = sandbox.away.as_ref().unwrap().path().to_path_buf();
    let table = |name: &str| {
        format!(
            "[destinations.{name}]\nrepo = '{}'\nkey_file = '{}'\nno_cache = true\n",
            base.join(format!("repo-{name}")).display(),
            sandbox.path(&format!("key-{name}.json")).display()
        )
    };
    fs::write(
        sandbox.config_file(),
        format!(
            "push_only_if_changed = false\n[sources]\n[stage]\npath = '{}'\nreclaim = 'auto'\n\
             {}{}",
            sandbox.stage().display(),
            table("a"),
            table("b")
        ),
    )
    .unwrap();
    sandbox.seal("{\"n\":1}");
    let stage = sandbox.stage();
    let pushed = sandbox.run(&[
        "push",
        "--destination",
        "b",
        "--stage",
        stage.to_str().unwrap(),
        "--machine",
        MACHINE,
    ]);
    assert_eq!(pushed.status.code(), Some(0), "{}", text(&pushed));
    // Recently pushed, so it has to prove; and now it cannot.
    fs::remove_dir_all(base.join("repo-b")).unwrap();
    chat_stasher::reclaimstate::record(
        &sandbox.state(),
        &chat_stasher::reclaimstate::ReclaimAttempt {
            version: chat_stasher::reclaimstate::RECLAIM_STATE_VERSION,
            finished_at_unix: now() - 30 * DAY,
            apply: true,
            outcome: chat_stasher::reclaimstate::ReclaimOutcome::Ok,
            blocked: Vec::new(),
            destination_health: None,
            consecutive_blocked: 0,
            candidates: Some(0),
            candidate_bytes: Some(0),
        },
    )
    .unwrap();
    let old = chat_stasher::reclaimstate::reclaim_state_path(&sandbox.state());
    let before = fs::read(&old).unwrap();

    sandbox.make_due();
    let out = sandbox.run(&["run-once", "--destination", "a", "--machine", MACHINE]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        text(&out).contains("stage reclaim: blocked: b "),
        "{}",
        text(&out)
    );
    assert!(matches!(
        chat_stasher::runstate::load(&sandbox.state()),
        chat_stasher::runstate::RunStateRead::Present(run)
            if run.outcome == chat_stasher::runstate::RunOutcome::Completed
    ));
    assert_eq!(sandbox.shards().len(), 1);
    assert_eq!(fs::read(&old).unwrap(), before);
}

/// D5: a `dest-init` still running holds the stage, so a reclaim that has its
/// proof deletes nothing. The destination is a listener that never answers.
#[test]
fn a_dest_init_in_progress_defers_a_delete() {
    use chat_stasher::stagereclaim::{self, LockedRequest, NamedStore};

    let sandbox = Box_::new();
    sandbox.write_config(Some(""));
    sandbox.seal("{\"n\":1}");
    sandbox.pass();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let mut config = fs::read_to_string(sandbox.config_file()).unwrap();
    config.push_str(&format!(
        "[destinations.slow]\nrepo = 'opendal:s3'\nkey_file = '{}'\n\
         [destinations.slow.options]\nendpoint = 'http://{}'\nbucket = 'b'\nregion = 'auto'\n\
         access_key_id = 'synthetic'\nsecret_access_key = 'synthetic'\n",
        sandbox.path("key-slow.json").display(),
        server.local_addr().unwrap()
    ));
    fs::write(sandbox.config_file(), config).unwrap();
    let mut dest_init = sandbox
        .command(&[
            "dest-init",
            "--destination",
            "slow",
            "--machine",
            MACHINE,
            "--stage",
            sandbox.stage().to_str().unwrap(),
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // Connected and unanswered: it is under way.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let connection = loop {
        match server.accept() {
            Ok(connection) => break Some(connection),
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => break None,
        }
    };

    let stage = sandbox.stage();
    let state = sandbox.state();
    let destinations = vec![NamedStore {
        name: "default".to_string(),
        cfg: sandbox.repo(),
        health: chat_stasher::destdiag::DestinationHealth::Healthy,
    }];
    let reclaim = || {
        stagereclaim::reclaim_stage_locked(LockedRequest {
            stage: &stage,
            destinations: &destinations,
            apply: true,
            mirror: None,
            state_dir: &state,
            legacy_owner: None,
            sealed_before: None,
            timing: chat_stasher::stagelock::LockTiming {
                wait: Duration::from_millis(200),
                poll: Duration::from_millis(20),
            },
            still_due: None,
            now_unix: None,
        })
        .unwrap()
        .outcome
    };
    let during = reclaim();
    let kept = sandbox.shards().len();
    dest_init.kill().unwrap();
    dest_init.wait().unwrap();
    assert!(
        connection.is_some(),
        "dest-init never reached the destination"
    );
    assert_eq!(
        (during, kept),
        (chat_stasher::reclaimstate::StageOutcome::Deferred, 1)
    );
    // The control: with it gone the same reclaim deletes.
    assert_eq!(reclaim(), chat_stasher::reclaimstate::StageOutcome::Ok);
    assert!(sandbox.shards().is_empty());
}

#[test]
fn status_prints_the_stage_line_only_where_there_is_a_stage() {
    let sandbox = Box_::new();
    sandbox.write_config(Some("reclaim = 'off'"));
    let out = sandbox.run(&["status"]);
    let line = format!(
        "[stage] {}: reclaim off (set in the config)",
        sandbox.stage().display()
    );
    assert!(text(&out).contains(&line), "{}", text(&out));
    fs::write(sandbox.config_file(), "[sources]\n").unwrap();
    let out = sandbox.run(&["status"]);
    assert!(!text(&out).contains("[stage]"), "{}", text(&out));
}

/// The command the installed weekly unit runs, as the scheduler would.
fn unit_command(unit: &Path) -> Vec<String> {
    let text = fs::read_to_string(unit).unwrap();
    let unescape = |s: &str| {
        s.replace("&apos;", "'")
            .replace("&quot;", "\"")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    };
    if cfg!(target_os = "macos") {
        let array = text
            .split_once("<key>ProgramArguments</key>")
            .unwrap()
            .1
            .split_once("</array>")
            .unwrap()
            .0;
        array
            .split("<string>")
            .skip(1)
            .map(|part| unescape(part.split_once("</string>").unwrap().0))
            .collect()
    } else {
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix("ExecStart="))
            .unwrap();
        vec!["/bin/sh".to_string(), "-c".to_string(), line.to_string()]
    }
}

#[cfg(unix)]
#[test]
fn off_means_the_weekly_job_deletes_nothing() {
    let sandbox = Box_::new();
    sandbox.write_config(Some("reclaim = 'off'"));
    sandbox.seal("{\"n\":1}");
    sandbox.pass();
    // The unit names the binary it was installed with: this one.
    let bin = sandbox.path("home/bin");
    fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_chat-stasher"), bin.join("chat-stasher"))
        .unwrap();
    let unit = sandbox.install_weekly_unit();
    let command = unit_command(&unit);
    let run = |extra: &str| {
        let mut words = command.clone();
        words.last_mut().unwrap().push_str(extra);
        let mut child = sandbox.command(&[]);
        let environment: Vec<_> = child
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned())))
            .collect();
        child = Command::new(&words[0]);
        child.args(&words[1..]).envs(environment);
        child.output().unwrap()
    };
    let out = run("");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("--even-if-off"), "{}", text(&out));
    assert_eq!(sandbox.shards().len(), 1);

    let status = text(&sandbox.run(&["status"]));
    assert!(
        status.contains("off (set in the config), but a weekly job is still installed"),
        "{status}"
    );
    assert!(
        status.contains("schedule uninstall --unit reclaim-stage"),
        "{status}"
    );
    assert!(sandbox
        .pass()
        .contains("but a weekly job is still installed"));

    // By hand, once.
    let out = run(" --even-if-off");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(sandbox.shards().is_empty(), "{}", text(&out));
}

#[test]
fn a_broken_stage_table_stops_an_applied_reclaim() {
    let sandbox = Box_::new();
    sandbox.write_config(Some("reclaim = 'of'"));
    sandbox.seal("{\"n\":1}");
    sandbox.pass();
    let out = sandbox.run(&["reclaim-stage", "--apply", "--even-if-off"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("REFUSED"), "{}", text(&out));
    assert_eq!(sandbox.shards().len(), 1);
}

#[test]
fn an_answer_for_another_directory_is_refused_and_writes_nothing() {
    let sandbox = Box_::new();
    sandbox.write_config(Some("reclaim = 'auto'"));
    let copy = sandbox.path("copy");
    fs::create_dir_all(&copy).unwrap();
    let before = fs::read(sandbox.config_file()).unwrap();
    for word in ["off", "auto"] {
        let out = sandbox.run(&["stage", "reclaim", word, "--stage", copy.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
        assert!(text(&out).contains("[stage] path"), "{}", text(&out));
        assert_eq!(fs::read(sandbox.config_file()).unwrap(), before);
    }
}

#[test]
fn stage_reclaim_auto_after_off_starts_the_clock_at_the_switch() {
    let sandbox = Box_::new();
    sandbox.write_config(Some("reclaim = 'off'"));
    sandbox.seal("{\"n\":1}");
    let id = stage_id(&sandbox.stage()).unwrap();
    reclaimstate::note_auto(&sandbox.state(), &id, None, now() - 60 * DAY).unwrap();
    let since = || match reclaimstate::load_stage(&sandbox.state(), &id, None) {
        StageRecordRead::Present(record) => record.auto_since_unix,
        other => panic!("{other:?}"),
    };
    // A dry run changes nothing.
    let before = since().unwrap();
    sandbox.run(&["reclaim-stage"]);
    assert_eq!(since(), Some(before));
    let out = sandbox.run(&["stage", "reclaim", "auto"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(since().unwrap() >= now() - 60);
}
