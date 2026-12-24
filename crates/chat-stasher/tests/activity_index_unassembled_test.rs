//! One session that cannot be assembled must not cost every other session its
//! row. The shape is what a reclaimed opencode session leaves in a stage when
//! it changes again without its session row changing: a shard holding only the
//! changed part.
//!
//! Black-box through the real binary. Synthetic JSONL only.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use chat_stasher::activity::{ActivityRow, TimeSource};
use chat_stasher::opencode_records::{record_line, RecordKind};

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

#[test]
fn one_unassemblable_session_leaves_every_other_row_in_the_index() {
    let sandbox = tempfile::tempdir().unwrap();
    let stage = sandbox.path().join("stage");
    let good = format!("claude-code.{MACHINE}.019bf00d-97b6-7eb2-9bf8-eacbacc0a00a");
    let bad = format!("opencode.{MACHINE}.ses_tail");
    write_shard(
        &stage,
        MACHINE,
        &good,
        &[cc_line("2025-01-15T12:04:56.789Z")],
    );
    let part = serde_json::json!({"id": "p1", "message_id": "m1", "time_created": 1});
    let line = record_line("ses_tail", RecordKind::Part, "p1", &part);
    write_shard(&stage, MACHINE, &bad, &[String::from_utf8(line).unwrap()]);

    for extra in [&[][..], &["--incremental"][..]] {
        let mut args = vec![
            "activity-index",
            "--stage",
            stage.to_str().unwrap(),
            "--machine",
            MACHINE,
        ];
        args.extend_from_slice(extra);
        let out = run(sandbox.path(), &args);
        assert!(
            out.status.success(),
            "one session must not fail the build ({}):\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("[activity-index] unassembled: 1 session(s)"),
            "the report must count it:\n{stdout}"
        );
        let index =
            fs::read_to_string(stage.join("meta").join(MACHINE).join("activity-v1.jsonl")).unwrap();
        let rows: Vec<ActivityRow> = index
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        let row = |id: &str| rows.iter().find(|row| row.session_id == id).unwrap();
        assert!(row(&good).first_unix.is_some());
        assert!(
            matches!(row(&bad).time_source, TimeSource::Unknown { .. }),
            "got {:?}",
            row(&bad).time_source
        );
    }
}
