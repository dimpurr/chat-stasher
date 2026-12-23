//! Lossless reader for Antigravity's per-conversation SQLite store
//! (`<surface>/conversations/<id>.db`).
//!
//! The values are protobuf with no published schema, so nothing is decoded:
//! every row of every table is emitted as it is stored, and each line says so
//! (`"encoding":"raw"`). Tables this reader has never seen are exported the
//! same way.
//!
//! Three outcomes stay distinct: an error (we do not know what the store
//! holds), [`DbRead::NoSteps`] (read completely, holds no conversation) and
//! [`DbRead::Conversation`].
//!
//! The same id names `<surface>/brain/<id>/`. A conversation that also has a
//! transcript there is left to the transcript source, so it is never two
//! sessions: see [`conversations_without_transcript`].

use anyhow::{bail, Context, Result};
use base64::Engine as _;
use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Schema string carried by every exported line.
pub const ROW_SCHEMA: &str = "chat-stasher.antigravity-db.v1";

/// Tables a freshly created conversation already fills, before any step.
const PREAMBLE_TABLES: [&str; 2] = ["trajectory_meta", "trajectory_metadata_blob"];

/// What a completely read store holds.
#[derive(Debug, PartialEq, Eq)]
pub enum DbRead {
    /// The `steps` table exists and is empty, and so is every other table
    /// except the preamble ones.
    NoSteps,
    /// JSONL: per table, one `table` line carrying its `CREATE` statement,
    /// then one `row` line per row.
    Conversation { rows: u64, jsonl: Vec<u8> },
}

/// The conversation id, which is the file stem of `<id>.db`.
pub fn conversation_id(path: &Path) -> Option<&str> {
    if path.extension()? != "db" {
        return None;
    }
    path.file_stem()?.to_str()
}

/// The `<id>.db` files under `surface_root` whose conversation has no
/// transcript, sorted by id. A directory or transcript that cannot be examined
/// is an error, not an absence.
pub fn conversations_without_transcript(surface_root: &Path) -> Result<Vec<PathBuf>> {
    let directory = surface_root.join("conversations");
    let mut found = Vec::new();
    for entry in fs::read_dir(&directory).context("list the conversation stores")? {
        let path = entry.context("list the conversation stores")?.path();
        let Some(id) = conversation_id(&path) else {
            continue;
        };
        let transcript = surface_root
            .join("brain")
            .join(id)
            .join(".system_generated/logs/transcript.jsonl");
        if !transcript
            .try_exists()
            .context("look for the conversation's transcript")?
        {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Read one conversation store without writing to it or beside it.
pub fn read_conversation_db(path: &Path) -> Result<DbRead> {
    let id = conversation_id(path).context("not a <conversation-id>.db path")?;
    let before = fingerprint(path)?;
    // A WAL store with no `-wal` cannot be opened `mode=ro` (SQLite would have
    // to create `-shm`). `immutable=1` reads it, but ignores any log, so it is
    // used only when there is none.
    let has_log = sibling(path, "-wal").try_exists()? || sibling(path, "-journal").try_exists()?;
    let connection = open(path, !has_log)?;
    let read = export(&connection, id)?;
    drop(connection);
    if !has_log && (fingerprint(path)? != before || sibling(path, "-wal").try_exists()?) {
        bail!("the store changed while it was being read");
    }
    Ok(read)
}

fn fingerprint(path: &Path) -> Result<(u64, SystemTime)> {
    let metadata = fs::metadata(path).context("stat the conversation store")?;
    Ok((metadata.len(), metadata.modified()?))
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn open(path: &Path, immutable: bool) -> Result<Connection> {
    let mut uri = String::from("file:");
    for c in path.to_str().context("store path is not UTF-8")?.chars() {
        match c {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3f"),
            '#' => uri.push_str("%23"),
            '\\' => uri.push('/'),
            other => uri.push(other),
        }
    }
    uri.push_str("?mode=ro");
    if immutable {
        uri.push_str("&immutable=1");
    }
    Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .context("open the conversation store read-only")
}

fn quoted(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn export(connection: &Connection, id: &str) -> Result<DbRead> {
    // One snapshot across all tables.
    let transaction = connection.unchecked_transaction()?;
    let tables: Vec<(String, String)> = transaction
        .prepare(
            "SELECT name, sql FROM sqlite_master \
             WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
             ORDER BY name",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;

    let mut jsonl = Vec::new();
    let mut rows = 0u64;
    let mut has_steps_table = false;
    let mut has_content = false;
    for (table, sql) in &tables {
        has_steps_table |= table == "steps";
        push_line(
            &mut jsonl,
            &json!({"schema": ROW_SCHEMA, "conversation_id": id, "kind": "table",
                    "table": table, "sql": sql}),
        )?;
        // `rowid` order is stable across reads; a WITHOUT ROWID table is
        // already returned in primary-key order.
        let name = quoted(table);
        let mut statement = transaction
            .prepare(&format!("SELECT * FROM {name} ORDER BY rowid"))
            .or_else(|_| transaction.prepare(&format!("SELECT * FROM {name}")))?;
        let columns: Vec<String> = statement
            .column_names()
            .iter()
            .map(|column| column.to_string())
            .collect();
        let mut cursor = statement.query([])?;
        while let Some(row) = cursor.next()? {
            let mut values = Map::new();
            for (index, column) in columns.iter().enumerate() {
                values.insert(column.clone(), raw_value(row.get_ref(index)?));
            }
            push_line(
                &mut jsonl,
                &json!({"schema": ROW_SCHEMA, "conversation_id": id, "kind": "row",
                        "table": table, "encoding": "raw", "row": values}),
            )?;
            rows += 1;
            has_content |= !PREAMBLE_TABLES.contains(&table.as_str());
        }
    }
    Ok(if has_steps_table && !has_content {
        DbRead::NoSteps
    } else {
        DbRead::Conversation { rows, jsonl }
    })
}

/// SQLite's storage classes stay distinguishable: blobs and non-UTF-8 text are
/// wrapped objects, so neither can be mistaken for a string.
fn raw_value(value: ValueRef<'_>) -> Value {
    let base64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => Value::from(number),
        ValueRef::Real(number) => match serde_json::Number::from_f64(number) {
            Some(number) => Value::Number(number),
            None => json!({"real": number.to_string()}),
        },
        ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => Value::from(text),
            Err(_) => json!({"text_base64": base64(bytes)}),
        },
        ValueRef::Blob(bytes) => json!({"blob_base64": base64(bytes)}),
    }
}

fn push_line(out: &mut Vec<u8>, line: &Value) -> Result<()> {
    serde_json::to_writer(&mut *out, line)?;
    out.push(b'\n');
    Ok(())
}
