//! Durable record of what the weekly `reclaim-stage` did (W1012 / SG-1 C1④+ C2).
//!
//! Before this file, a blocked reclaim left exactly one trace: lines in
//! `reclaim-stage.log`, a file nobody reads until the disk is full (46 §2's
//! finding). This module writes one small JSON record after every
//! completed reclaim attempt — success, blocked, or refused — so `status`,
//! `doctor` and the menu bar can say what the weekly job actually did
//! without opening a log, and C2's "two consecutive blocked runs produce a
//! system notification" has a number to count from.
//!
//! The record is a single file, overwritten per attempt, never appended:
//! `reclaim-stage.log` gets truncated at the 5 MiB cap by its own timer
//! preamble, so anything that must survive belongs in a state file, not in
//! the log (SG-0's E6).
//!
//! Privacy: counts, byte totals, unix times, destination names, a
//! classifier slug and the health words (ADR-060 D7's snapshot). No
//! paths, no session ids, no error text bodies.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;

/// File name inside the state dir (`collect::default_state_dir()`).
pub const RECLAIM_STATE_FILE: &str = "reclaim-state.json";

/// Bumped whenever the shape below changes incompatibly. An unknown version
/// is treated as unreadable, never as a healthy record.
///
/// **v2 (ADR-060 D7, SG-2)** adds the run's per-destination health snapshot
/// ([`ReclaimAttempt::destination_health`]). A v1 record reads as
/// unreadable — unknown version, so the W1012g policy applies forward: the
/// streak alert says the record is unreadable rather than trusting a shape
/// this build cannot interpret for deletion-adjacent facts, and the next
/// completed reclaim rewrites it.
pub const RECLAIM_STATE_VERSION: u32 = 2;

/// When a weekly reclaim job is considered overdue: the fixed weekly slot
/// plus one full week of grace, so a single holiday-week holiday (an asleep
/// machine, a paused scheduler) is not an alarm — but the silent-failure
/// shape SG-0's E2 measured (the job failing to start, exit 128, no log
/// lines at all) cannot pass unnoticed for two consecutive weeks.
///
/// `reclaim-stage` itself is weekly by construction (`schedule.rs`'s
/// Sunday 03:17 slot), so this threshold is a constant rather than a
/// config knob; a machine that schedules it differently is a machine that
/// installed a different timer file, and the staleness wording names the
/// record's age rather than guessing the cadence.
pub const RECLAIM_OVERDUE_SECS: u64 = 8 * 86_400;

/// How this attempt ended. The three states a caller must keep apart:
/// `Ok` proves the destinations (a dry "ok" proved them too — nothing was
/// deleted, but nothing was blocked either), `Blocked` is the ADR-020
/// refusal (nothing deleted, held back recorded), `Refused` means the run
/// ended before candidates were even consulted (an unreadable stage
/// manifest, a crashed phase) — its hold-back is unknown, not zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReclaimOutcome {
    Ok,
    Blocked,
    Refused,
}

impl ReclaimOutcome {
    pub fn slug(self) -> &'static str {
        match self {
            ReclaimOutcome::Ok => "ok",
            ReclaimOutcome::Blocked => "blocked",
            ReclaimOutcome::Refused => "refused",
        }
    }
}

/// Why one destination blocked the reclaim, in the machine-readable shape
/// `cmd_reclaim_stage` already prints — `kind` is the block's own word, and
/// `error_kind` carries the ADR-023 classifier's verdict for the
/// unreachable/partial-read cases when the failure produced one, so the
/// reason a destination could not be consulted stays distinguishable from
/// "this is a credentials problem" without shipping error text bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReclaimBlock {
    pub destination: String,
    /// The block kind's word: `unreachable` / `partial-read` / `not-held` /
    /// `triple-mismatch` / `not-mirrored` (the mirror leg's word,
    /// [`crate::mirror::HELD_BACK_KIND`] — the mirror rows and the menu bar
    /// count this week's hold-back from this same field).
    pub kind: String,
    /// The ADR-023 classifier slug when the block carries an error it
    /// classified, otherwise absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    pub sessions: usize,
    pub bytes: u64,
}

/// One destination's health as the run classified it — ADR-060 D7's
/// snapshot of "what the run actually saw", so the surfaces can report a
/// destination the run never consulted (`degraded-not-consulted`) as that
/// state and never as an ordinary quiet row. `health` is D2's slug
/// vocabulary verbatim (`healthy` / `lagging` / `never-pushed` / `unknown`)
/// and `role` is D7's proof-role word (`must-prove` /
/// `degraded-not-consulted`); both are recorded as strings the way
/// [`ReclaimBlock::kind`] is, so the record is a witness, not a reader, of
/// the vocabulary.
///
/// Privacy: a destination name, two machine words. No paths, no session
/// ids, no error text bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReclaimDestinationHealth {
    pub destination: String,
    /// `healthy` / `lagging` / `never-pushed` / `unknown` (ADR-060 D2).
    pub health: String,
    /// `must-prove` / `degraded-not-consulted` (ADR-060 D7).
    pub role: String,
}

/// One completed reclaim attempt, as durable metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReclaimAttempt {
    pub version: u32,
    /// Wall-clock seconds since the epoch at the moment the attempt ended.
    pub finished_at_unix: u64,
    /// Whether this was `--apply` or a dry run.
    pub apply: bool,
    pub outcome: ReclaimOutcome,
    /// Blocked destinations in the order the report listed them. Empty for
    /// an `Ok` attempt, and for a `Refused` attempt whose reasons were not
    /// per-destination — and, since ADR-060, empty for the **empty-proof-
    /// set** refusal too (a `Blocked` attempt where every declared
    /// destination was degraded: the ≥1 guard deleted nothing, and the
    /// snapshot below is what names the destinations).
    pub blocked: Vec<ReclaimBlock>,
    /// The run's per-destination health snapshot (ADR-060 D7): one row per
    /// declared destination, in the order the report listed them. Absent
    /// when the run recorded no classification — an unknown, never
    /// "there were no destinations".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_health: Option<Vec<ReclaimDestinationHealth>>,
    /// Consecutive non-`Ok` attempts ending with this one. Written by
    /// `record` from the previous record; the counter survives crashes
    /// because it lives in the same overwrite the outcome does.
    pub consecutive_blocked: u32,
    /// Sessions / body bytes the report counted as reclaim candidates.
    ///
    /// Absent (not zero) for a `Refused` attempt: the run ended before the
    /// stage was surveyed, so zero would be a measurement it never made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate_bytes: Option<u64>,
}

/// What a read of the state file can tell us.
#[derive(Debug, Clone)]
pub enum ReclaimStateRead {
    Missing,
    Unreadable(String),
    Present(ReclaimAttempt),
}

pub fn reclaim_state_path(state_dir: &Path) -> std::path::PathBuf {
    state_dir.join(RECLAIM_STATE_FILE)
}

pub fn load(state_dir: &Path) -> ReclaimStateRead {
    let path = reclaim_state_path(state_dir);
    match fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ReclaimStateRead::Missing,
        Err(e) => ReclaimStateRead::Unreadable(e.kind().to_string()),
        Ok(bytes) => match serde_json::from_slice::<ReclaimAttempt>(&bytes) {
            Ok(state) if state.version == RECLAIM_STATE_VERSION => ReclaimStateRead::Present(state),
            Ok(state) => ReclaimStateRead::Unreadable(format!("unknown version {}", state.version)),
            Err(e) => ReclaimStateRead::Unreadable(format!("malformed json: {e}")),
        },
    }
}

/// Persist one attempt, computing `consecutive_blocked` from the record it
/// replaces. The file is one attempt deep on purpose — deeper history
/// belongs to a log, and the only streak this file exists to count is "how
/// many in a row did the weekly job fail to reclaim", which the overwrite
/// already answers.
pub fn record(state_dir: &Path, attempt: &ReclaimAttempt) -> anyhow::Result<()> {
    let mut attempt = attempt.clone();
    let previous = match load(state_dir) {
        ReclaimStateRead::Present(prev) if prev.version == RECLAIM_STATE_VERSION => {
            Some(prev.consecutive_blocked)
        }
        // An unreadable or absent predecessor both reset the streak to
        // this attempt alone — an unknown prefix is not a smaller number
        // (which would understate the streak) and not a larger one.
        _ => None,
    };
    attempt.consecutive_blocked = match attempt.outcome {
        ReclaimOutcome::Ok => 0,
        _ => previous.map_or(1, |count| count.saturating_add(1)),
    };
    save(state_dir, &attempt)
}

/// Persist crash-safely: temp file + rename, same shape as `runstate::save`.
fn save(state_dir: &Path, attempt: &ReclaimAttempt) -> anyhow::Result<()> {
    fs::create_dir_all(state_dir)
        .with_context(|| format!("create state dir {}", state_dir.display()))?;
    let path = reclaim_state_path(state_dir);
    let tmp = path.with_file_name(format!(".{RECLAIM_STATE_FILE}.tmp"));
    let bytes = serde_json::to_vec_pretty(attempt).context("serialise reclaim state")?;
    let mut file = fs::File::create(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &path)?;
    Ok(())
}

// ---------------------------------------------------------------- per stage
//
// ADR-067 D4: one record per stage, `reclaim-state-<stage id>.json`, beside the
// single v2 record above, which older binaries keep reading and which this code
// never rewrites. [`ReclaimAttempt`] and [`ReclaimOutcome`] stay as they are
// for the v2 file; the per-stage types add the `deferred` outcome, the
// started mark, the first-seen time, the last successful applied reclaim and
// the destinations owed a `dest-init`. Only applied attempts are recorded.

/// Version of the per-stage record.
pub const STAGE_RECORD_VERSION: u32 = 3;

/// How an attempt on one stage ended. [`ReclaimOutcome`] plus `Deferred`: the
/// proof passed but the stage was in use, so nothing was deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StageOutcome {
    Ok,
    Blocked,
    Refused,
    Deferred,
}

impl StageOutcome {
    pub fn slug(self) -> &'static str {
        match self {
            StageOutcome::Ok => "ok",
            StageOutcome::Blocked => "blocked",
            StageOutcome::Refused => "refused",
            StageOutcome::Deferred => "deferred",
        }
    }
}

impl From<ReclaimOutcome> for StageOutcome {
    fn from(outcome: ReclaimOutcome) -> Self {
        match outcome {
            ReclaimOutcome::Ok => StageOutcome::Ok,
            ReclaimOutcome::Blocked => StageOutcome::Blocked,
            ReclaimOutcome::Refused => StageOutcome::Refused,
        }
    }
}

/// The last applied attempt on one stage. No `finished_at_unix` and no
/// `outcome` means it was started and never finished (killed, panicked), or is
/// still running under the reclaim lock.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageAttempt {
    pub started_at_unix: u64,
    pub finished_at_unix: Option<u64>,
    pub outcome: Option<StageOutcome>,
    /// How long the attempt took, by a clock that does not jump. Absent for
    /// one that never finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub blocked: Vec<ReclaimBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_health: Option<Vec<ReclaimDestinationHealth>>,
    /// Absent, not zero, when the stage was never surveyed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_bytes: Option<u64>,
}

/// What [`record_finished`] is told about an attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageResult {
    /// `false`: a dry run, which changes nothing in the record.
    pub apply: bool,
    pub finished_at_unix: u64,
    pub outcome: StageOutcome,
    pub duration_ms: Option<u64>,
    pub blocked: Vec<ReclaimBlock>,
    pub destination_health: Option<Vec<ReclaimDestinationHealth>>,
    pub candidates: Option<usize>,
    pub candidate_bytes: Option<u64>,
}

/// Everything remembered about reclaiming one stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRecord {
    pub version: u32,
    /// When the `auto` policy was first seen for this stage.
    pub first_seen_unix: Option<u64>,
    pub last_attempt: Option<StageAttempt>,
    /// The last applied reclaim that ended `ok`. Kept apart from
    /// `last_attempt`, so a later attempt cannot erase it. `None` is "none on
    /// record", which after a v2 record that did not end that way does not
    /// prove there never was one.
    pub last_applied_ok_unix: Option<u64>,
    /// Destinations an applied reclaim did not consult, each owed a completed
    /// `dest-init` (ADR-067 D8).
    #[serde(default)]
    pub skipped_destinations: BTreeSet<String>,
    /// Consecutive blocked, refused or never-finished attempts. `deferred`
    /// leaves it as it was.
    #[serde(default)]
    pub consecutive_blocked: u32,
    /// Since when a run has seen `auto` written in the config, without seeing
    /// another answer in between: the clock of that answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_since_unix: Option<u64>,
    /// A run has seen an answer other than `auto` and none has seen `auto`
    /// since.
    #[serde(default)]
    pub non_auto_seen: bool,
}

impl Default for StageRecord {
    fn default() -> Self {
        StageRecord {
            version: STAGE_RECORD_VERSION,
            first_seen_unix: None,
            last_attempt: None,
            last_applied_ok_unix: None,
            skipped_destinations: BTreeSet::new(),
            consecutive_blocked: 0,
            auto_since_unix: None,
            non_auto_seen: false,
        }
    }
}

/// `Missing` is "never recorded"; `Unreadable` is "unknown" and is never
/// treated as missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageRecordRead {
    Missing,
    Unreadable(String),
    Present(StageRecord),
}

pub fn stage_record_path(state_dir: &Path, stage_id: &str) -> std::path::PathBuf {
    state_dir.join(format!("reclaim-state-{stage_id}.json"))
}

/// Read the record of one stage.
///
/// `legacy_owner` is the stage id the v2 `reclaim-state.json` belongs to (see
/// [`crate::stagepolicy::legacy_owner`]). The v2 record is consulted only for
/// that stage and only while it has no record of its own.
pub fn load_stage(state_dir: &Path, stage_id: &str, legacy_owner: Option<&str>) -> StageRecordRead {
    match fs::read(stage_record_path(state_dir, stage_id)) {
        Ok(bytes) => match serde_json::from_slice::<StageRecord>(&bytes) {
            Ok(record) if record.version == STAGE_RECORD_VERSION => {
                StageRecordRead::Present(record)
            }
            Ok(record) => {
                StageRecordRead::Unreadable(format!("unknown version {}", record.version))
            }
            Err(e) => StageRecordRead::Unreadable(format!("malformed json: {e}")),
        },
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            StageRecordRead::Unreadable(e.kind().to_string())
        }
        Err(_) if legacy_owner != Some(stage_id) => StageRecordRead::Missing,
        Err(_) => match load(state_dir) {
            ReclaimStateRead::Missing => StageRecordRead::Missing,
            ReclaimStateRead::Unreadable(why) => StageRecordRead::Unreadable(why),
            ReclaimStateRead::Present(attempt) => StageRecordRead::Present(inherited(&attempt)),
        },
    }
}

/// The v2 record as a stage record. A dry run dates nothing.
fn inherited(attempt: &ReclaimAttempt) -> StageRecord {
    if !attempt.apply {
        return StageRecord::default();
    }
    let ok = attempt.outcome == ReclaimOutcome::Ok;
    StageRecord {
        last_attempt: Some(StageAttempt {
            started_at_unix: attempt.finished_at_unix,
            finished_at_unix: Some(attempt.finished_at_unix),
            outcome: Some(attempt.outcome.into()),
            duration_ms: None,
            blocked: attempt.blocked.clone(),
            destination_health: attempt.destination_health.clone(),
            candidates: attempt.candidates,
            candidate_bytes: attempt.candidate_bytes,
        }),
        last_applied_ok_unix: ok.then_some(attempt.finished_at_unix),
        skipped_destinations: attempt
            .destination_health
            .iter()
            .flatten()
            .filter(|row| ok && row.role == "degraded-not-consulted")
            .map(|row| row.destination.clone())
            .collect(),
        consecutive_blocked: attempt.consecutive_blocked,
        ..StageRecord::default()
    }
}

/// Write the attempt-started mark. Call it under the reclaim lock, before any
/// work; if it fails, do not reclaim. A dry run (`apply == false`) marks nothing.
///
/// An earlier attempt that never finished joins the streak here. An unreadable
/// record is set aside as `…json.unreadable` and a new one begins.
pub fn mark_started(
    state_dir: &Path,
    stage_id: &str,
    legacy_owner: Option<&str>,
    apply: bool,
    now_unix: u64,
) -> anyhow::Result<()> {
    if !apply {
        return Ok(());
    }
    update(
        state_dir,
        stage_id,
        legacy_owner,
        Unreadable::SetAside,
        |record| {
            if record
                .last_attempt
                .as_ref()
                .is_some_and(|attempt| attempt.outcome.is_none())
            {
                record.consecutive_blocked = record.consecutive_blocked.saturating_add(1);
            }
            record.last_attempt = Some(StageAttempt {
                started_at_unix: now_unix,
                ..StageAttempt::default()
            });
        },
    )
}

/// Record how the attempt [`mark_started`] announced has ended. A dry run
/// records nothing.
pub fn record_finished(
    state_dir: &Path,
    stage_id: &str,
    legacy_owner: Option<&str>,
    result: &StageResult,
) -> anyhow::Result<()> {
    if !result.apply {
        return Ok(());
    }
    update(
        state_dir,
        stage_id,
        legacy_owner,
        Unreadable::SetAside,
        |record| {
            let started_at_unix = record
                .last_attempt
                .as_ref()
                .filter(|attempt| attempt.outcome.is_none())
                .map_or(result.finished_at_unix, |attempt| attempt.started_at_unix);
            match result.outcome {
                StageOutcome::Ok => {
                    record.consecutive_blocked = 0;
                    record.last_applied_ok_unix = Some(result.finished_at_unix);
                }
                StageOutcome::Blocked | StageOutcome::Refused => {
                    record.consecutive_blocked = record.consecutive_blocked.saturating_add(1);
                }
                StageOutcome::Deferred => {}
            }
            record.last_attempt = Some(StageAttempt {
                started_at_unix,
                finished_at_unix: Some(result.finished_at_unix),
                outcome: Some(result.outcome),
                duration_ms: result.duration_ms,
                blocked: result.blocked.clone(),
                destination_health: result.destination_health.clone(),
                candidates: result.candidates,
                candidate_bytes: result.candidate_bytes,
            });
        },
    )
}

/// Note destinations owed a `dest-init`. Call it before the first delete, so a
/// reclaim killed half-way still owes them.
pub fn record_skipped(
    state_dir: &Path,
    stage_id: &str,
    legacy_owner: Option<&str>,
    destinations: &[String],
) -> anyhow::Result<()> {
    if destinations.is_empty() {
        return Ok(());
    }
    update(
        state_dir,
        stage_id,
        legacy_owner,
        Unreadable::SetAside,
        |record| {
            record
                .skipped_destinations
                .extend(destinations.iter().cloned());
        },
    )
}

/// A `dest-init` of `destination` completed: it is no longer owed. A push never
/// calls this.
pub fn clear_skipped(
    state_dir: &Path,
    stage_id: &str,
    legacy_owner: Option<&str>,
    destination: &str,
) -> anyhow::Result<()> {
    match load_stage(state_dir, stage_id, legacy_owner) {
        StageRecordRead::Missing => return Ok(()),
        StageRecordRead::Present(record) if !record.skipped_destinations.contains(destination) => {
            return Ok(())
        }
        _ => {}
    }
    update(
        state_dir,
        stage_id,
        legacy_owner,
        Unreadable::Refuse,
        |record| {
            record.skipped_destinations.remove(destination);
        },
    )
}

/// Start the clock of a stage if it has not started, and return when it did.
///
/// An unreadable record is an error and is left alone.
pub fn note_first_seen(
    state_dir: &Path,
    stage_id: &str,
    legacy_owner: Option<&str>,
    now_unix: u64,
) -> anyhow::Result<u64> {
    let mut seen = now_unix;
    update(
        state_dir,
        stage_id,
        legacy_owner,
        Unreadable::Refuse,
        |record| {
            seen = *record.first_seen_unix.get_or_insert(now_unix);
            record.non_auto_seen = false;
        },
    )?;
    Ok(seen)
}

/// A run saw `auto` written in the config: start that answer's clock at
/// `at_unix` if it is not running (ADR-067).
pub fn note_auto(
    state_dir: &Path,
    stage_id: &str,
    legacy_owner: Option<&str>,
    at_unix: u64,
) -> anyhow::Result<()> {
    if let StageRecordRead::Present(record) = load_stage(state_dir, stage_id, legacy_owner) {
        if record.auto_since_unix.is_some() && !record.non_auto_seen {
            return Ok(());
        }
    }
    update(
        state_dir,
        stage_id,
        legacy_owner,
        Unreadable::Refuse,
        |record| {
            record.auto_since_unix.get_or_insert(at_unix);
            record.non_auto_seen = false;
        },
    )
}

/// A run saw an answer other than `auto`: the next `auto` starts its clock
/// anew, whatever the record says was reclaimed before.
pub fn note_not_auto(
    state_dir: &Path,
    stage_id: &str,
    legacy_owner: Option<&str>,
) -> anyhow::Result<()> {
    if let StageRecordRead::Present(record) = load_stage(state_dir, stage_id, legacy_owner) {
        if record.auto_since_unix.is_none() && record.non_auto_seen {
            return Ok(());
        }
    }
    update(
        state_dir,
        stage_id,
        legacy_owner,
        Unreadable::Refuse,
        |record| {
            record.auto_since_unix = None;
            record.non_auto_seen = true;
        },
    )
}

/// The attempt started last among every stage's record, for a reader that has
/// no stage to name.
pub fn latest_stage_attempt(state_dir: &Path) -> Option<StageAttempt> {
    fs::read_dir(state_dir)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("reclaim-state-") && name.ends_with(".json")
        })
        .filter_map(|entry| fs::read(entry.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<StageRecord>(&bytes).ok())
        .filter(|record| record.version == STAGE_RECORD_VERSION)
        .filter_map(|record| record.last_attempt)
        .max_by_key(|attempt| attempt.started_at_unix)
}

/// What [`update`] does with a record it cannot read.
#[derive(Clone, Copy)]
enum Unreadable {
    /// Keep the bytes beside the record and start a new one: an attempt that
    /// is happening has to be recorded.
    SetAside,
    Refuse,
}

/// Read, change and write one record, under a lock of its own so that a
/// `dest-init` and a reclaim cannot lose each other's change.
fn update(
    state_dir: &Path,
    stage_id: &str,
    legacy_owner: Option<&str>,
    unreadable: Unreadable,
    change: impl FnOnce(&mut StageRecord),
) -> anyhow::Result<()> {
    fs::create_dir_all(state_dir)
        .with_context(|| format!("create state dir {}", state_dir.display()))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(state_dir.join(format!("reclaim-record-{stage_id}.lock")))?;
    lock.lock().context("lock the stage record")?;
    let path = stage_record_path(state_dir, stage_id);
    let mut record = match load_stage(state_dir, stage_id, legacy_owner) {
        StageRecordRead::Present(record) => record,
        StageRecordRead::Missing => StageRecord::default(),
        StageRecordRead::Unreadable(why) => match unreadable {
            Unreadable::Refuse => {
                anyhow::bail!("the reclaim record of this stage is unreadable: {why}")
            }
            Unreadable::SetAside => {
                if path.exists() {
                    fs::copy(&path, path.with_extension("json.unreadable"))
                        .context("set the unreadable stage record aside")?;
                }
                StageRecord::default()
            }
        },
    };
    change(&mut record);
    let tmp = state_dir.join(format!(
        ".reclaim-state-{stage_id}.{}.tmp",
        std::process::id()
    ));
    let bytes = serde_json::to_vec_pretty(&record).context("serialise stage record")?;
    let mut file = fs::File::create(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocked(destination: &str, sessions: usize, bytes: u64) -> ReclaimAttempt {
        ReclaimAttempt {
            version: RECLAIM_STATE_VERSION,
            finished_at_unix: 100,
            apply: true,
            outcome: ReclaimOutcome::Blocked,
            blocked: vec![ReclaimBlock {
                destination: destination.to_string(),
                kind: "unreachable".to_string(),
                error_kind: Some("credentials_missing_or_invalid".to_string()),
                sessions,
                bytes,
            }],
            destination_health: None,
            consecutive_blocked: 0,
            candidates: Some(sessions),
            candidate_bytes: Some(bytes),
        }
    }

    fn ok(candidates: usize, bytes: u64) -> ReclaimAttempt {
        ReclaimAttempt {
            version: RECLAIM_STATE_VERSION,
            finished_at_unix: 200,
            apply: true,
            outcome: ReclaimOutcome::Ok,
            blocked: Vec::new(),
            destination_health: None,
            consecutive_blocked: 0,
            candidates: Some(candidates),
            candidate_bytes: Some(bytes),
        }
    }

    /// C2's number: the streak counts consecutive non-ok attempts and resets
    /// on the first ok one. Written by `record`, read by the menubar.
    #[test]
    fn consecutive_blocked_counts_and_resets() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        record(&state_dir, &blocked("r2", 10, 1000)).unwrap();
        record(&state_dir, &blocked("r2", 20, 2000)).unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Present(a) => {
                assert_eq!(a.consecutive_blocked, 2, "two blocked in a row");
                assert_eq!(a.blocked[0].destination, "r2");
            }
            other => panic!("expected a present record, got {other:?}"),
        }
        record(&state_dir, &blocked("r2", 30, 3000)).unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Present(a) => assert_eq!(a.consecutive_blocked, 3),
            other => panic!("expected a present record, got {other:?}"),
        }
        record(&state_dir, &ok(40, 4000)).unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Present(a) => assert_eq!(a.consecutive_blocked, 0, "ok resets"),
            other => panic!("expected a present record, got {other:?}"),
        }
    }

    /// A refused attempt (the run never consulted the destinations) counts
    /// toward the streak too: the stage was not reclaimed either way, and
    /// the person whose disk is filling has no reason to care which of the
    /// two failure shapes it was.
    #[test]
    fn refused_counts_toward_the_streak() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        record(
            &state_dir,
            &ReclaimAttempt {
                version: RECLAIM_STATE_VERSION,
                finished_at_unix: 50,
                apply: true,
                outcome: ReclaimOutcome::Refused,
                blocked: Vec::new(),
                destination_health: None,
                consecutive_blocked: 0,
                // A refused run never surveyed the stage: the counts stay
                // absent rather than pretending zero was measured.
                candidates: None,
                candidate_bytes: None,
            },
        )
        .unwrap();
        record(&state_dir, &blocked("r2", 5, 500)).unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Present(a) => assert_eq!(a.consecutive_blocked, 2),
            other => panic!("expected a present record, got {other:?}"),
        }
    }

    /// An unreadable predecessor is an unknown prefix, and the streak is
    /// this attempt alone — not zero measured, not a guess at the future.
    #[test]
    fn an_unreadable_predecessor_resets_the_streak_to_one() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(reclaim_state_path(&state_dir), "corrupted").unwrap();
        record(&state_dir, &blocked("r2", 1, 10)).unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Present(a) => assert_eq!(a.consecutive_blocked, 1),
            other => panic!("expected a present record, got {other:?}"),
        }
    }

    /// Missing / unreadable / present stay three states at the reader too,
    /// and the unknown-version case lands in unreadable rather than being
    /// treated as a fresh install — including the v1 shape this v2 build
    /// can no longer interpret, which must not quietly read as a record
    /// (ADR-060 D7's forward application of the W1012g policy).
    #[test]
    fn missing_unreadable_and_present_stay_three_states() {
        let dir = tempfile::TempDir::new().unwrap();
        let state_dir = dir.path().join("state");
        assert!(matches!(load(&state_dir), ReclaimStateRead::Missing));
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(
            reclaim_state_path(&state_dir),
            r#"{ "version": 99, "finished_at_unix": 1, "apply": true,
                "outcome": "ok", "blocked": [], "consecutive_blocked": 0,
                "candidates": 0, "candidate_bytes": 0 }"#,
        )
        .unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Unreadable(why) => assert!(why.contains("unknown version"), "{why}"),
            other => panic!("expected Unreadable, got {other:?}"),
        }
        // The v1 shape (pre-SG-2, no health snapshot) is an unknown
        // version to this build exactly the same way: unreadable, never a
        // present record the surfaces could read a healthy set out of.
        fs::write(
            reclaim_state_path(&state_dir),
            r#"{ "version": 1, "finished_at_unix": 1, "apply": true,
                "outcome": "blocked", "blocked": [], "consecutive_blocked": 2,
                "candidates": 5, "candidate_bytes": 500 }"#,
        )
        .unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Unreadable(why) => {
                assert!(why.contains("unknown version 1"), "{why}");
            }
            other => panic!("a v1 record is unreadable to a v2 build: {other:?}"),
        }
    }

    /// ADR-060 D7's health snapshot round-trips: the run's own words
    /// (`healthy` / `lagging` / `never-pushed` / `unknown`, and the roles
    /// `must-prove` / `degraded-not-consulted`) are recorded verbatim and
    /// read back without reinterpretation — the record is a witness of the
    /// vocabulary it was handed, so a future rename shows up as a diff in
    /// the surfaces instead of being silently translated here.
    #[test]
    fn the_destination_health_snapshot_round_trips() {
        let dir = tempfile::TempDir::new().unwrap();
        let state_dir = dir.path().join("state");
        let mut attempt = blocked("r2", 2, 200);
        attempt.blocked.clear();
        attempt.outcome = ReclaimOutcome::Blocked;
        attempt.destination_health = Some(vec![
            ReclaimDestinationHealth {
                destination: "storagebox".to_string(),
                health: "healthy".to_string(),
                role: "must-prove".to_string(),
            },
            ReclaimDestinationHealth {
                destination: "r2".to_string(),
                health: "never-pushed".to_string(),
                role: "degraded-not-consulted".to_string(),
            },
        ]);
        record(&state_dir, &attempt).unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Present(a) => {
                let snapshot = a.destination_health.expect("snapshot recorded");
                assert_eq!(snapshot.len(), 2);
                assert_eq!(snapshot[0].destination, "storagebox");
                assert_eq!(snapshot[0].role, "must-prove");
                assert_eq!(snapshot[1].health, "never-pushed");
                assert_eq!(snapshot[1].role, "degraded-not-consulted");
                assert!(
                    a.blocked.is_empty(),
                    "the empty-proof-set refusal carries its destinations in the snapshot"
                );
                assert_eq!(
                    a.consecutive_blocked, 1,
                    "it still counts toward the streak"
                );
            }
            other => panic!("expected a present record, got {other:?}"),
        }
        // And the absent case stays absent — a run that recorded no
        // classification reads back as no classification, not as an
        // empty-and-therefore-meaningless zero-row list.
        record(&state_dir, &ok(1, 10)).unwrap();
        match load(&state_dir) {
            ReclaimStateRead::Present(a) => assert!(a.destination_health.is_none()),
            other => panic!("expected a present record, got {other:?}"),
        }
    }

    fn result(at: u64, apply: bool, outcome: StageOutcome) -> StageResult {
        StageResult {
            apply,
            finished_at_unix: at,
            outcome,
            duration_ms: None,
            blocked: Vec::new(),
            destination_health: None,
            candidates: None,
            candidate_bytes: None,
        }
    }

    fn attempt(state: &Path, id: &str, at: u64, outcome: StageOutcome) {
        mark_started(state, id, None, true, at - 1).unwrap();
        record_finished(state, id, None, &result(at, true, outcome)).unwrap();
    }

    fn present(read: StageRecordRead) -> StageRecord {
        match read {
            StageRecordRead::Present(record) => record,
            other => panic!("expected a present record, got {other:?}"),
        }
    }

    #[test]
    fn two_stages_keep_separate_records() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        attempt(state, "aaa", 10, StageOutcome::Ok);
        assert_eq!(load_stage(state, "bbb", None), StageRecordRead::Missing);
        attempt(state, "bbb", 20, StageOutcome::Blocked);
        assert_eq!(
            present(load_stage(state, "aaa", None)).last_applied_ok_unix,
            Some(10)
        );
        assert_ne!(
            stage_record_path(state, "aaa"),
            stage_record_path(state, "bbb")
        );
    }

    #[test]
    fn blocked_and_deferred_keep_the_success_and_deferred_keeps_the_streak() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        note_first_seen(state, "a", None, 5).unwrap();
        attempt(state, "a", 10, StageOutcome::Ok);
        attempt(state, "a", 20, StageOutcome::Blocked);
        attempt(state, "a", 30, StageOutcome::Deferred);
        let record = present(load_stage(state, "a", None));
        assert_eq!(record.last_applied_ok_unix, Some(10));
        assert_eq!(record.first_seen_unix, Some(5));
        assert_eq!(record.consecutive_blocked, 1);
        let last = record.last_attempt.unwrap();
        assert_eq!(
            (last.started_at_unix, last.finished_at_unix),
            (29, Some(30))
        );
        attempt(state, "a", 40, StageOutcome::Refused);
        assert_eq!(present(load_stage(state, "a", None)).consecutive_blocked, 2);
        assert_eq!(note_first_seen(state, "a", None, 99).unwrap(), 5);
    }

    #[test]
    fn a_dry_run_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        attempt(state, "a", 10, StageOutcome::Blocked);
        let before = fs::read(stage_record_path(state, "a")).unwrap();
        mark_started(state, "a", None, false, 50).unwrap();
        record_finished(state, "a", None, &result(60, false, StageOutcome::Ok)).unwrap();
        assert_eq!(fs::read(stage_record_path(state, "a")).unwrap(), before);
    }

    #[test]
    fn a_started_attempt_that_never_finishes_is_on_record_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        mark_started(state, "a", None, true, 100).unwrap();
        let last = present(load_stage(state, "a", None)).last_attempt.unwrap();
        assert_eq!(
            (last.started_at_unix, last.finished_at_unix, last.outcome),
            (100, None, None)
        );
        mark_started(state, "a", None, true, 200).unwrap();
        assert_eq!(present(load_stage(state, "a", None)).consecutive_blocked, 1);
    }

    #[test]
    fn a_skipped_destination_stays_owed_until_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        record_skipped(state, "a", None, &["r2".to_string(), "disk".to_string()]).unwrap();
        attempt(state, "a", 10, StageOutcome::Ok);
        attempt(state, "a", 20, StageOutcome::Ok);
        assert_eq!(
            present(load_stage(state, "a", None))
                .skipped_destinations
                .len(),
            2
        );
        clear_skipped(state, "a", None, "r2").unwrap();
        let owed = present(load_stage(state, "a", None)).skipped_destinations;
        assert_eq!(owed.into_iter().collect::<Vec<_>>(), ["disk"]);
        clear_skipped(state, "never", None, "disk").unwrap();
        assert_eq!(load_stage(state, "never", None), StageRecordRead::Missing);
    }

    #[test]
    fn the_v2_record_is_read_only_for_its_owner_and_never_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let mut old = ok(1, 10);
        old.destination_health = Some(vec![ReclaimDestinationHealth {
            destination: "r2".to_string(),
            health: "lagging".to_string(),
            role: "degraded-not-consulted".to_string(),
        }]);
        record(state, &old).unwrap();
        let before = fs::read(reclaim_state_path(state)).unwrap();
        assert_eq!(
            load_stage(state, "other", Some("mine")),
            StageRecordRead::Missing
        );
        assert_eq!(load_stage(state, "mine", None), StageRecordRead::Missing);
        let got = present(load_stage(state, "mine", Some("mine")));
        assert_eq!(got.last_applied_ok_unix, Some(200));
        assert!(got.skipped_destinations.contains("r2"));
        mark_started(state, "mine", Some("mine"), true, 300).unwrap();
        assert_eq!(fs::read(reclaim_state_path(state)).unwrap(), before);
        let own = present(load_stage(state, "mine", Some("mine")));
        assert_eq!(own.last_applied_ok_unix, Some(200));
    }

    #[test]
    fn a_v2_dry_run_dates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let mut dry = ok(1, 10);
        dry.apply = false;
        record(state, &dry).unwrap();
        assert_eq!(
            present(load_stage(state, "mine", Some("mine"))),
            StageRecord::default()
        );
    }

    #[test]
    fn an_unreadable_record_is_unknown_and_its_bytes_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let path = stage_record_path(state, "a");
        fs::write(&path, "junk").unwrap();
        record(state, &ok(1, 10)).unwrap();
        assert!(matches!(
            load_stage(state, "a", Some("a")),
            StageRecordRead::Unreadable(_)
        ));
        assert!(note_first_seen(state, "a", None, 1).is_err());
        assert!(clear_skipped(state, "a", None, "r2").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"junk");
        mark_started(state, "a", None, true, 2).unwrap();
        assert_eq!(
            fs::read(path.with_extension("json.unreadable")).unwrap(),
            b"junk"
        );
        present(load_stage(state, "a", None));
    }
}
