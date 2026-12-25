//! What this stage already sealed under one `install_id`, kept as a small
//! record so the `install-conflict` check does not re-read the stage on every
//! browser save.
//!
//! The record is `<stage>/ext-status/.install-identity/<sha256>.record`. It
//! lives in the stage because it describes the stage; a stage reclaim removes
//! shard bodies and leaves it, so it stays valid after them. The hidden
//! directory and the non-`.json` suffix keep it away from everything that reads
//! `ext-status/` reports, in this build and in older ones.
//!
//! Every caller holds the stage write lock from the check until the shard is
//! sealed, so two hosts sealing the first bundle of one install id are
//! serialised: the second reads what the first recorded.
//!
//! The record only spares a scan. Missing, unreadable or damaged, it is rebuilt
//! from the sealed shards, never read as "no conflict". It is replaced before
//! the shard is written, so it cannot lag behind what the stage holds; a seal
//! that then fails leaves a claim recorded that no shard carries.

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::store;

const RECORD_SCHEMA: &str = "chat-stasher/install-identity@1";

/// How every sealed inbox record begins (`schema` is its first field). Shards
/// of the other stage writers hold a harness's own lines and carry no install
/// identity, so the scan reads no more of them than this.
const INBOX_RECORD_PREFIX: &[u8] = br#"{"schema":"chat-stasher/inbox@"#;

/// The label the extension writes while the user has not named the browser
/// profile yet (schema: `contracts/inbox.schema.json`, `profile_label`). It is
/// a placeholder, not a claim about which browser profile produced the
/// bundle, so it can neither establish nor violate an identity binding.
const UNNAMED_PROFILE_LABEL: &str = "Unnamed profile";

#[cfg(test)]
thread_local! {
    /// Shards the scan opened on this thread.
    static SHARDS_OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    schema: String,
    install_id: String,
    /// Every browser sealed under this id; `None` is a shard that named none.
    /// More than one can only come from shards sealed before this check.
    browsers: BTreeSet<Option<String>>,
    /// Every profile name the user gave; the placeholder is never stored.
    profile_labels: BTreeSet<String>,
}

impl Record {
    fn empty(install_id: &str) -> Self {
        Self {
            schema: RECORD_SCHEMA.into(),
            install_id: install_id.into(),
            browsers: BTreeSet::new(),
            profile_labels: BTreeSet::new(),
        }
    }

    fn add(&mut self, browser: Option<&str>, profile_label: Option<&str>) {
        self.browsers.insert(browser.map(str::to_string));
        if let Some(label) = profile_label.filter(|label| *label != UNNAMED_PROFILE_LABEL) {
            self.profile_labels.insert(label.into());
        }
    }

    fn conflicts(&self, browser: &str, profile_label: &str) -> bool {
        self.browsers
            .iter()
            .any(|saved| saved.as_deref() != Some(browser))
            || (profile_label != UNNAMED_PROFILE_LABEL
                && self
                    .profile_labels
                    .iter()
                    .any(|saved| saved != profile_label))
    }
}

/// An accepted identity whose record may still have to be written.
#[derive(Debug)]
pub(crate) struct Accepted {
    path: PathBuf,
    changed: Option<Record>,
}

impl Accepted {
    /// Write the record, if this bundle changes it. Call under the same stage
    /// lock as [`check`], before the shard is written.
    pub(crate) fn record(&self) -> anyhow::Result<()> {
        match &self.changed {
            Some(record) => write(&self.path, record),
            None => Ok(()),
        }
    }
}

/// `Ok(None)` when the bundle conflicts with what the stage sealed under its
/// install id. The caller holds the stage write lock.
pub(crate) fn check(
    stage: &Path,
    install_id: &str,
    browser: &str,
    profile_label: &str,
) -> anyhow::Result<Option<Accepted>> {
    let path = record_path(stage, install_id);
    let stored = read(&path, install_id);
    let rebuilt = stored.is_none();
    let mut record = match stored {
        Some(record) => record,
        None => scan(stage, install_id)?,
    };
    if record.conflicts(browser, profile_label) {
        // Kept, so that the refused browser's retries do not scan again.
        if rebuilt {
            write(&path, &record)?;
        }
        return Ok(None);
    }
    let before = record.clone();
    record.add(Some(browser), Some(profile_label));
    let changed = (rebuilt || record != before).then_some(record);
    Ok(Some(Accepted { path, changed }))
}

fn record_path(stage: &Path, install_id: &str) -> PathBuf {
    // Hashed: the id arrives in a bundle and must not choose a path.
    let mut name = String::new();
    for byte in Sha256::digest(install_id.as_bytes()) {
        name.push_str(&format!("{byte:02x}"));
    }
    stage
        .join("ext-status")
        .join(".install-identity")
        .join(format!("{name}.record"))
}

/// `None` = no usable record, which only ever means "scan".
fn read(path: &Path, install_id: &str) -> Option<Record> {
    let bytes = fs::read(path).ok()?;
    let record: Record = serde_json::from_slice(&bytes).ok()?;
    (record.schema == RECORD_SCHEMA
        && record.install_id == install_id
        && !record.browsers.is_empty())
    .then_some(record)
}

fn write(path: &Path, record: &Record) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(record).context("serialise install identity record")?;
    crate::audit_store::durable_replace(path, &bytes)
        .with_context(|| format!("write install identity record {}", path.display()))
}

/// The three fields of a sealed record the check needs; the rest, the body
/// included, is skipped without being built.
#[derive(Deserialize)]
struct SealedIdentity {
    install_id: Option<String>,
    browser: Option<String>,
    profile_label: Option<String>,
}

/// Collect what the sealed shards say about `install_id`, one line in memory at
/// a time. Old shards without these fields establish nothing.
fn scan(stage: &Path, install_id: &str) -> anyhow::Result<Record> {
    let mut record = Record::empty(install_id);
    let sessions = stage.join(store::SESSIONS_DIR);
    let machines = match fs::read_dir(&sessions) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(record),
        Err(error) => return Err(error).with_context(|| format!("read {}", sessions.display())),
    };
    let mut line = Vec::new();
    for machine in machines {
        let machine = machine?;
        if !machine.file_type()?.is_dir() {
            continue;
        }
        for session in fs::read_dir(machine.path())? {
            let session = session?;
            if !session.file_type()?.is_dir() {
                continue;
            }
            for (_, shard) in store::sealed_shard_entries(&session.path())? {
                scan_shard(&shard, &mut line, &mut record)
                    .with_context(|| format!("read install provenance from {}", shard.display()))?;
            }
        }
    }
    Ok(record)
}

fn scan_shard(shard: &Path, line: &mut Vec<u8>, record: &mut Record) -> std::io::Result<()> {
    #[cfg(test)]
    SHARDS_OPENED.with(|opened| opened.set(opened.get() + 1));
    let mut file = fs::File::open(shard)?;
    line.clear();
    (&mut file)
        .take(INBOX_RECORD_PREFIX.len() as u64)
        .read_to_end(line)?;
    if line.as_slice() != INBOX_RECORD_PREFIX {
        return Ok(());
    }
    let mut reader = BufReader::new(file);
    loop {
        // The first pass appends to the prefix already read.
        if reader.read_until(b'\n', line)? == 0 && line.is_empty() {
            return Ok(());
        }
        if let Ok(sealed) = serde_json::from_slice::<SealedIdentity>(line) {
            if sealed.install_id.as_deref() == Some(record.install_id.as_str()) {
                record.add(sealed.browser.as_deref(), sealed.profile_label.as_deref());
            }
        }
        line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::{seal_payload, SealError, SealOutcome};

    const MACHINE: &str = "mbp-test";
    const INSTALL: &str = "install-fixture";

    fn seal(stage: &Path, session: &str, browser: &str, label: &str) -> Result<(), SealError> {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "schema": "chat-stasher/inbox@2",
            "platform": "deepseek",
            "sessionId": session,
            "install_id": INSTALL,
            "browser": browser,
            "profile_label": label,
            "parsed": {"hasJson": false, "keys": []},
            "raw": {"text": "synthetic", "bytes": 9},
        }))
        .unwrap();
        let name = format!("deepseek-{session}.json");
        seal_payload(&name, &bytes, stage, MACHINE, 1000, None, None).map(|outcome| {
            assert!(matches!(outcome, SealOutcome::Stored(_)));
        })
    }

    fn refused(result: Result<(), SealError>) -> bool {
        matches!(result, Err(SealError::IdentityCollision))
    }

    #[test]
    fn the_record_alone_keeps_refusing_after_the_shards_are_gone() {
        let stage = tempfile::TempDir::new().unwrap();
        let stage = stage.path();
        seal(stage, "first", "Chrome", UNNAMED_PROFILE_LABEL).unwrap();
        seal(stage, "named", "Chrome", "Work").unwrap();
        fs::remove_dir_all(stage.join(store::SESSIONS_DIR)).unwrap();

        assert!(refused(seal(stage, "other-browser", "Firefox", "Work")));
        assert!(refused(seal(stage, "other-name", "Chrome", "Personal")));
        seal(stage, "same-name", "Chrome", "Work").unwrap();
        seal(stage, "unnamed", "Chrome", UNNAMED_PROFILE_LABEL).unwrap();
    }

    #[test]
    fn a_damaged_record_is_rebuilt_from_the_shards() {
        let stage = tempfile::TempDir::new().unwrap();
        let stage = stage.path();
        seal(stage, "first", "Chrome", "Work").unwrap();
        let path = record_path(stage, INSTALL);
        fs::write(&path, b"{\"schema\":").unwrap();

        assert!(refused(seal(stage, "other", "Chrome", "Personal")));
        let rebuilt = read(&path, INSTALL).expect("the scan's answer is kept");
        assert_eq!(rebuilt.profile_labels, BTreeSet::from(["Work".to_string()]));
    }

    /// A stage written before the record existed, beside another writer's
    /// shard, which is not an inbox record and establishes nothing.
    #[test]
    fn shards_without_a_record_still_refuse_after_an_upgrade() {
        let stage = tempfile::TempDir::new().unwrap();
        let stage = stage.path();
        seal(stage, "first", "Chrome", "Work").unwrap();
        fs::remove_dir_all(stage.join("ext-status")).unwrap();
        let foreign = store::session_shard_dir(stage, MACHINE, "codex.synthetic").join("000");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(
            foreign.join(store::shard_filename(1)),
            format!("{{\"install_id\":\"{INSTALL}\",\"browser\":\"Firefox\"}}\n"),
        )
        .unwrap();

        assert!(refused(seal(stage, "other", "Firefox", "Work")));
        seal(stage, "same", "Chrome", "Work").unwrap();
    }

    #[test]
    fn a_later_save_opens_no_shard_to_decide_the_identity() {
        let stage = tempfile::TempDir::new().unwrap();
        let stage = stage.path();
        seal(stage, "first", "Chrome", "Work").unwrap();
        // Were the first shard read again, it would now refuse the next save.
        let dir = store::session_shard_dir(stage, MACHINE, "deepseek.first");
        let (_, shard) = store::sealed_shard_entries(&dir).unwrap().remove(0);
        let altered = fs::read_to_string(&shard)
            .unwrap()
            .replace("\"browser\":\"Chrome\"", "\"browser\":\"Firefox\"");
        fs::write(&shard, altered).unwrap();
        let opened = SHARDS_OPENED.with(std::cell::Cell::get);

        seal(stage, "second", "Chrome", "Work").unwrap();
        assert_eq!(SHARDS_OPENED.with(std::cell::Cell::get), opened);
    }

    #[test]
    fn two_first_saves_at_once_cannot_both_claim_one_install_id() {
        for _ in 0..20 {
            let stage = tempfile::TempDir::new().unwrap();
            let start = std::sync::Barrier::new(2);
            let results: Vec<_> = std::thread::scope(|scope| {
                [("a", "Chrome"), ("b", "Firefox")]
                    .map(|(session, browser)| {
                        let (stage, start) = (stage.path(), &start);
                        scope.spawn(move || {
                            start.wait();
                            seal(stage, session, browser, "Work")
                        })
                    })
                    .map(|handle| handle.join().unwrap())
                    .into_iter()
                    .collect()
            });
            assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
            assert!(results.into_iter().any(refused));
        }
    }
}
