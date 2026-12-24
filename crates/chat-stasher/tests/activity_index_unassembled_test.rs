//! One session that cannot be assembled must not cost every other session its
//! row, and must not be measured from what is left of it. Both shapes are what
//! a reclaimed opencode session leaves in a stage when it changes again: a
//! shard holding only the changed records, with or without the session row.
//!
//! Black-box through the real binary. Synthetic JSONL only.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use chat_stasher::activity::{build_row, ActivityRow, MeasuredBody, TimeSource};
use chat_stasher::opencode_records::{compose_v1_line, record_line, RecordKind};
use sha2::{Digest, Sha256};

#[path = "../src/test_support.rs"]
mod test_support;

/// Run the real binary with every ambient path redirected into `sandbox`.
///
/// `LOCALAPPDATA` is set beside `HOME` for the reason `w267` and `w269`
/// spell out: on Windows the cache root is not a child of `$HOME` at all,
/// so a child given only `HOME` reads and writes the real user's cache
/// while every path it prints looks sandboxed.
fn run(sandbox: &Path, args: &[&str]) -> Output {
    let home = sandbox.join("home");
    let registry = sandbox.join("registry.json");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        &registry,
        r#"{"schema_version":1,"generated":"synthetic","harnesses":[]}"#,
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_chat-stasher"))
        .args(args)
        .env("HOME", &home)
        .env(
            test_support::RUSTIC_CACHE_DIR_ENV,
            test_support::rustic_cache_root(&home),
        )
        .env("USERPROFILE", &home)
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .env("XDG_CONFIG_HOME", sandbox.join("config"))
        .env("XDG_DATA_HOME", sandbox.join("data"))
        .env("XDG_STATE_HOME", sandbox.join("state"))
        .env("XDG_CACHE_HOME", sandbox.join("cache"))
        .env("CHAT_STASHER_REGISTRY", &registry)
        .output()
        .unwrap()
}

/// One synthetic claude-code line with an RFC 3339 timestamp.
fn cc_line(ts: &str) -> String {
    format!(
        r#"{{"parentUuid":null,"isMeta":null,"sessionId":"s","type":"user","message":{{"role":"user","content":"hi"}},"uuid":"u1","timestamp":"{ts}","cwd":"/x","version":"1.0.31"}}"#
    )
}

/// Write one sealed shard for a session named `session` under `machine`.
fn write_shard(stage: &Path, machine: &str, session: &str, lines: &[String]) {
    let dir = stage
        .join("sessions")
        .join(machine)
        .join(session)
        .join("000");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("000001.jsonl"), lines.join("\n") + "\n").unwrap();
}

const MACHINE: &str = "mbp-unassembled";

/// 2025-01-15T12:34:56Z, as opencode writes it (epoch milliseconds).
const CHANGED_MS: i64 = 1_736_944_496_000;

fn good_id() -> String {
    format!("claude-code.{MACHINE}.019bf00d-97b6-7eb2-9bf8-eacbacc0a00a")
}

fn oc_id(native: &str) -> String {
    format!("opencode.{MACHINE}.{native}")
}

fn session_row(native: &str) -> serde_json::Value {
    serde_json::json!({"id": native, "time_created": CHANGED_MS, "time_updated": CHANGED_MS})
}

fn text(line: Vec<u8>) -> String {
    String::from_utf8(line).unwrap()
}

/// A changed part alone: nothing to compose an envelope from.
fn part_only(native: &str) -> String {
    let part = serde_json::json!({"id": "p1", "message_id": "m1", "time_created": CHANGED_MS});
    text(record_line(native, RecordKind::Part, "p1", &part))
}

/// A changed session row alone: it composes, and says nothing about the
/// messages in the shards that are gone.
fn session_only(native: &str) -> String {
    text(record_line(
        native,
        RecordKind::Session,
        native,
        &session_row(native),
    ))
}

/// Write one sealed shard at `seq`; a `seq` above 1 is a stage whose earlier
/// shards were reclaimed.
fn write_shard_at(stage: &Path, session: &str, seq: u64, line: &str) -> Vec<u8> {
    let dir = stage
        .join("sessions")
        .join(MACHINE)
        .join(session)
        .join("000");
    fs::create_dir_all(&dir).unwrap();
    let bytes = format!("{}\n", line.trim_end()).into_bytes();
    fs::write(dir.join(format!("{seq:06}.jsonl")), &bytes).unwrap();
    bytes
}

fn activity_index(sandbox: &Path, stage: &Path, extra: &[&str]) -> Output {
    let mut args = vec![
        "activity-index",
        "--stage",
        stage.to_str().unwrap(),
        "--machine",
        MACHINE,
    ];
    args.extend_from_slice(extra);
    run(sandbox, &args)
}

fn rows(stage: &Path) -> Vec<ActivityRow> {
    fs::read_to_string(stage.join("meta").join(MACHINE).join("activity-v1.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn row<'a>(rows: &'a [ActivityRow], id: &str) -> &'a ActivityRow {
    rows.iter().find(|row| row.session_id == id).unwrap()
}

fn assert_unknown(row: &ActivityRow) {
    assert!(
        matches!(row.time_source, TimeSource::Unknown { .. }),
        "{} got {:?}",
        row.session_id,
        row.time_source
    );
    assert_eq!((row.first_unix, row.last_unix), (None, None));
}

#[test]
fn an_unassemblable_session_keeps_the_index_and_exits_three() {
    let sandbox = tempfile::tempdir().unwrap();
    let stage = sandbox.path().join("stage");
    write_shard_at(&stage, &good_id(), 1, &cc_line("2025-01-15T12:04:56.789Z"));
    write_shard_at(
        &stage,
        &oc_id("ses_nosession"),
        1,
        &part_only("ses_nosession"),
    );

    for extra in [&[][..], &["--incremental"][..]] {
        let out = activity_index(sandbox.path(), &stage, extra);
        assert_eq!(
            out.status.code(),
            Some(3),
            "a session was not read in full:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("[activity-index] unassembled: 1 session(s)"),
            "the report must count it:\n{stdout}"
        );
        let rows = rows(&stage);
        assert_eq!(rows.len(), 2);
        assert!(row(&rows, &good_id()).first_unix.is_some());
        assert_unknown(row(&rows, &oc_id("ses_nosession")));
    }
}

#[test]
fn a_body_missing_its_earlier_shards_is_not_given_a_time_range() {
    let sandbox = tempfile::tempdir().unwrap();
    let stage = sandbox.path().join("stage");
    let tail = oc_id("ses_tail");
    write_shard_at(&stage, &tail, 2, &session_only("ses_tail"));
    // A whole-session observation is complete whatever came before it.
    let whole = oc_id("ses_whole");
    let envelope = compose_v1_line(&session_row("ses_whole"), &[], &[]).unwrap();
    write_shard_at(&stage, &whole, 2, &text(envelope));

    let out = activity_index(sandbox.path(), &stage, &[]);

    assert_eq!(out.status.code(), Some(3));
    let rows = rows(&stage);
    assert_unknown(row(&rows, &tail));
    assert_eq!(row(&rows, &whole).first_unix, Some(CHANGED_MS / 1000));
}

/// The state an earlier build left proves the shard unchanged, but the row it
/// vouches for was measured under the old rule.
#[test]
fn an_upgrade_re_derives_rows_an_earlier_build_measured_from_a_tail() {
    let sandbox = tempfile::tempdir().unwrap();
    let stage = sandbox.path().join("stage");
    let id = oc_id("ses_tail");
    let bytes = write_shard_at(&stage, &id, 2, &session_only("ses_tail"));
    let sha: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let fact = serde_json::json!({"seq": 2, "bytes": bytes.len(), "sha256": sha});
    fs::write(
        stage
            .join("sessions")
            .join(MACHINE)
            .join(&id)
            .join("shard-facts"),
        format!("{fact}\n"),
    )
    .unwrap();
    let measured = MeasuredBody {
        shard_count: 1,
        concat_sha256: sha,
    };
    let mut old = build_row(&id, MACHINE, "opencode", &[]);
    (old.first_unix, old.last_unix) = (Some(CHANGED_MS / 1000), Some(CHANGED_MS / 1000));
    old.time_source = TimeSource::Exact;
    old.measured_body = Some(measured.clone());
    let meta = stage.join("meta").join(MACHINE);
    fs::create_dir_all(&meta).unwrap();
    fs::write(
        meta.join("activity-v1.jsonl"),
        format!("{}\n", serde_json::to_string(&old).unwrap()),
    )
    .unwrap();
    let state = serde_json::json!({
        "format": 3,
        "policy": "collapse",
        "sessions": {&id: {"shards": [fact], "measured": measured}},
    });
    fs::write(
        meta.join(".activity-index-state-v1.json"),
        state.to_string(),
    )
    .unwrap();

    activity_index(sandbox.path(), &stage, &["--incremental"]);

    assert_unknown(row(&rows(&stage), &id));
}

#[test]
fn run_once_warns_with_the_count_and_still_pushes() {
    let sandbox = tempfile::tempdir().unwrap();
    let stage = sandbox.path().join("stage");
    let config = sandbox.path().join("config").join("chat-stasher");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        "push_only_if_changed = false\n\n[sources]\n",
    )
    .unwrap();
    write_shard_at(
        &stage,
        &oc_id("ses_nosession"),
        1,
        &part_only("ses_nosession"),
    );
    let repo = sandbox.path().join("repo");
    let key = sandbox.path().join("keys").join("masterkey.json");

    let out = run(
        sandbox.path(),
        &[
            "run-once",
            "--stage",
            stage.to_str().unwrap(),
            "--machine",
            MACHINE,
            "--repo",
            repo.to_str().unwrap(),
            "--key-file",
            key.to_str().unwrap(),
            "--keep-ssh-masters",
        ],
    );

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{:?}\n{stdout}{stderr}", out.status);
    assert!(
        stderr.contains("[run-once] warning: activity-index: 1 session(s) could not be assembled"),
        "{stderr}"
    );
    assert!(
        stdout.contains("[run-once] result: COMPLETED snapshot=created"),
        "{stdout}"
    );
}
