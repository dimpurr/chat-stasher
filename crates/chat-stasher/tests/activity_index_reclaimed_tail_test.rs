//! After a reclaim removes a session's early shards and the session is resumed,
//! the stage holds only its tail. The tail's row must not replace the row of
//! the whole session.
//!
//! Black-box through the real binary, with the reclaim done by the library call
//! `reclaim-stage --apply` uses. Synthetic JSONL only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chat_stasher::activity::{ActivityRow, SessionTitle, TimeSource};
use chat_stasher::opencode_records::{record_line, RecordKind};
use chat_stasher::{manifest, stagereclaim, store};

#[path = "../src/test_support.rs"]
mod test_support;

const MACHINE: &str = "mbp-tail";

struct Stage {
    sandbox: tempfile::TempDir,
    path: PathBuf,
}

impl Stage {
    fn new() -> Self {
        let sandbox = tempfile::tempdir().unwrap();
        let path = sandbox.path().join("stage");
        fs::create_dir_all(&path).unwrap();
        Self { sandbox, path }
    }

    fn seal(&self, id: &str, lines: &[String]) {
        store::write_sealed_shard(store::StageWriter::Collect, &self.path, MACHINE, id, lines)
            .unwrap();
    }

    /// The manifest first, then the proven shards: the order and the delete
    /// of `reclaim-stage --apply`.
    fn reclaim(&self, id: &str) {
        let fresh = manifest::generate_manifest(&self.path, MACHINE).unwrap();
        let mut rows = match manifest::read_manifest(&self.path, MACHINE).unwrap() {
            manifest::ManifestFileState::Loaded(rows) => rows,
            _ => Vec::new(),
        };
        rows.retain(|old| !fresh.iter().any(|new| new.session_id == old.session_id));
        rows.extend(fresh);
        manifest::write_manifest(&self.path, MACHINE, &rows).unwrap();
        let proven = stagereclaim::present_shard_seqs(&self.path, MACHINE, id).unwrap();
        stagereclaim::reclaim_session_body(&self.path, MACHINE, id, &proven).unwrap();
    }

    fn index_path(&self) -> PathBuf {
        self.path
            .join("meta")
            .join(MACHINE)
            .join("activity-v1.jsonl")
    }

    fn build(&self, incremental: bool) -> Vec<u8> {
        let home = self.sandbox.path().join("home");
        let registry = self.sandbox.path().join("registry.json");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            &registry,
            r#"{"schema_version":1,"generated":"synthetic","harnesses":[]}"#,
        )
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_chat-stasher"));
        command
            .args(["activity-index", "--machine", MACHINE, "--stage"])
            .arg(&self.path)
            .env("HOME", &home)
            .env(
                test_support::RUSTIC_CACHE_DIR_ENV,
                test_support::rustic_cache_root(&home),
            )
            .env("USERPROFILE", &home)
            .env("LOCALAPPDATA", home.join("AppData").join("Local"))
            .env("XDG_CONFIG_HOME", self.sandbox.path().join("config"))
            .env("XDG_DATA_HOME", self.sandbox.path().join("data"))
            .env("XDG_STATE_HOME", self.sandbox.path().join("state"))
            .env("XDG_CACHE_HOME", self.sandbox.path().join("cache"))
            .env("CHAT_STASHER_REGISTRY", &registry);
        if incremental {
            command.arg("--incremental");
        }
        let out = command.output().unwrap();
        assert!(
            matches!(out.status.code(), Some(0 | 3)),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::read(self.index_path()).unwrap()
    }

    /// One incremental build, then a full one; both must give the same bytes.
    fn row(&self, id: &str) -> ActivityRow {
        let incremental = self.build(true);
        let full = self.build(false);
        assert_eq!(incremental, full, "incremental and full rebuild disagree");
        String::from_utf8(full)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<ActivityRow>(line).unwrap())
            .find(|row| row.session_id == id)
            .unwrap()
    }
}

fn cc(minute: u32, text: &str) -> String {
    format!(
        r#"{{"parentUuid":null,"sessionId":"s","type":"user","message":{{"role":"user","content":"{text}"}},"uuid":"u{minute}","timestamp":"2025-01-15T12:{minute:02}:00Z","cwd":"/x","version":"1.0.31"}}"#
    )
}

fn codex(minute: u32) -> String {
    format!(
        r#"{{"timestamp":"2025-01-15T12:{minute:02}:00Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"m{minute}"}}]}}}}"#
    )
}

/// 2025-01-15T12:00:00Z.
const NOON: i64 = 1_736_942_400;

fn at(minute: i64) -> Option<i64> {
    Some(NOON + minute * 60)
}

fn id_of(harness: &str) -> String {
    format!("{harness}.{MACHINE}.019bf00d-97b6-7eb2-9bf8-eacbacc0a00a")
}

/// Seal two shards, index, reclaim, resume with one more shard. Returns the
/// row a stage that was never reclaimed would have, for comparison.
fn resume_after_reclaim(harness: &str, line: fn(u32) -> String) -> (Stage, ActivityRow) {
    let id = id_of(harness);
    let whole = Stage::new();
    let stage = Stage::new();
    for target in [&whole, &stage] {
        target.seal(&id, &[line(1), line(2)]);
        target.seal(&id, &[line(3)]);
    }
    stage.row(&id);
    stage.reclaim(&id);
    for target in [&whole, &stage] {
        target.seal(&id, &[line(10), line(11)]);
    }
    let expected = whole.row(&id);
    (stage, expected)
}

fn assert_same_as_whole(row: &ActivityRow, whole: &ActivityRow) {
    assert_eq!(row.first_unix, whole.first_unix, "start");
    assert_eq!(row.last_unix, whole.last_unix, "end");
    assert_eq!(row.line_count, whole.line_count, "lines");
    assert_eq!(row.time_source, whole.time_source);
    assert_eq!(row.title, whole.title);
    assert_eq!(row.dimensions, whole.dimensions);
}

fn claude_line(minute: u32) -> String {
    cc(minute, &format!("prompt {minute}"))
}

#[test]
fn a_resumed_claude_code_session_keeps_its_whole_row() {
    let (stage, whole) = resume_after_reclaim("claude-code", claude_line);
    let row = stage.row(&id_of("claude-code"));
    assert_eq!((row.first_unix, row.last_unix), (at(1), at(11)));
    assert_eq!(row.line_count, 5);
    assert_same_as_whole(&row, &whole);
}

#[test]
fn a_resumed_codex_session_keeps_its_whole_row() {
    let (stage, whole) = resume_after_reclaim("codex", codex);
    let row = stage.row(&id_of("codex"));
    assert_eq!((row.first_unix, row.last_unix), (at(1), at(11)));
    assert_eq!(row.line_count, 5);
    assert_same_as_whole(&row, &whole);
}

#[test]
fn several_reclaim_and_resume_cycles_count_every_shard_once() {
    let id = id_of("claude-code");
    let (stage, _) = resume_after_reclaim("claude-code", claude_line);
    for (cycle, expected_lines) in [(1u32, 6u64), (2, 7), (3, 8)] {
        stage.row(&id);
        stage.reclaim(&id);
        // Carried with no body at all.
        assert_eq!(stage.row(&id).line_count, expected_lines - 1);
        stage.seal(&id, &[claude_line(20 + cycle)]);
        for _ in 0..2 {
            let row = stage.row(&id);
            assert_eq!(row.line_count, expected_lines, "cycle {cycle}");
            assert_eq!(
                (row.first_unix, row.last_unix),
                (at(1), at(i64::from(20 + cycle)))
            );
            assert_eq!(row.time_source, TimeSource::Exact);
        }
    }
    // A second shard of the same tail adds only itself.
    stage.seal(&id, &[claude_line(30)]);
    assert_eq!(stage.row(&id).line_count, 9);
}

#[test]
fn a_tail_no_index_build_saw_before_its_reclaim_is_marked_partial() {
    let id = id_of("claude-code");
    let stage = Stage::new();
    stage.seal(&id, &[claude_line(1), claude_line(2)]);
    stage.row(&id);
    // Sealed after the last index build, so the row never covered it.
    stage.seal(&id, &[claude_line(3)]);
    stage.reclaim(&id);
    stage.seal(&id, &[claude_line(10)]);

    let row = stage.row(&id);
    assert_eq!((row.first_unix, row.last_unix), (at(1), at(10)));
    assert_eq!(
        row.line_count, 2,
        "a lower bound, never a sum it cannot prove"
    );
    assert!(
        matches!(row.time_source, TimeSource::PartialRange { .. }),
        "{:?}",
        row.time_source
    );
}

#[test]
fn a_tail_with_no_earlier_row_has_an_unknown_time() {
    let id = id_of("codex");
    let stage = Stage::new();
    stage.seal(&id, &[codex(1)]);
    stage.reclaim(&id);
    stage.seal(&id, &[codex(10)]);

    for _ in 0..2 {
        let row = stage.row(&id);
        assert!(
            matches!(row.time_source, TimeSource::Unknown { .. }),
            "{:?}",
            row.time_source
        );
        assert_eq!((row.first_unix, row.last_unix), (None, None));
        assert_eq!(row.line_count, 1);
    }
}

/// Without the list of reclaimed shards: what an older reclaim left.
#[test]
fn a_tail_left_by_a_reclaim_that_kept_no_shard_list_is_still_joined() {
    let id = id_of("codex");
    let (stage, whole) = resume_after_reclaim("codex", codex);
    fs::remove_file(store::session_shard_dir(&stage.path, MACHINE, &id).join("reclaimed-shards"))
        .unwrap();
    assert_same_as_whole(&stage.row(&id), &whole);
}

#[test]
fn a_session_sealed_again_from_its_start_is_not_counted_twice() {
    let id = id_of("claude-code");
    let stage = Stage::new();
    stage.seal(&id, &[claude_line(1), claude_line(2)]);
    stage.row(&id);
    stage.reclaim(&id);
    stage.seal(&id, &[claude_line(1), claude_line(2), claude_line(3)]);

    let row = stage.row(&id);
    assert_eq!(row.line_count, 3);
    assert_eq!((row.first_unix, row.last_unix), (at(1), at(3)));
    assert_eq!(row.time_source, TimeSource::Exact);
    // And the next cycle still adds only the new shard.
    stage.reclaim(&id);
    stage.seal(&id, &[claude_line(4)]);
    assert_eq!(stage.row(&id).line_count, 4);
}

/// Only the latest reclaim leaves its shard digests in the manifest, so the
/// earlier ones have to be remembered for a later restart to be recognised.
#[test]
fn a_restart_after_several_cycles_is_still_recognised() {
    let id = id_of("claude-code");
    let stage = Stage::new();
    for minute in [1, 2] {
        stage.seal(&id, &[claude_line(minute)]);
        stage.row(&id);
        stage.reclaim(&id);
    }
    stage.seal(&id, &[claude_line(1), claude_line(2), claude_line(3)]);

    let row = stage.row(&id);
    assert_eq!(row.line_count, 3);
    assert_eq!(row.time_source, TimeSource::Exact);
}

#[test]
fn an_opencode_tail_keeps_what_the_earlier_row_knew() {
    let id = format!("opencode.{MACHINE}.ses_tail");
    let record = |kind: RecordKind, native: &str, value: serde_json::Value| {
        String::from_utf8(record_line("ses_tail", kind, native, &value))
            .unwrap()
            .trim_end()
            .to_string()
    };
    let session = |updated: i64| {
        record(
            RecordKind::Session,
            "ses_tail",
            serde_json::json!({"id": "ses_tail", "time_created": NOON * 1000,
                "time_updated": updated, "title": "fixture"}),
        )
    };
    let stage = Stage::new();
    stage.seal(&id, &[session((NOON + 60) * 1000)]);
    let before = stage.row(&id);
    assert_eq!(before.first_unix, Some(NOON));
    stage.reclaim(&id);
    stage.seal(&id, &[session((NOON + 120) * 1000)]);

    let row = stage.row(&id);
    assert_eq!(
        (row.first_unix, row.last_unix),
        (before.first_unix, before.last_unix)
    );
    assert_eq!(row.line_count, before.line_count);
    assert!(
        matches!(row.time_source, TimeSource::PartialRange { .. }),
        "{:?}",
        row.time_source
    );
    assert!(matches!(
        row.title,
        Some(SessionTitle::Known { .. } | SessionTitle::NoLabelRecorded)
    ));
}

/// A stage nothing was reclaimed from gets no extra file.
#[test]
fn a_stage_without_a_reclaim_records_nothing_beside_the_index() {
    let id = id_of("claude-code");
    let stage = Stage::new();
    stage.seal(&id, &[claude_line(1)]);
    stage.row(&id);
    let meta: &Path = &stage.path.join("meta").join(MACHINE);
    assert!(!meta.join(".activity-index-earlier-v1.json").exists());
}

/// Another session's reclaim rewrites the manifest row of a tail to describe
/// the tail itself. The row must not turn back into a whole session.
#[test]
fn a_tail_the_manifest_was_refreshed_to_is_still_a_tail() {
    let id = id_of("claude-code");
    let stage = Stage::new();
    stage.seal(&id, &[claude_line(1)]);
    stage.reclaim(&id);
    stage.seal(&id, &[claude_line(10)]);
    let fresh = manifest::generate_manifest(&stage.path, MACHINE).unwrap();
    manifest::write_manifest(&stage.path, MACHINE, &fresh).unwrap();

    let row = stage.row(&id);
    assert!(
        matches!(row.time_source, TimeSource::Unknown { .. }),
        "{:?}",
        row.time_source
    );
}

/// The same with a row an earlier build measured from the tail, and a manifest
/// row too old to list its shards: the tail must not be added to itself.
#[test]
fn a_tail_row_is_not_added_to_the_tail_it_measured() {
    let id = id_of("claude-code");
    let stage = Stage::new();
    stage.seal(&id, &[claude_line(1)]);
    stage.reclaim(&id);
    stage.seal(&id, &[claude_line(10)]);
    // What the earlier build saw: no reason to think this is a tail.
    fs::remove_file(manifest::manifest_path(&stage.path, MACHINE)).unwrap();
    assert_eq!(stage.row(&id).line_count, 1);
    let mut fresh = manifest::generate_manifest(&stage.path, MACHINE).unwrap();
    for row in &mut fresh {
        row.shard_identities.clear();
    }
    manifest::write_manifest(&stage.path, MACHINE, &fresh).unwrap();

    let row = stage.row(&id);
    assert_eq!(row.line_count, 1);
    assert!(
        matches!(row.time_source, TimeSource::PartialRange { .. }),
        "{:?}",
        row.time_source
    );
}

#[test]
fn an_unreadable_record_of_reclaimed_totals_is_set_aside_and_nothing_is_summed() {
    let id = id_of("claude-code");
    let stage = Stage::new();
    stage.seal(&id, &[claude_line(1), claude_line(2)]);
    stage.seal(&id, &[claude_line(3)]);
    stage.row(&id);
    stage.reclaim(&id);
    let record = stage
        .index_path()
        .with_file_name(".activity-index-earlier-v1.json");
    fs::write(&record, "not json").unwrap();
    stage.seal(&id, &[claude_line(10), claude_line(11)]);

    let row = stage.row(&id);
    assert_eq!(row.line_count, 3, "a lower bound, never 3 + 2");
    assert!(
        matches!(row.time_source, TimeSource::PartialRange { .. }),
        "{:?}",
        row.time_source
    );
    assert!(record.with_extension("json.unreadable").is_file());
    // The next build reads the record written in its place.
    assert_eq!(stage.row(&id).line_count, 3);
}
