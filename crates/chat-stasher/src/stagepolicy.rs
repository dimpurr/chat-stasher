//! The stage's retention policy (ADR-067 D1, D2, D4): which stage the config
//! means, what may be done to it, and when the next reclaim is due.
//!
//! [`effective`] and [`due`] are pure: everything they judge is passed in.

use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config::{Config, StageReclaimChoice};
use crate::reclaimstate::{StageOutcome, StageRecordRead};

/// `stage.reclaim_every_days` when the key is absent.
pub const DEFAULT_RECLAIM_EVERY_DAYS: u64 = 7;
/// How long after a blocked, refused or deferred attempt the next one is due.
pub const RETRY_AFTER_SECS: u64 = 86_400;
/// A recorded time further ahead of the clock than this means the clock moved.
const CLOCK_SKEW_SECS: u64 = 3600;
const DAY_SECS: u64 = 86_400;

/// The id that keys a stage's record and locks: 12 hex digits of the sha256 of
/// its canonical path. A stage that cannot be canonicalized, or is not a
/// directory, is an error and never gets a guessed id.
pub fn stage_id(stage: &Path) -> io::Result<String> {
    let canonical = std::fs::canonicalize(stage)?;
    if !std::fs::metadata(&canonical)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "the stage is not a directory",
        ));
    }
    let digest = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
    Ok(digest
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Which key of the config named the stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagePathSource {
    /// `[stage] path`.
    StageTable,
    /// `[native_host] stage`.
    NativeHost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredStage {
    pub path: PathBuf,
    pub source: StagePathSource,
    /// The `[native_host] stage` that names another directory than
    /// `[stage] path`. Reported, never merged.
    pub native_host_disagrees: Option<PathBuf>,
}

/// The stage the config names. A `--stage` flag outranks this; the caller
/// applies it.
pub fn configured_stage(config: &Config) -> Option<ConfiguredStage> {
    let table = config
        .stage
        .as_ref()
        .and_then(|stage| stage.path.as_deref())
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let host = config
        .native_host
        .as_ref()
        .and_then(|host| host.stage.as_deref())
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    match (table, host) {
        (Some(path), host) => {
            let native_host_disagrees = host.filter(|host| !same_directory(&path, host));
            Some(ConfiguredStage {
                path,
                source: StagePathSource::StageTable,
                native_host_disagrees,
            })
        }
        (None, Some(path)) => Some(ConfiguredStage {
            path,
            source: StagePathSource::NativeHost,
            native_host_disagrees: None,
        }),
        (None, None) => None,
    }
}

fn same_directory(a: &Path, b: &Path) -> bool {
    a == b || matches!((stage_id(a), stage_id(b)), (Ok(a), Ok(b)) if a == b)
}

/// Whether the config's `reclaim = "auto"` speaks about the stage `id`: it does
/// when the config names no stage, or names that one.
pub fn config_covers_stage(config: &Config, id: &str) -> bool {
    configured_stage(config)
        .is_none_or(|stage| stage_id(&stage.path).is_ok_and(|named| named == id))
}

/// What an installed weekly reclaim unit says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeeklyUnit {
    /// The unit file's name.
    pub file: String,
    /// The `--stage` its command names.
    pub stage: Option<PathBuf>,
    /// [`stage_id`] of that path, when it could be computed.
    pub stage_id: Option<String>,
    /// Whether the command carries `--apply`.
    pub apply: bool,
    /// Why the unit could not be read, when it could not.
    pub unreadable: Option<String>,
}

impl WeeklyUnit {
    /// Read the `--stage` and `--apply` of a unit's shell words.
    pub fn from_command_tokens(file: &str, tokens: &[String]) -> Self {
        let mut stage = None;
        let mut apply = false;
        let mut words = tokens.iter();
        while let Some(word) = words.next() {
            if word == "--apply" {
                apply = true;
            } else if word == "--stage" {
                stage = words.next().map(PathBuf::from);
            } else if let Some(path) = word.strip_prefix("--stage=") {
                stage = Some(PathBuf::from(path));
            }
        }
        let id = stage
            .as_deref()
            .filter(|path| path.is_absolute())
            .and_then(|path| stage_id(path).ok());
        WeeklyUnit {
            file: file.to_string(),
            stage,
            stage_id: id,
            apply,
            unreadable: None,
        }
    }
}

/// Where an `auto` answer came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSource {
    Config,
    WeeklyTimer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndecidedWhy {
    /// No recorded answer and no weekly unit.
    NoWeeklyUnit,
    /// The weekly unit names another stage.
    UnitNamesAnotherStage,
    /// The weekly unit for this stage lacks `--apply`.
    UnitDoesNotApply,
    UnitUnreadable(String),
    SchedulerUnreadable,
    /// `reclaim = "auto"` is written for another stage than this one.
    ConfigNamesAnotherStage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectivePolicy {
    Auto { source: AutoSource },
    Off,
    Undecided { why: UndecidedWhy },
}

/// The policy in force for the stage `id` (ADR-067 D2).
///
/// `off` holds for every stage. `auto` holds for the stage the config covers
/// ([`config_covers_stage`]). Otherwise only a readable weekly unit that applies
/// to this very stage keeps it `auto`.
pub fn effective(
    choice: Option<StageReclaimChoice>,
    covered: bool,
    id: &str,
    units: &[WeeklyUnit],
    scheduler_readable: bool,
) -> EffectivePolicy {
    match choice {
        Some(StageReclaimChoice::Off) => return EffectivePolicy::Off,
        Some(StageReclaimChoice::Auto) if covered => {
            return EffectivePolicy::Auto {
                source: AutoSource::Config,
            }
        }
        _ => {}
    }
    let undecided = |why| EffectivePolicy::Undecided { why };
    if !scheduler_readable {
        return undecided(UndecidedWhy::SchedulerUnreadable);
    }
    let ours = |unit: &&WeeklyUnit| unit.stage_id.as_deref() == Some(id);
    if units
        .iter()
        .filter(ours)
        .any(|unit| unit.apply && unit.unreadable.is_none())
    {
        return EffectivePolicy::Auto {
            source: AutoSource::WeeklyTimer,
        };
    }
    if choice == Some(StageReclaimChoice::Auto) {
        undecided(UndecidedWhy::ConfigNamesAnotherStage)
    } else if let Some(why) = units.iter().find_map(|unit| unit.unreadable.clone()) {
        undecided(UndecidedWhy::UnitUnreadable(why))
    } else if units.iter().any(|unit| ours(&unit)) {
        undecided(UndecidedWhy::UnitDoesNotApply)
    } else if units.is_empty() {
        undecided(UndecidedWhy::NoWeeklyUnit)
    } else {
        undecided(UndecidedWhy::UnitNamesAnotherStage)
    }
}

/// The stage id the v2 `reclaim-state.json` belongs to (ADR-067 D4): the stage
/// the weekly unit names, else the configured one. A unit that cannot be read,
/// or names a path that cannot be resolved, leaves the owner unknown.
pub fn legacy_owner(units: &[WeeklyUnit], configured_id: Option<&str>) -> Option<String> {
    if let Some(unit) = units.iter().find(|unit| unit.stage.is_some()) {
        return unit.stage_id.clone();
    }
    if units.iter().any(|unit| unit.unreadable.is_some()) {
        return None;
    }
    configured_id.map(str::to_string)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotBeforeReason {
    /// The interval since the last successful applied reclaim.
    Interval,
    /// No success on record; the interval counts from when the policy was
    /// first seen.
    FirstSeen,
    /// 24 h after a blocked, refused or deferred attempt.
    Retry,
    /// The record cannot be read. The time only says when to look again.
    RecordUnreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    Now,
    NotBefore(u64, NotBeforeReason),
    /// The clock reads before the epoch, or well before a recorded time.
    ClockUnusable,
}

/// Whether an `auto` stage is due. `first_seen` falls back to the record's own.
/// With neither, nothing is due: the caller records first-seen and waits.
pub fn due(now: u64, record: &StageRecordRead, first_seen: Option<u64>, every_days: u64) -> Due {
    if now == 0 {
        return Due::ClockUnusable;
    }
    let record = match record {
        StageRecordRead::Unreadable(_) => {
            return Due::NotBefore(
                now.saturating_add(RETRY_AFTER_SECS),
                NotBeforeReason::RecordUnreadable,
            )
        }
        StageRecordRead::Missing => None,
        StageRecordRead::Present(record) => Some(record),
    };
    let success = record.and_then(|record| record.last_applied_success_unix);
    let attempt = record.and_then(|record| record.last_attempt.as_ref());
    let first_seen = first_seen.or_else(|| record.and_then(|record| record.first_seen_unix));
    let ahead = now.saturating_add(CLOCK_SKEW_SECS);
    if [success, first_seen, attempt.map(|a| a.finished_at_unix)]
        .into_iter()
        .flatten()
        .any(|at| at > ahead)
    {
        return Due::ClockUnusable;
    }
    let interval = every_days.max(1).saturating_mul(DAY_SECS);
    let (mut at, mut reason) = match success {
        Some(success) => (success.saturating_add(interval), NotBeforeReason::Interval),
        None => (
            // reason: with no first-seen the clock starts now, which is the
            // latest it can have started.
            first_seen.unwrap_or(now).saturating_add(interval),
            NotBeforeReason::FirstSeen,
        ),
    };
    if let Some(attempt) = attempt.filter(|a| a.outcome != StageOutcome::Ok) {
        let retry = attempt.finished_at_unix.saturating_add(RETRY_AFTER_SECS);
        if retry > at {
            (at, reason) = (retry, NotBeforeReason::Retry);
        }
    }
    if now >= at {
        Due::Now
    } else {
        Due::NotBefore(at, reason)
    }
}

/// `stage.reclaim_every_days`, or the default.
pub fn reclaim_every_days(config: &Config) -> u64 {
    config
        .stage
        .as_ref()
        .and_then(|stage| stage.reclaim_every_days)
        // reason: an absent key is the documented default, not an unknown.
        .unwrap_or(DEFAULT_RECLAIM_EVERY_DAYS)
}

/// The stage-size alarm threshold: `[stage] warn_over`, else
/// `[reclaim] stage_cap_bytes`, else the default.
pub fn warn_over_bytes(config: &Config) -> u64 {
    config
        .stage
        .as_ref()
        .and_then(|stage| stage.warn_over)
        .or_else(|| config.reclaim.as_ref().and_then(|r| r.stage_cap_bytes))
        .map(crate::body_cache::CacheSize::bytes)
        // reason: both keys absent is the documented default.
        .unwrap_or(crate::destdiag::DEFAULT_STAGE_CAP_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reclaimstate::{StageAttempt, StageRecord};

    const DAY: u64 = DAY_SECS;
    const T: u64 = 1_800_000_000;

    fn record(
        first_seen: Option<u64>,
        success: Option<u64>,
        attempt: Option<(u64, StageOutcome)>,
    ) -> StageRecordRead {
        StageRecordRead::Present(StageRecord {
            first_seen_unix: first_seen,
            last_applied_success_unix: success,
            last_attempt: attempt.map(|(at, outcome)| StageAttempt {
                finished_at_unix: at,
                apply: true,
                outcome,
                blocked: Vec::new(),
                destination_health: None,
                consecutive_blocked: 0,
                candidates: None,
                candidate_bytes: None,
            }),
            ..StageRecord::default()
        })
    }

    #[test]
    fn a_stage_without_a_canonical_path_has_no_id() {
        let dir = tempfile::tempdir().unwrap();
        assert!(stage_id(&dir.path().join("gone")).is_err());
        std::fs::write(dir.path().join("file"), "x").unwrap();
        assert!(stage_id(&dir.path().join("file")).is_err());
    }

    #[test]
    fn two_stages_have_two_ids_of_twelve_hex() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let id = stage_id(&a).unwrap();
        assert_eq!(id.len(), 12);
        assert!(id.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(id, stage_id(&b).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_path_gives_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("link")).unwrap();
        assert_eq!(
            stage_id(&real).unwrap(),
            stage_id(&dir.path().join("link")).unwrap()
        );
    }

    /// On a filesystem that ignores case, two spellings are one stage and must
    /// share one lock. Elsewhere the second spelling does not exist.
    #[test]
    fn another_case_of_the_same_directory_gives_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Stage")).unwrap();
        let other = dir.path().join("sTAGE");
        if other.is_dir() {
            assert_eq!(
                stage_id(&dir.path().join("Stage")).unwrap(),
                stage_id(&other).unwrap()
            );
        } else {
            assert!(stage_id(&other).is_err());
        }
    }

    #[test]
    fn the_stage_table_wins_and_a_differing_native_host_stage_is_reported() {
        let config: Config =
            toml::from_str("[stage]\npath = \"/a\"\n[native_host]\nstage = \"/b\"\n").unwrap();
        let found = configured_stage(&config).unwrap();
        assert_eq!(found.path, Path::new("/a"));
        assert_eq!(found.source, StagePathSource::StageTable);
        assert_eq!(
            found.native_host_disagrees.as_deref(),
            Some(Path::new("/b"))
        );
        let config: Config = toml::from_str("[native_host]\nstage = \"/b\"\n").unwrap();
        assert_eq!(
            configured_stage(&config).unwrap().source,
            StagePathSource::NativeHost
        );
        assert!(configured_stage(&Config::default()).is_none());
    }

    #[test]
    fn warn_over_wins_over_the_old_cap() {
        let parse = |raw: &str| warn_over_bytes(&toml::from_str::<Config>(raw).unwrap());
        assert_eq!(
            parse("[stage]\nwarn_over = 5\n[reclaim]\nstage_cap_bytes = 9\n"),
            5
        );
        assert_eq!(parse("[reclaim]\nstage_cap_bytes = 9\n"), 9);
        assert_eq!(parse(""), crate::destdiag::DEFAULT_STAGE_CAP_BYTES);
    }

    fn unit(words: &[&str]) -> WeeklyUnit {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        WeeklyUnit::from_command_tokens("u", &words)
    }

    #[test]
    fn the_effective_policy_has_four_answers() {
        use EffectivePolicy::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap().to_string();
        let id = stage_id(dir.path()).unwrap();
        let weekly = unit(&["reclaim-stage", "--stage", &path, "--apply"]);
        let dry = unit(&["reclaim-stage", &format!("--stage={path}")]);
        let other = unit(&["--stage", "/nowhere/else", "--apply"]);
        let why = |why| Undecided { why };
        let auto = Some(StageReclaimChoice::Auto);
        let off = Some(StageReclaimChoice::Off);
        let one = std::slice::from_ref::<WeeklyUnit>;

        assert_eq!(effective(off, true, &id, one(&weekly), true), Off);
        assert_eq!(effective(off, false, &id, &[], false), Off);
        assert_eq!(
            effective(auto, true, &id, &[], false),
            Auto {
                source: AutoSource::Config
            }
        );
        assert_eq!(
            effective(None, true, &id, one(&weekly), true),
            Auto {
                source: AutoSource::WeeklyTimer
            }
        );
        assert_eq!(
            effective(None, true, &id, &[], true),
            why(UndecidedWhy::NoWeeklyUnit)
        );
        assert_eq!(
            effective(None, true, &id, one(&other), true),
            why(UndecidedWhy::UnitNamesAnotherStage)
        );
        assert_eq!(
            effective(None, true, &id, one(&dry), true),
            why(UndecidedWhy::UnitDoesNotApply)
        );
        assert_eq!(
            effective(None, true, &id, one(&weekly), false),
            why(UndecidedWhy::SchedulerUnreadable)
        );
        assert_eq!(
            effective(auto, false, &id, &[], true),
            why(UndecidedWhy::ConfigNamesAnotherStage)
        );
    }

    #[test]
    fn the_v2_record_goes_to_the_weekly_stage_else_the_configured_one() {
        let dir = tempfile::tempdir().unwrap();
        let id = stage_id(dir.path()).unwrap();
        let weekly = unit(&["--stage", dir.path().to_str().unwrap()]);
        assert_eq!(legacy_owner(&[weekly], Some("cfg")), Some(id));
        assert_eq!(legacy_owner(&[], Some("cfg")), Some("cfg".to_string()));
        let gone = unit(&["--stage", "/nowhere/else"]);
        assert_eq!(legacy_owner(&[gone], Some("cfg")), None);
    }

    #[test]
    fn first_sight_starts_the_clock_and_deletes_nothing_that_day() {
        let missing = StageRecordRead::Missing;
        assert_eq!(
            due(T, &missing, None, 7),
            Due::NotBefore(T + 7 * DAY, NotBeforeReason::FirstSeen)
        );
        assert_eq!(
            due(T + 7 * DAY - 1, &missing, Some(T), 7),
            Due::NotBefore(T + 7 * DAY, NotBeforeReason::FirstSeen)
        );
        assert_eq!(due(T + 7 * DAY, &missing, Some(T), 7), Due::Now);
    }

    #[test]
    fn the_interval_counts_from_success_and_failures_retry_after_a_day() {
        let ok = record(Some(T - 99 * DAY), Some(T), Some((T, StageOutcome::Ok)));
        assert_eq!(
            due(T + DAY, &ok, None, 7),
            Due::NotBefore(T + 7 * DAY, NotBeforeReason::Interval)
        );
        assert_eq!(due(T + 7 * DAY, &ok, None, 7), Due::Now);
        for outcome in [
            StageOutcome::Blocked,
            StageOutcome::Refused,
            StageOutcome::Deferred,
        ] {
            let failed = record(None, Some(T), Some((T + 7 * DAY, outcome)));
            assert_eq!(
                due(T + 7 * DAY + 1, &failed, None, 7),
                Due::NotBefore(T + 8 * DAY, NotBeforeReason::Retry)
            );
            assert_eq!(due(T + 8 * DAY, &failed, None, 7), Due::Now);
        }
        // A failure shortly after a success does not pull the next run forward.
        let early = record(None, Some(T), Some((T + DAY, StageOutcome::Blocked)));
        assert_eq!(
            due(T + 3 * DAY, &early, None, 7),
            Due::NotBefore(T + 7 * DAY, NotBeforeReason::Interval)
        );
    }

    #[test]
    fn an_unreadable_record_or_a_clock_moved_back_is_never_due() {
        let unreadable = StageRecordRead::Unreadable("x".to_string());
        assert!(matches!(
            due(T, &unreadable, Some(0), 1),
            Due::NotBefore(_, NotBeforeReason::RecordUnreadable)
        ));
        for future in [
            record(None, Some(T + 30 * DAY), None),
            record(Some(T + 30 * DAY), None, None),
            record(
                Some(T - 99 * DAY),
                Some(T - 99 * DAY),
                Some((T + 30 * DAY, StageOutcome::Ok)),
            ),
        ] {
            assert_eq!(due(T, &future, None, 7), Due::ClockUnusable);
        }
        assert_eq!(
            due(0, &StageRecordRead::Missing, Some(T), 7),
            Due::ClockUnusable
        );
    }
}
