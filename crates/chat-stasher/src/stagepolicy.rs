//! The stage's retention policy (ADR-067 D1, D2, D4): which stage the config
//! means, what may be done to it, and when the next reclaim is due.
//!
//! [`effective`] and [`due`] are pure: everything they judge is passed in.

use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config::{Config, StageReclaimChoice};
use crate::reclaimstate::{StageOutcome, StageRecordRead};
use crate::store::StoreConfig;

/// `stage.reclaim_every_days` when the key is absent.
pub const DEFAULT_RECLAIM_EVERY_DAYS: u64 = 1;
/// How long after `auto` is switched on the first reclaim waits when
/// `stage.reclaim_every_days` is absent. A written interval is the first wait
/// as well.
pub const DEFAULT_FIRST_RECLAIM_DAYS: u64 = 7;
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
/// applies it. A `[stage]` table with an error still names its usable path; an
/// unusable `[stage] path` names nothing, with no fallback to another key.
pub fn configured_stage(config: &Config) -> Option<ConfiguredStage> {
    if config.stage_path_bad {
        return None;
    }
    let table = table_path(config);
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

fn table_path(config: &Config) -> Option<PathBuf> {
    config
        .stage
        .as_ref()
        .and_then(|stage| stage.path.as_deref())
        .or(config.stage_error_path.as_deref())
        .map(PathBuf::from)
}

fn same_directory(a: &Path, b: &Path) -> bool {
    a == b || matches!((stage_id(a), stage_id(b)), (Ok(a), Ok(b)) if a == b)
}

/// Whether the config's `reclaim` answer speaks about the stage `id`: only when
/// `[stage] path` names that very directory.
pub fn config_covers_stage(config: &Config, id: &str) -> bool {
    table_path(config).is_some_and(|path| stage_id(&path).is_ok_and(|named| named == id))
}

/// Whether a destination survives the loss of the disk that holds the stage
/// (ADR-067 D3): a network service at an address that is not loopback, or a
/// local repository on another device. Anything that cannot be shown to is
/// `false`.
///
/// A local path is stat'ed, a mounted one too; a read path that must not touch
/// mounted storage asks [`crate::store::repository_is_local`] first.
pub fn destination_is_off_the_stage_disk(cfg: &StoreConfig, stage: &Path) -> bool {
    let root = cfg.repo_root.as_str();
    let service = root.strip_prefix("opendal:");
    if service.is_some_and(|service| service.starts_with("fs") || service.starts_with("memory")) {
        return false;
    }
    if is_network_repository(cfg) {
        let loopback = |text: &str| {
            ["localhost", "127.", "[::1]", "0.0.0.0"]
                .iter()
                .any(|name| text.contains(name))
        };
        return !loopback(root) && !cfg.options.get("endpoint").is_some_and(|e| loopback(e));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let path = root.strip_prefix("local:").unwrap_or(root);
        match (std::fs::metadata(path), std::fs::metadata(stage)) {
            (Ok(repo), Ok(stage)) => repo.dev() != stage.dev(),
            _ => false,
        }
    }
    // A build that cannot compare devices never counts a local repository as
    // off the disk.
    #[cfg(not(unix))]
    {
        let _ = stage;
        false
    }
}

/// Whether the repository string names a service rather than a path.
pub fn is_network_repository(cfg: &StoreConfig) -> bool {
    ["opendal:", "rest:", "rclone:"]
        .iter()
        .any(|scheme| cfg.repo_root.starts_with(scheme))
}

/// Whether the scheduler has the unit loaded (launchd) or enabled (systemd).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UnitActivity {
    Active,
    Inactive,
    /// The probe failed or was not made.
    #[default]
    Unknown,
}

/// Flags that make a unit's command reclaim against something the config may
/// not describe.
const OVERRIDE_FLAGS: [&str; 4] = ["--repo", "--key-file", "--connections", "--option"];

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
    pub activity: UnitActivity,
    /// Which of `--repo`, `--key-file`, `--connections`, `--option` it carries.
    pub overrides: Vec<String>,
    /// Why the unit could not be read, when it could not.
    pub unreadable: Option<String>,
}

impl WeeklyUnit {
    /// Read a unit's shell words.
    pub fn from_command_tokens(file: &str, tokens: &[String], activity: UnitActivity) -> Self {
        let mut stage = None;
        let mut apply = false;
        let mut overrides = Vec::new();
        let mut words = tokens.iter();
        while let Some(word) = words.next() {
            let flag = word.split_once('=').map_or(word.as_str(), |(flag, _)| flag);
            if OVERRIDE_FLAGS.contains(&flag) {
                overrides.push(flag.to_string());
            }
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
            activity,
            overrides,
            unreadable: None,
        }
    }
}

/// Where an `auto` answer came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSource {
    Config,
    /// `unit_has_overrides`: the unit carries flags of its own
    /// ([`WeeklyUnit::overrides`]), so it is not to be removed for the user.
    WeeklyTimer {
        unit_has_overrides: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndecidedWhy {
    /// No recorded answer and no weekly unit.
    NoWeeklyUnit,
    /// The weekly unit names another stage.
    UnitNamesAnotherStage,
    /// The weekly unit for this stage lacks `--apply`.
    UnitDoesNotApply,
    /// Its file is there and the scheduler does not have it loaded or enabled.
    UnitNotActive,
    UnitActivityUnknown,
    UnitUnreadable(String),
    SchedulerUnreadable,
    /// `stage.reclaim` is written, and `[stage] path` is not this stage.
    ConfigDoesNotNameThisStage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectivePolicy {
    Auto {
        source: AutoSource,
    },
    Off,
    Undecided {
        why: UndecidedWhy,
    },
    /// `[stage]` has an error. Deletes nothing.
    Invalid {
        why: String,
    },
}

/// Everything [`effective`] judges.
#[derive(Debug, Clone, Copy)]
pub struct PolicyInputs<'a> {
    /// [`Config::stage_error`].
    pub stage_error: Option<&'a str>,
    /// `stage.reclaim`.
    pub choice: Option<StageReclaimChoice>,
    /// [`config_covers_stage`].
    pub covered: bool,
    /// [`stage_id`] of the stage being asked about.
    pub id: &'a str,
    pub units: &'a [WeeklyUnit],
    pub scheduler_readable: bool,
}

/// The policy in force for one stage (ADR-067 D2).
///
/// A written answer holds for the stage `[stage] path` names and leaves every
/// other stage undecided. With no answer written, a weekly unit keeps a stage
/// `auto` when it is readable, active, and applies to this very stage.
pub fn effective(inputs: PolicyInputs<'_>) -> EffectivePolicy {
    let PolicyInputs {
        stage_error,
        choice,
        covered,
        id,
        units,
        scheduler_readable,
    } = inputs;
    if let Some(why) = stage_error {
        return EffectivePolicy::Invalid {
            why: why.to_string(),
        };
    }
    let undecided = |why| EffectivePolicy::Undecided { why };
    match choice {
        Some(_) if !covered => return undecided(UndecidedWhy::ConfigDoesNotNameThisStage),
        Some(StageReclaimChoice::Off) => return EffectivePolicy::Off,
        Some(StageReclaimChoice::Auto) => {
            return EffectivePolicy::Auto {
                source: AutoSource::Config,
            }
        }
        None => {}
    }
    if !scheduler_readable {
        return undecided(UndecidedWhy::SchedulerUnreadable);
    }
    let ours: Vec<&WeeklyUnit> = units
        .iter()
        .filter(|unit| unit.stage_id.as_deref() == Some(id) && unit.unreadable.is_none())
        .collect();
    let applying = || ours.iter().filter(|unit| unit.apply);
    if let Some(unit) = applying().find(|unit| unit.activity == UnitActivity::Active) {
        return EffectivePolicy::Auto {
            source: AutoSource::WeeklyTimer {
                unit_has_overrides: !unit.overrides.is_empty(),
            },
        };
    }
    if applying().any(|unit| unit.activity == UnitActivity::Unknown) {
        undecided(UndecidedWhy::UnitActivityUnknown)
    } else if applying().next().is_some() {
        undecided(UndecidedWhy::UnitNotActive)
    } else if let Some(why) = units.iter().find_map(|unit| unit.unreadable.clone()) {
        undecided(UndecidedWhy::UnitUnreadable(why))
    } else if !ours.is_empty() {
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
    /// 24 h after a blocked, refused or never-finished attempt.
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
/// `deferred` adds no wait, so it is retried on the next pass.
pub fn due(now: u64, record: &StageRecordRead, first_seen: Option<u64>, every_days: u64) -> Due {
    let interval = days(every_days);
    due_after(now, record, first_seen, None, interval, interval)
}

/// How far apart automatic reclaims are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cadence {
    pub every_days: u64,
    /// The wait before the first one, from when `auto` was switched on.
    pub first_days: u64,
}

fn days(count: u64) -> u64 {
    count.max(1).saturating_mul(DAY_SECS)
}

/// The longest a pass waits for a stage whose answer is the weekly job. The job
/// fires seven days after its own last success, so the pass acts a day before
/// that; otherwise it would never come first and the job would never be retired.
const WEEKLY_MAX_WAIT_SECS: u64 = 6 * DAY_SECS;

/// [`due`] for a stage that is `auto`, by where the answer comes from.
///
/// Written in the config, the answer has a clock of its own
/// ([`crate::reclaimstate::note_auto`]): nothing is due within the first wait
/// of it, whatever was reclaimed before. A clock no run has started yet starts
/// now.
pub fn due_for(source: AutoSource, now: u64, record: &StageRecordRead, cadence: Cadence) -> Due {
    let interval = days(cadence.every_days);
    let first = days(cadence.first_days);
    match (source, record) {
        (AutoSource::WeeklyTimer { .. }, _) => due_after(
            now,
            record,
            None,
            None,
            interval.min(WEEKLY_MAX_WAIT_SECS),
            first.min(WEEKLY_MAX_WAIT_SECS),
        ),
        (AutoSource::Config, StageRecordRead::Unreadable(_)) => {
            due_after(now, record, None, None, interval, first)
        }
        (AutoSource::Config, StageRecordRead::Missing) => {
            due_after(now, record, Some(now), Some(now), interval, first)
        }
        (AutoSource::Config, StageRecordRead::Present(present)) => {
            let since = present.auto_since_unix.unwrap_or(now);
            due_after(now, record, Some(since), Some(since), interval, first)
        }
    }
}

/// `not_before` sets aside a success older than it, so the interval counts from
/// `first_seen` instead, and is then `first`.
fn due_after(
    now: u64,
    record: &StageRecordRead,
    first_seen: Option<u64>,
    not_before: Option<u64>,
    interval: u64,
    first: u64,
) -> Due {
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
    let success = record.and_then(|record| record.last_applied_ok_unix);
    let ahead_of = success;
    let success = success.filter(|at| not_before.is_none_or(|floor| *at >= floor));
    let attempt = record.and_then(|record| record.last_attempt.as_ref());
    let first_seen = first_seen.or_else(|| record.and_then(|record| record.first_seen_unix));
    let ahead = now.saturating_add(CLOCK_SKEW_SECS);
    if [
        ahead_of,
        first_seen,
        attempt.map(|a| a.started_at_unix),
        attempt.and_then(|a| a.finished_at_unix),
    ]
    .into_iter()
    .flatten()
    .any(|at| at > ahead)
    {
        return Due::ClockUnusable;
    }
    let (mut at, mut reason) = match success {
        Some(success) => (success.saturating_add(interval), NotBeforeReason::Interval),
        None => (
            // reason: with no first-seen the clock starts now, which is the
            // latest it can have started.
            first_seen.unwrap_or(now).saturating_add(first),
            NotBeforeReason::FirstSeen,
        ),
    };
    let failed_at = attempt.and_then(|attempt| match attempt.outcome {
        Some(StageOutcome::Ok | StageOutcome::Deferred) => None,
        // reason: a never-finished attempt has only its start to count from.
        Some(StageOutcome::Blocked | StageOutcome::Refused) | None => {
            Some(attempt.finished_at_unix.unwrap_or(attempt.started_at_unix))
        }
    });
    if let Some(failed_at) = failed_at {
        let retry = failed_at.saturating_add(RETRY_AFTER_SECS);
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

/// `stage.reclaim_every_days`, or the defaults.
pub fn cadence(config: &Config) -> Cadence {
    match config
        .stage
        .as_ref()
        .and_then(|stage| stage.reclaim_every_days)
    {
        Some(written) => Cadence {
            every_days: written,
            first_days: written,
        },
        // reason: an absent key is the documented default, not an unknown.
        None => Cadence {
            every_days: DEFAULT_RECLAIM_EVERY_DAYS,
            first_days: DEFAULT_FIRST_RECLAIM_DAYS,
        },
    }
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
        attempt: Option<(u64, Option<StageOutcome>)>,
    ) -> StageRecordRead {
        StageRecordRead::Present(StageRecord {
            first_seen_unix: first_seen,
            last_applied_ok_unix: success,
            last_attempt: attempt.map(|(at, outcome)| StageAttempt {
                started_at_unix: at,
                finished_at_unix: outcome.map(|_| at),
                outcome,
                ..StageAttempt::default()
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

    fn unit(words: &[&str], activity: UnitActivity) -> WeeklyUnit {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        WeeklyUnit::from_command_tokens("u", &words, activity)
    }

    fn ask(
        choice: Option<StageReclaimChoice>,
        covered: bool,
        id: &str,
        units: &[WeeklyUnit],
    ) -> EffectivePolicy {
        effective(PolicyInputs {
            stage_error: None,
            choice,
            covered,
            id,
            units,
            scheduler_readable: true,
        })
    }

    fn undecided(why: UndecidedWhy) -> EffectivePolicy {
        EffectivePolicy::Undecided { why }
    }

    #[test]
    fn a_written_answer_covers_only_the_stage_the_table_names() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let (ida, idb) = (stage_id(&a).unwrap(), stage_id(&b).unwrap());
        let config: Config = toml::from_str(&format!(
            "[stage]\npath = '{}'\nreclaim = \"auto\"\n",
            a.display()
        ))
        .unwrap();
        assert!(config_covers_stage(&config, &ida));
        assert!(!config_covers_stage(&config, &idb));
        let host_only: Config = toml::from_str(&format!(
            "[stage]\nreclaim = \"auto\"\n[native_host]\nstage = '{}'\n",
            a.display()
        ))
        .unwrap();
        assert!(!config_covers_stage(&host_only, &ida));

        let weekly = unit(
            &["--stage", b.to_str().unwrap(), "--apply"],
            UnitActivity::Active,
        );
        for choice in [StageReclaimChoice::Auto, StageReclaimChoice::Off] {
            assert_eq!(
                ask(Some(choice), false, &idb, std::slice::from_ref(&weekly)),
                undecided(UndecidedWhy::ConfigDoesNotNameThisStage)
            );
        }
        assert_eq!(
            ask(Some(StageReclaimChoice::Auto), true, &ida, &[]),
            EffectivePolicy::Auto {
                source: AutoSource::Config
            }
        );
    }

    #[test]
    fn a_stage_error_is_invalid_whatever_else_says_auto() {
        let got = effective(PolicyInputs {
            stage_error: Some("`stage.x`: unknown"),
            choice: Some(StageReclaimChoice::Auto),
            covered: true,
            id: "i",
            units: &[],
            scheduler_readable: true,
        });
        assert!(matches!(got, EffectivePolicy::Invalid { .. }), "{got:?}");
    }

    #[test]
    fn a_weekly_unit_counts_only_when_active_applying_and_for_this_stage() {
        use UnitActivity::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap().to_string();
        let id = stage_id(dir.path()).unwrap();
        let words = ["reclaim-stage", "--stage", &path, "--apply"];
        let one = |unit: WeeklyUnit| ask(None, false, &id, &[unit]);
        let auto = |unit_has_overrides| EffectivePolicy::Auto {
            source: AutoSource::WeeklyTimer { unit_has_overrides },
        };

        assert_eq!(one(unit(&words, Active)), auto(false));
        assert_eq!(
            one(unit(&words, Inactive)),
            undecided(UndecidedWhy::UnitNotActive)
        );
        assert_eq!(
            one(unit(&words, Unknown)),
            undecided(UndecidedWhy::UnitActivityUnknown)
        );
        assert_eq!(
            one(unit(&[&format!("--stage={path}")], Active)),
            undecided(UndecidedWhy::UnitDoesNotApply)
        );
        assert_eq!(
            one(unit(&["--stage", "/nowhere/else", "--apply"], Active)),
            undecided(UndecidedWhy::UnitNamesAnotherStage)
        );
        assert_eq!(
            ask(None, false, &id, &[]),
            undecided(UndecidedWhy::NoWeeklyUnit)
        );
        for flag in OVERRIDE_FLAGS {
            let mut with = words.to_vec();
            with.extend([flag, "v"]);
            let parsed = unit(&with, Active);
            assert_eq!(parsed.overrides, [flag]);
            assert_eq!(one(parsed), auto(true));
        }
        assert_eq!(
            effective(PolicyInputs {
                stage_error: None,
                choice: None,
                covered: false,
                id: &id,
                units: &[unit(&words, Active)],
                scheduler_readable: false,
            }),
            undecided(UndecidedWhy::SchedulerUnreadable)
        );
    }

    #[test]
    fn a_broken_table_keeps_its_path_and_a_bad_path_names_no_stage() {
        let config = Config {
            stage_error: Some("x".to_string()),
            stage_error_path: Some("/a".to_string()),
            ..Config::default()
        };
        assert_eq!(configured_stage(&config).unwrap().path, Path::new("/a"));
        let mut config: Config = toml::from_str("[native_host]\nstage = \"/b\"\n").unwrap();
        config.stage_path_bad = true;
        assert!(configured_stage(&config).is_none());
    }

    #[test]
    fn the_v2_record_goes_to_the_weekly_stage_else_the_configured_one() {
        let dir = tempfile::tempdir().unwrap();
        let id = stage_id(dir.path()).unwrap();
        let weekly = unit(
            &["--stage", dir.path().to_str().unwrap()],
            UnitActivity::Inactive,
        );
        assert_eq!(legacy_owner(&[weekly], Some("cfg")), Some(id));
        assert_eq!(legacy_owner(&[], Some("cfg")), Some("cfg".to_string()));
        let gone = unit(&["--stage", "/nowhere/else"], UnitActivity::Active);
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
    fn the_first_reclaim_waits_seven_days_and_the_next_ones_a_day() {
        let config = |text: &str| toml::from_str::<Config>(text).unwrap();
        let default = cadence(&config("[stage]\nreclaim = 'auto'\n"));
        assert_eq!((default.every_days, default.first_days), (1, 7));
        let written = cadence(&config("[stage]\nreclaim_every_days = 3\n"));
        assert_eq!((written.every_days, written.first_days), (3, 3));

        let mut on = record(Some(T), None, None);
        let StageRecordRead::Present(present) = &mut on else {
            unreachable!()
        };
        present.auto_since_unix = Some(T);
        assert_eq!(
            due_for(AutoSource::Config, T + 2 * DAY, &on, default),
            Due::NotBefore(T + 7 * DAY, NotBeforeReason::FirstSeen)
        );
        let StageRecordRead::Present(present) = &mut on else {
            unreachable!()
        };
        present.last_applied_ok_unix = Some(T + 7 * DAY);
        assert_eq!(
            due_for(AutoSource::Config, T + 7 * DAY + 1, &on, default),
            Due::NotBefore(T + 8 * DAY, NotBeforeReason::Interval)
        );
    }

    /// The weekly job's lead must not turn a one-day interval into every pass.
    #[test]
    fn a_stage_answered_by_the_weekly_job_waits_its_interval_and_beats_the_job() {
        let source = AutoSource::WeeklyTimer {
            unit_has_overrides: false,
        };
        let done = record(Some(T), Some(T), None);
        for (every_days, wait) in [(1, 1), (3, 3), (7, 6), (30, 6)] {
            let cadence = Cadence {
                every_days,
                first_days: 7,
            };
            assert_eq!(
                due_for(source, T + 60, &done, cadence),
                Due::NotBefore(T + wait * DAY, NotBeforeReason::Interval),
                "{every_days}"
            );
        }
    }

    #[test]
    fn the_interval_counts_from_success_and_failures_retry_after_a_day() {
        use StageOutcome::*;
        let ok = record(Some(T - 99 * DAY), Some(T), Some((T, Some(Ok))));
        assert_eq!(
            due(T + DAY, &ok, None, 7),
            Due::NotBefore(T + 7 * DAY, NotBeforeReason::Interval)
        );
        assert_eq!(due(T + 7 * DAY, &ok, None, 7), Due::Now);
        // `None` is an attempt that started and never finished.
        for outcome in [Some(Blocked), Some(Refused), None] {
            let failed = record(None, Some(T), Some((T + 7 * DAY, outcome)));
            assert_eq!(
                due(T + 7 * DAY + 1, &failed, None, 7),
                Due::NotBefore(T + 8 * DAY, NotBeforeReason::Retry)
            );
            assert_eq!(due(T + 8 * DAY, &failed, None, 7), Due::Now);
        }
        let deferred = record(None, Some(T), Some((T + 7 * DAY, Some(Deferred))));
        assert_eq!(due(T + 7 * DAY + 1, &deferred, None, 7), Due::Now);
        // A failure shortly after a success does not pull the next run forward.
        let early = record(None, Some(T), Some((T + DAY, Some(Blocked))));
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
                Some((T + 30 * DAY, Some(StageOutcome::Ok))),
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
