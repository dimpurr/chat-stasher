//! Antigravity `conversations/<id>.db` reader, on synthetic stores only.

// Included by path until the module is declared in `lib.rs`.
#[path = "../src/antigravity_db.rs"]
mod antigravity_db;

use antigravity_db::{
    conversation_id, conversations_without_transcript, read_conversation_db, DbRead, ROW_SCHEMA,
};
use base64::Engine as _;
use rusqlite::Connection;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const ID: &str = "00000000-0000-4000-8000-000000000001";

fn store(directory: &Path, id: &str) -> (PathBuf, Connection) {
    let path = directory.join(format!("{id}.db"));
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE steps (idx integer PRIMARY KEY, step_payload blob);
             CREATE TABLE trajectory_meta (trajectory_id text PRIMARY KEY);
             CREATE TABLE trajectory_metadata_blob (id text PRIMARY KEY, data blob);
             INSERT INTO trajectory_meta VALUES ('t');
             INSERT INTO trajectory_metadata_blob VALUES ('main', x'0a00');",
        )
        .unwrap();
    (path, connection)
}

fn lines(read: DbRead) -> Vec<Value> {
    let DbRead::Conversation { jsonl, .. } = read else {
        panic!("expected a conversation");
    };
    jsonl
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}

fn rows_of<'a>(lines: &'a [Value], table: &str) -> Vec<&'a Value> {
    lines
        .iter()
        .filter(|line| line["kind"] == "row" && line["table"] == table)
        .collect()
}

#[test]
fn a_store_without_steps_is_measured_empty() {
    let directory = tempfile::tempdir().unwrap();
    let (path, connection) = store(directory.path(), ID);
    drop(connection);
    assert_eq!(read_conversation_db(&path).unwrap(), DbRead::NoSteps);
}

#[test]
fn an_unreadable_store_is_an_error_not_empty() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(format!("{ID}.db"));
    assert!(read_conversation_db(&path).is_err());
    fs::write(
        &path,
        b"not a database, long enough to be refused by sqlite",
    )
    .unwrap();
    assert!(read_conversation_db(&path).is_err());
}

#[test]
fn rows_are_kept_raw_and_byte_exact() {
    let directory = tempfile::tempdir().unwrap();
    let (path, connection) = store(directory.path(), ID);
    let payload: Vec<u8> = (0..=255).collect();
    connection
        .execute("INSERT INTO steps VALUES (0, ?1)", [&payload])
        .unwrap();
    connection
        .execute_batch("INSERT INTO steps VALUES (1, CAST(x'ff' AS TEXT));")
        .unwrap();
    drop(connection);

    let first = read_conversation_db(&path).unwrap();
    assert_eq!(first, read_conversation_db(&path).unwrap());
    let lines = lines(first);
    let steps = rows_of(&lines, "steps");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["schema"], ROW_SCHEMA);
    assert_eq!(steps[0]["conversation_id"], ID);
    assert_eq!(steps[0]["encoding"], "raw");
    let decode = |value: &Value| {
        base64::engine::general_purpose::STANDARD
            .decode(value.as_str().unwrap())
            .unwrap()
    };
    assert_eq!(
        decode(&steps[0]["row"]["step_payload"]["blob_base64"]),
        payload
    );
    assert_eq!(
        decode(&steps[1]["row"]["step_payload"]["text_base64"]),
        [0xff]
    );
}

#[test]
fn an_unknown_table_with_rows_is_not_empty() {
    let directory = tempfile::tempdir().unwrap();
    let (path, connection) = store(directory.path(), ID);
    connection
        .execute_batch("CREATE TABLE later (v integer); INSERT INTO later VALUES (7);")
        .unwrap();
    drop(connection);
    let lines = lines(read_conversation_db(&path).unwrap());
    assert_eq!(rows_of(&lines, "later")[0]["row"]["v"], 7);
}

#[test]
fn a_closed_wal_store_is_read_without_creating_files() {
    let directory = tempfile::tempdir().unwrap();
    let (path, connection) = store(directory.path(), ID);
    connection
        .execute_batch("PRAGMA journal_mode=WAL; INSERT INTO steps VALUES (0, x'01');")
        .unwrap();
    drop(connection);
    let lines = lines(read_conversation_db(&path).unwrap());
    assert_eq!(rows_of(&lines, "steps").len(), 1);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn rows_still_in_the_log_of_a_live_store_are_read() {
    let directory = tempfile::tempdir().unwrap();
    let (path, connection) = store(directory.path(), ID);
    connection
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             INSERT INTO steps VALUES (0, x'01');",
        )
        .unwrap();
    let lines = lines(read_conversation_db(&path).unwrap());
    assert_eq!(rows_of(&lines, "steps").len(), 1);
    drop(connection);
}

#[test]
fn a_conversation_with_a_transcript_is_not_listed_twice() {
    let root = tempfile::tempdir().unwrap();
    let conversations = root.path().join("conversations");
    fs::create_dir(&conversations).unwrap();
    let other = "00000000-0000-4000-8000-000000000002";
    let (with_transcript, _) = store(&conversations, ID);
    let (without, _) = store(&conversations, other);
    let logs = root
        .path()
        .join("brain")
        .join(ID)
        .join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("transcript.jsonl"), b"{}\n").unwrap();

    assert_eq!(conversation_id(&with_transcript), Some(ID));
    assert_eq!(
        conversations_without_transcript(root.path()).unwrap(),
        vec![without]
    );
    assert!(conversations_without_transcript(&root.path().join("absent")).is_err());
}
