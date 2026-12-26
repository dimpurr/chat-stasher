//! Configuration handling for chat-stasher.
//!
//! The config lives at `~/.config/chat-stasher/config.toml`. A **missing** file
//! is the normal first-run state and is not an error: the tool runs with the
//! built-in defaults. A file that **exists but cannot be used** — unreadable, not
//! valid TOML, or carrying a path this tool cannot resolve — is a hard error, and
//! [`Config::load`] returns it rather than substituting defaults.
//!
//! The asymmetry is the point. `[destinations]` lists the places a copy of the
//! archive lives, so replacing a file the user wrote with the built-in defaults
//! *empties that list*: a scheduled `push` then runs as though no remote
//! destination had ever been declared, and the archive looks complete on a
//! machine whose copy was never written. "This config says nothing" and "I could
//! not read this config" are two different states (`CLAUDE.md`, invariant 1) and
//! a typo is not a statement that the user keeps no copies.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Directory + filename of the config relative to the user's config home
/// (`$XDG_CONFIG_HOME`, falling back to `~/.config`).
pub const CONFIG_RELATIVE_PATH: &str = "chat-stasher/config.toml";

/// Runtime override for [`Config::rustic_cache_dir`], read when the config
/// loads.
///
/// Set to a non-empty path to point this process's rustic metadata cache
/// somewhere else without editing the user's file — a CI job or a sandbox with
/// a read-only home. It is deliberately the *product's* knob and not the
/// platform's: rustic's own default root comes from `dirs::cache_dir()`, which
/// on Windows is the Known Folder API (`dirs-6.0.0` `src/win.rs:10` →
/// `known_folder_local_app_data`), so `XDG_CACHE_HOME` and `HOME` cannot move
/// it there. A path named here reaches rustic as `cache_dir`, which rustic
/// honours on every platform because the product resolves it. A
/// per-destination `cache_dir` still wins over this, being the more specific
/// setting.
pub const RUSTIC_CACHE_DIR_ENV: &str = "CHAT_STASHER_RUSTIC_CACHE_DIR";

/// Where the effective configuration came from.
///
/// A missing file is the normal first-run default. `Unreadable` is a different
/// thing entirely: it records that *no* effective configuration exists because
/// the file is there and could not be used, and it is the value `doctor` reports
/// in that case. Nothing ever runs on defaults under it — that is what
/// [`Config::load`] returning `Err` prevents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfigSource {
    File,
    FileAfterWindowsPathRepair,
    #[default]
    DefaultsMissing,
    /// The file exists but could not be read, parsed or resolved, so there is no
    /// effective configuration and the command did not run.
    Unreadable,
}

impl ConfigSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::FileAfterWindowsPathRepair => "file_after_windows_path_repair",
            Self::DefaultsMissing => "defaults_missing",
            Self::Unreadable => "unreadable",
        }
    }
}

/// Everything the tool knows how to configure today.
///
/// All fields are optional on purpose: `None` means "use the default for this
/// machine". Because TOML has no `null`, `Option<T>` fields are simply
/// omitted from a freshly written template file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Provenance of this effective configuration. It is runtime metadata, not
    /// part of the TOML schema.
    #[serde(skip)]
    pub source: ConfigSource,
    /// Where archived snapshots will live once `push` is implemented.
    /// Kept so the config schema is stable.
    pub archive_root: Option<String>,
    /// Explicitly pin this machine's archive partition name (ADR-018).
    ///
    /// Before ADR-018 the partition was derived from the hostname, which
    /// silently merged every machine with the same default hostname (e.g. two
    /// Macs both named `Mac`) into one partition. Now a fresh install uses a
    /// random 128-bit identity instead, and **existing** installs keep their
    /// old partition by setting `machine = "<partition-name>"` here — the one
    /// line that protects an archive built before the change. New installs
    /// leave it empty and an identity is generated automatically. An empty
    /// value counts as unset.
    pub machine: Option<String>,
    /// Root directory that holds Claude Code session JSONL files.
    /// Alias of `harness_roots["claude-code"]`, kept for compatibility.
    pub claude_projects_dir: Option<String>,
    /// Root directory that holds Codex session JSONL files.
    /// Alias of `harness_roots["codex"]`.
    pub codex_sessions_dir: Option<String>,
    /// Explicit per-harness store roots, keyed by **registry harness id**
    /// (`claude-code`, `codex`, `gemini-cli`, `opencode`, `cursor`, `grok`, …).
    ///
    /// This is the user *stating* where a harness keeps its sessions, which is
    /// categorically different from the path registry *guessing* one. The
    /// registry's per-platform template and its `confidence` gate exist to stop
    /// the scanner walking a guessed path; neither applies to a path the user
    /// wrote down. So an entry here outranks the template and bypasses the
    /// `unascertained` skip — see `scanner::probe_harness`.
    ///
    /// It does **not** relax "unknown is not empty": a configured path that
    /// does not exist still probes as missing and still reports an unknown
    /// session count, never `0`.
    pub harness_roots: BTreeMap<String, String>,
    /// Additional homes of a tool, scanned **beside** its normal store, keyed
    /// by registry harness id: `codex = ["~/.other-codex-home"]`. Each entry is
    /// what the tool's own home variable (`CODEX_HOME`) would name, so a Codex
    /// entry brings both its `sessions/` and `archived_sessions/`. A declared
    /// home that is missing or unreadable makes the count unknown, never `0`.
    pub harness_extra_roots: BTreeMap<String, Vec<String>>,
    /// Local rustic repository that `push`/`read` operate on.
    ///
    /// Default: `$XDG_DATA_HOME/chat-stasher/repo` (falls back to
    /// `~/.local/share/chat-stasher/repo`). A remote backend will later be
    /// expressed here too (e.g. `opendal:sftp`, proven in spike A4).
    pub rustic_repo: Option<String>,
    /// File that holds the persisted masterkey (`Credentials::Masterkey`).
    ///
    /// Written on repo init, read on open. Without it the repo is unreadable,
    /// so treat this file as the key to the whole archive.
    pub rustic_key_file: Option<String>,
    /// Cap on the concurrency handed to rustic (default 10).
    ///
    /// rustic's read side fans out to ~CPU cores by default; the cap is a
    /// config knob now so a remote backend's connection limit (e.g. <10 for
    /// SFTP) is honoured before it is wired in.
    pub rustic_connections: Option<usize>,
    /// Where rustic keeps this machine's local metadata cache.
    ///
    /// rustic caches snapshot / index / *tree* packs — metadata, never the
    /// data packs — under a per-machine directory (`dirs::cache_dir()/rustic`,
    /// e.g. `~/Library/Caches/rustic` on macOS). It is purely a speed-up; it
    /// holds no conversation content. `None` follows rustic's own per-platform
    /// default. Ignored when [`rustic_no_cache`](Self::rustic_no_cache) is set.
    pub rustic_cache_dir: Option<String>,
    /// Completely disable the local metadata cache (rustic `no_cache`).
    ///
    /// Default `false`. The cache holds metadata only — snapshots, index and
    /// *tree* packs — so turning it off loses no archive content; every open
    /// just re-reads that metadata instead of keeping it between runs. Turn it
    /// on to stop the cache directory from growing.
    pub rustic_no_cache: Option<bool>,

    /// How often an unattended run should archive, in seconds.
    ///
    /// Default `DEFAULT_BACKUP_INTERVAL_SECS` (hourly). The scheduling
    /// The schedule command reads this value when rendering launchd/systemd
    /// templates; the scheduler itself remains an external one-shot runner.
    ///
    /// Why hourly: it bounds worst-case loss to one hour, and G7/B18 measured
    /// the cost of that cadence directly. With shards bucketed
    /// (`DEFAULT_SHARD_BUCKET_CAP`) a 32 KB hourly delta settles around 152%
    /// cumulative amplification and stays bounded; without bucketing the
    /// per-push overhead grows linearly (R^2 = 0.99950) and reached 481% by
    /// push 200. Hourly is therefore only viable *because* buckets are capped.
    pub backup_interval_secs: Option<u64>,

    /// The wall-time budget one `run-once` pass should fit inside, in
    /// seconds (ISSUE-008 ②, W1084).
    ///
    /// Default `backup_interval_secs`: a scheduled pass is expected to
    /// finish well inside the interval it is scheduled at — the 2026-11-05
    /// incident was rounds of 44–98 minutes against an hourly cadence, none
    /// of them flagged anywhere because no check said how long a round
    /// should take. Set this when the line you want differs from your
    /// cadence (a 600 s budget on a 3600 s cadence is the tight line
    /// ISSUE-008 promises; the cadence can stay hourly).
    ///
    /// The pass records the budget in `run-state.json` as
    /// `budget_ms` beside its `last_duration_ms` and an `over_budget`
    /// judgment, so `status` shows the round's cost against its budget
    /// and a heartbeat can report a machine whose rounds keep running
    /// over. A pass that runs more than 50% over (strictly past 150% of
    /// the budget) writes a WARN line to the scheduled unit's error log
    /// naming the duration, the budget, the over-run percentage and the
    /// slowest phase.
    ///
    /// Zero is invalid and the pass refuses it with this key named — the
    /// alternative would be a budget every round is over.
    pub run_budget_secs: Option<u64>,

    /// Skip the archive run when no source file changed since the last one.
    ///
    /// Default `true`. A no-change push still writes a snapshot, and each
    /// snapshot re-writes the tree of every touched session directory — so
    /// pushing on a timer regardless of change pays that cost for nothing.
    pub push_only_if_changed: Option<bool>,

    /// First local hour of the nightly opencode full-sweep window
    /// (ISSUE-008 B, W1083). The window is half-open: `[start, end)`, and the
    /// first scheduled pass that starts inside it — once per local calendar
    /// day — re-reads every opencode session instead of gating on cursors,
    /// catching writes that moved no timestamp at all (the residue an
    /// incremental gate cannot see by construction; bounded to about a day).
    ///
    /// Default [`crate::collect::DEFAULT_OPENCODE_FULL_SWEEP_START_HOUR`]
    /// (0). Clamped into `0..=23` at its use site the way
    /// `rustic_connections` is; a nonsense value never fails the run, it
    /// reads as the nearest hour. A machine that misses every window hour
    /// still full-sweeps when the last completed one falls too far behind
    /// (see `collect::opencode_full_sweep_due`).
    pub opencode_full_sweep_start_hour: Option<u32>,

    /// One past the last local hour of the nightly opencode full-sweep
    /// window. Default
    /// [`crate::collect::DEFAULT_OPENCODE_FULL_SWEEP_END_HOUR`] (5). Setting
    /// the same hour as the start empties the window: the nightly round is
    /// off, and only the missed-window catch-up remains. A window may wrap
    /// midnight (`start` 22, `end` 5).
    pub opencode_full_sweep_end_hour: Option<u32>,

    /// Named destinations. More than one may be declared; each carries its own
    /// repository and its own key.
    ///
    /// ADR-013: a destination is a *place a copy lives*, not a shard of one
    /// archive — so "add a destination" means "keep one more full copy". The
    /// singular `rustic_*` fields above stay as the single-destination
    /// (pre-ADR-013) mode; once this table is non-empty every command that
    /// reaches a repository has to say **which** one, because picking one
    /// silently is exactly the failure this table exists to prevent.
    pub destinations: BTreeMap<String, DestinationConfig>,

    /// Native Messaging host settings (ADR-025, protocol v1).
    ///
    /// The whole section is optional, and every key inside it is optional too:
    /// "no `[native_host] stage`" is a *fourth* state, distinct from
    /// "declared but the path is gone". The host answers the first with `nack`
    /// `config` and the second with `nack` `stage-unavailable`, because the fix
    /// a user has to apply is different in each case.
    pub native_host: Option<NativeHostConfig>,

    /// Why `[cache]` could not be read, when it could not.
    ///
    /// Runtime metadata, like [`source`](Self::source), not part of the TOML
    /// schema — a `cache_error` line in the file is ignored.
    ///
    /// `None` means the section was absent (so the documented default quota
    /// applies) or read cleanly. `Some` means it was there and at least one of
    /// its values could not be read, and then the body cache is **off**: a
    /// mistyped quota must not activate a cache nobody asked for, and it must
    /// not take the rest of the file — `[destinations]`, the harness roots —
    /// down with it. `doctor` and `read` both report this instead of a quota.
    #[serde(skip)]
    pub cache_error: Option<String>,

    /// The `[cache]` section: this machine's body cache (ADR-034).
    ///
    /// Distinct from `rustic_cache_dir` / `rustic_no_cache` above, which are
    /// rustic's own **metadata** cache (snapshots, index, tree packs). This one
    /// holds conversation **bodies** — the bytes that made a warm `read` of a
    /// 107 MB session cost 22.6 s (W117) — and is one quota shared by every
    /// destination on this machine, never an allowance per destination.
    pub cache: Option<CacheSectionConfig>,

    /// The `[reclaim]` section (ADR-060 D5): the stage reclaim's two knobs —
    /// the degrade-after window that turns a destination healthy or
    /// degraded (globally; per-destination overrides in
    /// [`DestinationConfig::degrade_after_days`]), and the stage cap whose
    /// only consequence is a red alarm on `status`, `doctor` and the menu
    /// bar. Absent means both defaults apply: 7 days (the weekly reclaim
    /// cadence) and 10 GiB.
    pub reclaim: Option<ReclaimSectionConfig>,

    /// The `[stage]` section (ADR-067 D1): the stage's one home in the config,
    /// with the retention policy that belongs to it.
    ///
    /// `None` means the table is absent, which is a different fact from either
    /// answer to `reclaim` (see [`crate::stagepolicy::effective`]).
    pub stage: Option<StageSectionConfig>,

    /// Why `[stage]` could not be used, when it could not; runtime metadata
    /// like [`cache_error`](Self::cache_error). The rest of the file is in
    /// force and [`stage`](Self::stage) is `None`: a retention typo stops
    /// reclaim, never the backup.
    #[serde(skip)]
    pub stage_error: Option<String>,

    /// The `path` of a `[stage]` table that has a [`stage_error`](Self::stage_error)
    /// elsewhere, so the backup still knows its stage.
    #[serde(skip)]
    pub stage_error_path: Option<String>,

    /// `[stage] path` is written and unusable. There is then no configured
    /// stage at all: no fallback to another directory than the one meant.
    #[serde(skip)]
    pub stage_path_bad: bool,

    /// The `[pull]` section: API-pull producers the scheduled pass pulls
    /// before its collect step (LETTA-P3). Absent means no producer is
    /// declared and the pass's behaviour is unchanged.
    pub pull: Option<PullSectionConfig>,

    /// The `[mirror]` section: this machine's local mirror (ADR-062 / LM-2).
    ///
    /// One declared destination, copied file by file, byte for byte, into
    /// `<data root>/mirror/<mirror_of>` — the whole archive of every machine
    /// that pushes to that destination, ciphertext only, written with the
    /// destination's existing key (copying `keys/` copies the same encrypted
    /// master key; it creates no new key and no new plaintext anywhere).
    ///
    /// Off by default, and off when absent: nothing changes on a machine
    /// that never configures one. The hourly pass copies after its push,
    /// inside the round's leftover budget; a stopped round resumes the next
    /// pass (the first fill of a large repository spans several rounds), and
    /// `chat-stasher mirror sync` runs the same copy on demand.
    pub mirror: Option<MirrorSectionConfig>,

    /// The `[sources]` table (ADR-065 D2): which registry sources this machine
    /// collects, keyed by **registry harness id**, each `"on"` or `"off"`.
    ///
    /// `None` means the table is absent, which is a different fact from a table
    /// with no entries: an absent table is the state before the user was ever
    /// asked (and is what the upgrade rule of `sources::evaluate` keys on), an
    /// empty one is a recorded decision that nothing is collected. A source
    /// with no entry has no recorded state and is `pending`, so it is not
    /// collected. A value other than `"on"` or `"off"` is a typo the user must
    /// see, so it makes the whole file unusable rather than reading as either.
    pub sources: Option<BTreeMap<String, SourceChoice>>,
}

/// One recorded answer in `[sources]`: the user turned a source on or off.
///
/// There is deliberately no `pending` value. Pending is the absence of an
/// answer, and a file that spelled it out would let a hand-written line claim
/// a decision nobody made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceChoice {
    On,
    Off,
}

impl SourceChoice {
    /// The word as it is written in the file.
    pub fn word(self) -> &'static str {
        match self {
            SourceChoice::On => "on",
            SourceChoice::Off => "off",
        }
    }
}

/// What [`Config::set_source_states`] did to the file, in the same three-state
/// shape the other config writers report: the caller prints which happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcesWrite {
    /// Ids whose entry was added or changed, with the previous value when there
    /// was one.
    pub changed: Vec<(String, Option<SourceChoice>)>,
    /// Ids that already held exactly the requested value. Nothing was written
    /// for them.
    pub unchanged: Vec<String>,
    /// True when the file was not rewritten at all (every entry was unchanged
    /// and the table already existed).
    pub file_untouched: bool,
}

/// The `[reclaim]` section (ADR-060 D5).
///
/// Every key is optional; absent keys take the documented defaults. The
/// section never *acts*: `stage_cap_bytes` is a bounded threshold behind an
/// alarm only — a stage over the cap is red on `status` / `doctor` / the
/// menu bar and nothing else happens (not a stop, not a forced reclaim) —
/// and `degrade_after_days` decides a destination's health, never its push
/// targeting (a degraded destination keeps receiving pushes exactly as
/// before).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReclaimSectionConfig {
    /// A destination whose last successful push is older than this many
    /// days is degraded: not consulted by the reclaim's proof, alarmed on
    /// every run. Overridable per destination with
    /// `[destinations.<name>] degrade_after_days`. Default 7 — the weekly
    /// reclaim cadence, long enough that a network blip cannot out-age a
    /// healthy destination, short enough that a misconfigured machine
    /// alarms instead of quietly growing forever.
    pub degrade_after_days: Option<u64>,
    /// The stage-cap alarm threshold: the stage's shard-body bytes (the
    /// `sessions/` tree only, `meta/` excluded) are compared against this
    /// and nothing else ever happens with the answer. Default
    /// [`crate::destdiag::DEFAULT_STAGE_CAP_BYTES`] (10 GiB); written with
    /// the same dual spelling `cache.max_bytes` accepts — `stage_cap_bytes
    /// = "10GB"` is 10⁹ bytes and `stage_cap_bytes = "10GiB"` is 2³⁰, so a
    /// value meant as one thing cannot be read as the other.
    pub stage_cap_bytes: Option<crate::body_cache::CacheSize>,
}

/// The `[stage]` section (ADR-067 D1).
///
/// An unknown key or value is never read as either answer: the whole table is
/// dropped and [`Config::stage_error`] says why, while the rest of the file
/// stays in force (the `[cache]` precedent).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StageSectionConfig {
    /// The stage directory. A leading `~/` is expanded; the result must be
    /// absolute, because a scheduled job's working directory is not the user's.
    pub path: Option<String>,
    /// The recorded retention answer. `None` is "not answered".
    pub reclaim: Option<StageReclaimChoice>,
    /// Days between two automatic reclaims, 1 to 90. Default
    /// [`crate::stagepolicy::DEFAULT_RECLAIM_EVERY_DAYS`].
    #[serde(deserialize_with = "reclaim_every_days_in_range")]
    pub reclaim_every_days: Option<u64>,
    /// Stage size alarm. It never stops a run and never forces a delete. Wins
    /// over `[reclaim] stage_cap_bytes` when both are present.
    pub warn_over: Option<crate::body_cache::CacheSize>,
}

/// The accepted band of `stage.reclaim_every_days`.
pub const STAGE_RECLAIM_EVERY_DAYS_RANGE: std::ops::RangeInclusive<u64> = 1..=90;

fn reclaim_every_days_in_range<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let days = i64::deserialize(deserializer)?;
    u64::try_from(days)
        .ok()
        .filter(|days| STAGE_RECLAIM_EVERY_DAYS_RANGE.contains(days))
        .map(Some)
        .ok_or_else(|| {
            serde::de::Error::custom(format!(
                "`stage.reclaim_every_days` must be from {} to {}, got {days}",
                STAGE_RECLAIM_EVERY_DAYS_RANGE.start(),
                STAGE_RECLAIM_EVERY_DAYS_RANGE.end()
            ))
        })
}

/// One recorded answer to `stage.reclaim`. There is no third value: an
/// unanswered question is the absence of the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageReclaimChoice {
    Auto,
    Off,
}

impl StageReclaimChoice {
    /// The word as it is written in the file.
    pub fn word(self) -> &'static str {
        match self {
            StageReclaimChoice::Auto => "auto",
            StageReclaimChoice::Off => "off",
        }
    }
}

/// What [`Config::set_stage_policy`] did to the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagePolicyWrite {
    /// The file was rewritten and read back.
    Written,
    /// Both keys already held the requested answers. Nothing was written.
    Unchanged,
}

/// The `[pull]` section. Only the `letta` producer exists today, and the
/// section rejects any other key: a declared producer this build does not
/// know would otherwise look declared while it is silently never pulled.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullSectionConfig {
    /// The `[pull.letta]` Letta API-pull producer declaration.
    pub letta: Option<LettaPullConfig>,
}

/// The `[pull.letta]` producer declaration for the scheduled pass.
///
/// Every key is optional in the *schema* sense; the pass resolves the
/// declaration through `letta::pass_pull`, which requires the account and the
/// inbox and validates the pacing band — an invalid declaration stops the
/// pass's pull with the key named rather than substituting defaults nobody
/// wrote.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LettaPullConfig {
    /// Stable provider account ID, independent of the API key. Never logged.
    pub account_id: Option<String>,
    /// Local inbox directory the producer's @3 bundles are published into.
    /// Declaring the producer means naming this inbox; the pass has no
    /// default for it.
    pub inbox: Option<String>,
    /// Durable private producer state; preserve its identity salt across
    /// restores. Default: the state directory's `api-pull/letta`.
    pub state: Option<String>,
    /// The provider credential. Accepts the shared credential-reference
    /// forms — `file:PATH`, `env-file:PATH:NAME`, `keychain:ACCOUNT` — or a
    /// literal; a reference that cannot be resolved refuses the config,
    /// naming this key. This is the form a timer can actually reach: a
    /// launchd or systemd job sees no login shell, so an exported
    /// `LETTA_API_KEY` is invisible to exactly the process the declared
    /// producer runs in. Never logged.
    pub api_key: Option<String>,
    /// Serial request pacing in milliseconds. Default: ~1 request/second.
    pub pace_ms: Option<u64>,
    /// Whole-pass wall-clock budget in seconds. Default: 600.
    pub budget_seconds: Option<u64>,
    /// Rows requested per page. Default: 100; accepted band 100–200.
    pub page_size: Option<u64>,
}

/// The `[cache]` section (ADR-034).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheSectionConfig {
    /// How much disk this machine's body cache may occupy, before the least
    /// recently used entries are evicted.
    ///
    /// Default: [`crate::body_cache::DEFAULT_MAX_BYTES`] (2 GiB). Write it as a
    /// plain byte count, or with a unit: `"50GB"` is 50 × 10⁹ bytes and
    /// `"50GiB"` is 50 × 2³⁰; both spellings are accepted so that a value meant
    /// as one thing cannot be read as the other. `0` turns the cache off
    /// entirely — reads then go to the remote as they did before ADR-034.
    ///
    /// The quota is not a promise about disk usage: it is enforced against the
    /// bytes of the entry files, and the cache is disposable, so `cache clear`
    /// reclaims all of it.
    pub max_bytes: Option<crate::body_cache::CacheSize>,
    /// Where the entries live. Default: this platform's cache directory
    /// (`~/Library/Caches/chat-stasher/body` on macOS), which is deliberate —
    /// ADR-034 requires a cache directory that takes part in no synchronisation
    /// and no backup-of-record.
    pub dir: Option<String>,
}

/// The `[native_host]` section.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NativeHostConfig {
    /// Absolute path of the stage the browser-spawned host writes to.
    ///
    /// Written by `chat-stasher install-native-host --stage <path>`. It is an
    /// absolute path on purpose: the browser starts the host with a working
    /// directory it chooses, so a relative value would resolve against a
    /// directory the user never named. The host never creates this directory —
    /// a stage that appears because a host was pointed at it is a stage
    /// nothing pushes.
    pub stage: Option<String>,
    /// Which declared destination `open_dashboard` opens (protocol §6.5), and —
    /// since W156 — the default the `ui` command uses when the config declares
    /// several and the command line named none.
    ///
    /// Hand-written, and deliberately the *only* way the extension's message
    /// learns a destination: ADR-013 forbids a default destination for
    /// retrieval, the extension that triggers the launch has no business
    /// naming — or choosing between — copies of the archive, and absent still
    /// means the dashboard cannot be opened from the popup (the host reports
    /// `nack` `config` rather than falling back to "there is only one, so it
    /// must be that one"). The `ui` command honours the same knob because one
    /// knob must keep one meaning: it opens the only declared destination
    /// without being told, and with several it opens only the one named here —
    /// or asks. Retrieval commands (`search`, `export`, `overview`) still name
    /// the copy, always.
    pub destination: Option<String>,
}

/// One named destination. Fields left unset fall back to the same defaults the
/// single-destination mode uses, so a destination can be declared with nothing
/// but a `repo`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DestinationConfig {
    /// Repository location (local path today, backend string later).
    pub repo: Option<String>,
    /// Masterkey file for *this* destination. Two destinations sharing one key
    /// file is legal but is not the default: each destination is expected to
    /// carry its own key.
    pub key_file: Option<String>,
    /// Per-destination concurrency cap (clamped like `rustic_connections`).
    pub connections: Option<usize>,
    /// Backend options forwarded verbatim (e.g. `endpoint` for `opendal:sftp`).
    pub options: BTreeMap<String, String>,
    /// Per-destination rustic cache root (overrides `rustic_cache_dir`).
    pub cache_dir: Option<String>,
    /// Per-destination `rustic_no_cache` (overrides the singular field).
    pub no_cache: Option<bool>,
    /// Per-destination degrade-after override (ADR-060 D2/D5, review ruling A1): the
    /// number of days after which a destination with no successful push is
    /// classified degraded. A hand-pushed destination — an external disk
    /// pushed about once a month, the shape `destinations.md` recommends —
    /// declares its own rhythm and stays healthy on it; *past* its own
    /// threshold it degrades and alarms exactly like the global rule.
    /// This never removes the destination's protection: it only answers
    /// "how behind is behind" for this one destination.
    pub degrade_after_days: Option<u64>,
}

/// What [`Config::set_native_host_stage`] did to the file.
///
/// `Unchanged` is deliberately a distinct outcome from `Updated`: it is the
/// only one that wrote no bytes, and a caller that prints "updated" for a
/// no-op teaches the user not to believe the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageKeyWrite {
    /// `[native_host] stage` was not in the file and is now.
    Added,
    /// It was there with a different value; `previous` is what it held.
    Updated { previous: String },
    /// It already held exactly this value. Nothing was written.
    Unchanged,
}

/// What [`Config::set_destination`] did to the file.
///
/// There is deliberately no `Updated` variant. A destination that is already
/// declared is the user's — `rustic init`'s precedent, which ADR-039 cites — and
/// a wizard that rewrote it could silently repoint an archive at a different
/// bucket or drop options it does not know about. So the only two outcomes are
/// "added a block that was not there" and "left a block that was".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationWrite {
    /// `[destinations.<name>]` was not in the file and now is.
    Added,
    /// `[destinations.<name>]` was already in the file. Nothing was written.
    AlreadyDeclared,
}

/// Replace `path` with `bytes` through a temp file in the same directory plus a
/// rename, so a reader — or a crash — sees either the old file or the new one,
/// never a half-written one. The temp name is dot-prefixed and pid-suffixed:
/// dot-prefixed because the config directory is not ours alone, pid-suffixed
/// because two concurrent installs must not share a temp file.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_string());
    let tmp = dir.join(format!(".{stem}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Best effort, and said out loud when it fails: a stray dot-file
            // left next to the user's config is debris this command is not
            // supposed to leave behind.
            if let Err(cleanup) = std::fs::remove_file(&tmp) {
                eprintln!(
                    "warning: could not remove temporary {}: {cleanup}",
                    tmp.display()
                );
            }
            Err(e)
        }
    }
}

/// Decided default archive cadence: hourly.
pub const DEFAULT_BACKUP_INTERVAL_SECS: u64 = 3600;

impl Config {
    /// Load the configuration, or say why it cannot be used.
    ///
    /// Three outcomes, three states:
    ///
    /// - **file present and usable** → `Ok`, with `source` = [`ConfigSource::File`]
    ///   (or [`ConfigSource::FileAfterWindowsPathRepair`] when the backslash
    ///   recovery below is what made it parse) and every path field expanded;
    /// - **file absent** → `Ok` with the built-in defaults and
    ///   [`ConfigSource::DefaultsMissing`]. This is the normal first-run state;
    /// - **file present and unusable** → `Err`, naming the file and the reason:
    ///   line and column for a TOML error, the field name for a path that cannot
    ///   be resolved.
    ///
    /// The third case deliberately does **not** produce a defaults-filled
    /// `Config`. Defaults are the dangerous answer here rather than the safe
    /// one: they empty `[destinations]`, so a `push` that runs on them is
    /// indistinguishable from one whose config never named a destination — and
    /// the archive silently stops being copied anywhere. A caller that must keep
    /// going anyway (`doctor`, which reports what it could not check) handles the
    /// `Err` explicitly instead of being handed a fallback it cannot see.
    ///
    /// One failure inside an otherwise-fine file is still recovered rather than
    /// reported: a `[cache]` section whose values could not be read leaves the
    /// rest of the config in force, turns the body cache off and records why (see
    /// [`Config::cache_error`]). That is a *successful* load — the file was read,
    /// and every key the user wrote is either in force or named in
    /// `cache_error` — so it is `Ok`; see [`Config::recover`].
    pub fn load() -> anyhow::Result<Self> {
        let path = config_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // First run — no config yet. That is explicitly fine.
                let mut cfg = Config::default();
                cfg.apply_rustic_cache_dir_env();
                return Ok(cfg);
            }
            Err(e) => {
                return Err(unusable_config(&path, format!("it could not be read: {e}")));
            }
        };
        let mut cfg = Self::from_text(&raw)?;
        cfg.apply_rustic_cache_dir_env();
        Ok(cfg)
    }

    /// Pin [`rustic_cache_dir`](Self::rustic_cache_dir) from
    /// [`RUSTIC_CACHE_DIR_ENV`], when the environment names one.
    ///
    /// Applied after the file is read, because the environment is the more
    /// specific intent for *this* run: a wrapper (CI, a sandbox, the test
    /// harness) has to be able to relocate the metadata cache without editing
    /// the user's config. Only an explicitly named, non-empty value counts — an
    /// empty variable stays "unset", and the file's own setting (or rustic's
    /// per-platform default) is left alone.
    fn apply_rustic_cache_dir_env(&mut self) {
        if let Some(dir) = std::env::var_os(RUSTIC_CACHE_DIR_ENV) {
            if !dir.is_empty() {
                self.rustic_cache_dir = Some(dir.to_string_lossy().into_owned());
            }
        }
    }

    /// The text of a config file, as a config, degrading as far as the file
    /// itself allows.
    ///
    /// The recoveries below are the only degradations left; anything a recovery
    /// cannot account for is an `Err` (see [`Config::recover`]).
    fn from_text(raw: &str) -> anyhow::Result<Self> {
        match toml::from_str::<Config>(raw) {
            Ok(mut cfg) => {
                cfg.source = ConfigSource::File;
                expand_config_paths(&mut cfg)?;
                Ok(cfg)
            }
            Err(strict_error) => Self::recover(raw, &strict_error),
        }
    }

    /// What a config file means when a strict parse of it failed.
    ///
    /// Two recoveries, in order, and then a refusal. The second one is why this
    /// is a function of its own: a bad value inside `[cache]` used to replace the
    /// *entire* config with its defaults, which silently dropped every other
    /// section and — because an absent `[cache]` means the documented default
    /// quota — turned the cache on at a size nobody wrote.
    ///
    /// Neither recovery ends in a defaults-filled config. Both end in a config
    /// that is genuinely the file's meaning; when neither applies the file is
    /// refused rather than replaced, so "this file says something I cannot read"
    /// can never be answered with "this file says nothing".
    fn recover(raw: &str, strict_error: &toml::de::Error) -> anyhow::Result<Self> {
        // 1. A Windows path pasted verbatim into a basic string is not valid
        //    TOML, and rejecting the whole file over it would act as if the user
        //    never stated where their store lives.
        let repaired = recover_windows_paths(raw);
        if let Some(fixed) = repaired.as_deref() {
            if let Ok(mut cfg) = toml::from_str::<Config>(fixed) {
                warn_windows_paths();
                cfg.source = ConfigSource::FileAfterWindowsPathRepair;
                expand_config_paths(&mut cfg)?;
                return Ok(cfg);
            }
        }
        // 2. A `[stage]` table with an unknown key or a bad value. It is
        //    dropped and named; a retention typo must not stop an archive.
        if let Some(mut cfg) = salvage_bad_stage(repaired.as_deref().unwrap_or(raw)) {
            if repaired.is_some() {
                warn_windows_paths();
                cfg.source = ConfigSource::FileAfterWindowsPathRepair;
            } else {
                cfg.source = ConfigSource::File;
            }
            expand_config_paths(&mut cfg)?;
            eprintln!(
                "warning: {}, so the stage is not reclaimed and the rest of {} was applied",
                cfg.stage_error
                    .as_deref()
                    .unwrap_or("`[stage]` could not be read"),
                config_path().display()
            );
            return Ok(cfg);
        }
        // 3. A `[cache]` section that is present and unreadable. The rest of the
        //    file is provably fine — removing that one key is what makes it
        //    parse — so the rest of the file stays in force.
        if let Some(mut cfg) = salvage_unreadable_cache(repaired.as_deref().unwrap_or(raw)) {
            if repaired.is_some() {
                warn_windows_paths();
                cfg.source = ConfigSource::FileAfterWindowsPathRepair;
            } else {
                cfg.source = ConfigSource::File;
            }
            let why = format!("`[cache]` could not be read: {}", strict_error.message());
            eprintln!(
                "warning: {why}, so the body cache is off and the rest of {} was applied",
                config_path().display()
            );
            eprintln!(
                "         fix that value to turn the cache back on; `chat-stasher doctor` reports this too"
            );
            cfg.cache_error = Some(why);
            // The salvaged file is still checked for unresolvable paths: the
            // cache recovery accounts for one broken section, not for a `~`
            // that cannot be expanded somewhere else.
            expand_config_paths(&mut cfg)?;
            return Ok(cfg);
        }
        Err(unusable_config(
            &config_path(),
            format!("it is not valid TOML: {strict_error}"),
        ))
    }

    /// The store root the user explicitly declared for registry harness `id`,
    /// if any. Empty strings count as "not set" so a stray `foo = ""` cannot
    /// silently re-point a scan at the current directory.
    ///
    /// `harness_roots` wins over the two legacy single-harness fields, which
    /// remain aliases for the same thing.
    pub fn explicit_harness_root(&self, id: &str) -> Option<&str> {
        let legacy = match id {
            "claude-code" => self.claude_projects_dir.as_deref(),
            "codex" => self.codex_sessions_dir.as_deref(),
            _ => None,
        };
        self.harness_roots
            .get(id)
            .map(String::as_str)
            .or(legacy)
            .filter(|value| !value.is_empty())
    }

    /// The additional homes the user declared for registry harness `id`
    /// (`[harness_extra_roots]`). Empty when none were declared.
    pub fn extra_harness_roots(&self, id: &str) -> &[String] {
        self.harness_extra_roots
            .get(id)
            .map(Vec::as_slice)
            // reason: no key in the table is the user declaring no extra home, a fact and not an unknown
            .unwrap_or_default()
    }

    /// Write a documented, commented template config file if one does not
    /// already exist. Never overwrites an existing file.
    ///
    /// Written by hand (not `toml::to_string`) so the file can carry comments
    /// explaining each option to a human reading it for the first time.
    pub fn init_default(template: &str) -> std::io::Result<()> {
        let path = config_path();
        if path.exists() {
            eprintln!("config already exists: {}", path.display());
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, template)?;
        eprintln!("wrote default config: {}", path.display());
        Ok(())
    }

    /// Write `[native_host] stage = "<stage>"` into the config file, keeping
    /// everything else in that file byte-identical.
    ///
    /// The config is a *hand-written* file — the shipped template is nothing
    /// but comments — so a serde round-trip (`toml::to_string`) is not an
    /// option: it would re-emit the file and delete every comment the user
    /// wrote. When `[native_host]` already exists the new stage is spliced into
    /// the file's own bytes, so comments, other sections, a BOM and even the
    /// line endings (CRLF, LF or a mix) all survive untouched.
    ///
    /// Three outcomes, three states, and the caller prints which one happened:
    /// the key was absent and is now there, the key was there with a different
    /// value and has been replaced (the old value is returned so it can be
    /// shown), or the key already held exactly this value and **nothing was
    /// written at all** — not even a rewrite of identical bytes, so a file the
    /// user is editing is never touched by a no-op.
    ///
    /// A config file that exists but is not valid TOML is an error, never a
    /// silent overwrite: the parse failure is the user's text, and replacing it
    /// would delete whatever they were in the middle of writing.
    ///
    /// The two helpers below operate on a span-preserving [`toml_edit::Table`]
    /// borrowed from the `ImDocument`, so the byte offsets they splice point
    /// into the original `raw` text.
    pub fn set_native_host_stage(stage: &str) -> anyhow::Result<StageKeyWrite> {
        let path = config_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Same first-run path `init` takes, reused rather than
                // re-implemented, so the key lands in the documented template
                // instead of in a one-line file of our own invention.
                Config::init_default(DEFAULT_CONFIG_TEMPLATE)
                    .with_context(|| format!("write default config {}", path.display()))?;
                std::fs::read_to_string(&path)
                    .with_context(|| format!("read {}", path.display()))?
            }
            Err(e) => {
                return Err(e).with_context(|| format!("read {}", path.display()));
            }
        };
        // Parsed into a span-preserving `ImDocument`, not a mutable
        // `DocumentMut`. The immutable form keeps each key and value's byte
        // span into `raw`, which is what lets the update below splice only the
        // changed value instead of re-serialising the whole file — a
        // `DocumentMut` can edit the tree but discards the spans, and
        // `doc.to_string()` would then re-emit every line as LF and drop each
        // `\r`.
        let doc = toml_edit::ImDocument::parse(&raw)
            .with_context(|| format!("parse {} as TOML", path.display()))?;

        let previous = doc
            .get("native_host")
            .and_then(|section| section.get("stage"))
            .and_then(|item| item.as_str())
            .map(str::to_string);

        let outcome = match &previous {
            Some(old) if old == stage => return Ok(StageKeyWrite::Unchanged),
            Some(old) => StageKeyWrite::Updated {
                previous: old.clone(),
            },
            None => StageKeyWrite::Added,
        };

        // The value spelled the way TOML spells it; both the splice and the
        // append emit this same literal so the file speaks one form.
        let literal = toml_edit::Value::from(stage).to_string();

        // `[native_host]` present in the file: splice in only the stage's bytes.
        // Absent: append the section as text at EOF — never `DocumentMut::insert`,
        // which places a root table correctly only when the root already has a
        // key-value pair, and the shipped template has none (every line is a
        // comment), so an insert there would land the table *above* the file's
        // header comment: bytes preserved, but a file nobody would have written.
        // Appending is deterministic in both shapes and leaves every pre-existing
        // byte alone; the result is re-parsed below, so the format is still
        // checked.
        let updated: String = match doc.get("native_host") {
            Some(section) => match section.as_table() {
                Some(table) => set_existing_section_stage(&raw, table, &literal)?,
                // `native_host = 5`: saying so beats either silently replacing
                // the user's value or panicking on an index.
                None => anyhow::bail!(
                    "{}: `native_host` is not a table, so `stage` cannot be set in it",
                    path.display()
                ),
            },
            None => {
                let mut next = raw.clone();
                if !next.ends_with('\n') {
                    next.push('\n');
                }
                next.push_str(&format!(
                    "\n# ---------------------------------------------------------------- native_host\n\
                     # Stage the browser-spawned Native Messaging host writes to.\n\
                     # Written by `chat-stasher install-native-host --stage <path>`. The\n\
                     # host never creates this directory; it refuses to run if it is gone.\n\
                     [native_host]\nstage = {literal}\n"
                ));
                next
            }
        };

        // The post-condition, checked rather than assumed: the text about to be
        // written must parse, and must parse back to exactly the value asked
        // for. Writing a config the tool cannot read would be worse than
        // failing here, where the user's original file is still untouched.
        let reparsed: toml_edit::DocumentMut = updated.parse().with_context(|| {
            format!(
                "the updated config for {} would not be valid TOML; nothing was written",
                path.display()
            )
        })?;
        if reparsed
            .get("native_host")
            .and_then(|section| section.get("stage"))
            .and_then(|item| item.as_str())
            != Some(stage)
        {
            anyhow::bail!(
                "the updated config for {} would not read back the recorded stage; nothing was written",
                path.display()
            );
        }

        write_atomic(&path, updated.as_bytes())
            .with_context(|| format!("write {}", path.display()))?;
        Ok(outcome)
    }

    /// Whether `[destinations.<name>]` is already declared in the file, as a
    /// real table rather than a commented-out example.
    ///
    /// Read from the file, not from `Config`: the caller has a `Config` in hand,
    /// but a `Config` whose `[destinations]` section could not be read is
    /// precisely the case where the answer must not be "no, add one".
    pub fn destination_is_declared(name: &str) -> anyhow::Result<bool> {
        let path = config_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            // No config file yet ⇒ nothing is declared. Not an error: that is
            // the normal first-run state, and it is the same reading
            // `Config::load` gives it.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let doc = toml_edit::ImDocument::parse(&raw)
            .with_context(|| format!("parse {} as TOML", path.display()))?;
        Ok(doc
            .get("destinations")
            .and_then(|section| section.get(name))
            .is_some())
    }

    /// Add one `[destinations.<name>]` block, with its `options` table, to the
    /// config file.
    ///
    /// Appends at EOF, for the same reason [`Config::set_native_host_stage`]
    /// does: the shipped template has no live table at all (every line is a
    /// comment), and `DocumentMut::insert` places a root table above the file's
    /// header comment when the root has no key-value pair. Appending is
    /// deterministic in every shape of the file — a file that already has
    /// `[destinations.other]`, and one that has nothing — and leaves every
    /// pre-existing byte alone. The result is re-parsed below, so the format is
    /// still checked.
    ///
    /// Writes nothing and reports [`DestinationWrite::AlreadyDeclared`] when the
    /// name is already there. That is the `rustic init` precedent ADR-039 cites
    /// (check before you overwrite, so a re-run cannot clobber a hand-edited
    /// destination): a declared destination is the user's, and the caller
    /// verifies it rather than replacing it.
    ///
    /// `options` values are written **verbatim**, which is what makes this safe
    /// for credentials: an `env:NAME` value stays the three-character prefix and
    /// a variable name, and no secret ever passes through this function. The
    /// caller is responsible for that, and `setup`'s flags give it no other way
    /// to spell a credential.
    pub fn set_destination(
        name: &str,
        repo: &str,
        options: &BTreeMap<String, String>,
    ) -> anyhow::Result<DestinationWrite> {
        // A name that is not a bare TOML key is refused rather than quoted: a
        // name containing a dot would be appended as `[destinations.a.b]`, which
        // parses as a *nested* table and would make the whole `destinations`
        // map fail to deserialize — a config the tool then cannot load at all.
        // Refusing here keeps the user's file loadable.
        if !is_bare_toml_key(name) {
            // The rule stated here is the rule `is_bare_toml_key` enforces, and
            // nothing more: a leading digit is *allowed* (`[destinations.1box]` is
            // a key called `1box`), so a message that forbade it was describing a
            // check this code does not make.
            anyhow::bail!(
                "`{name}` cannot be a destination name: a destination is written as \
                 `[destinations.<name>]`, so the name must be letters, digits, `_` or `-`"
            );
        }
        if Self::destination_is_declared(name)? {
            return Ok(DestinationWrite::AlreadyDeclared);
        }

        let path = config_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Same first-run path `init` takes, reused rather than
                // re-implemented, so the block lands in the documented template
                // instead of in a one-file invention.
                Config::init_default(DEFAULT_CONFIG_TEMPLATE)
                    .with_context(|| format!("write default config {}", path.display()))?;
                std::fs::read_to_string(&path)
                    .with_context(|| format!("read {}", path.display()))?
            }
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };

        let mut next = raw.clone();
        if !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(&format!(
            "\n# ---------------------------------------------------------------- \
             destinations.{name}\n\
             # Written by `chat-stasher setup`. A full copy, not a shard: `dest-init` gives it\n\
             # the union of your local sources and what your other destinations hold.\n\
             [destinations.{name}]\nrepo = {repo}\n",
            repo = toml_edit::Value::from(repo).to_string()
        ));
        if !options.is_empty() {
            next.push_str(&format!("\n[destinations.{name}.options]\n"));
            for (key, value) in options {
                next.push_str(&format!(
                    "{key} = {value}\n",
                    value = toml_edit::Value::from(value.as_str()).to_string()
                ));
            }
        }

        // The post-condition, checked rather than assumed: the text about to be
        // written must parse, and every value asked for must read back from it
        // exactly. Writing a config the tool cannot read would be worse than
        // failing here, where the user's original file is still untouched.
        let reparsed: toml_edit::DocumentMut = next.parse().with_context(|| {
            format!(
                "the updated config for {} would not be valid TOML; nothing was written",
                path.display()
            )
        })?;
        let written_repo = reparsed
            .get("destinations")
            .and_then(|section| section.get(name))
            .and_then(|entry| entry.get("repo"))
            .and_then(|item| item.as_str());
        if written_repo != Some(repo) {
            anyhow::bail!(
                "the updated config for {} would not read back `destinations.{name}.repo`; \
                 nothing was written",
                path.display()
            );
        }
        for (key, value) in options {
            let written = reparsed
                .get("destinations")
                .and_then(|section| section.get(name))
                .and_then(|entry| entry.get("options"))
                .and_then(|table| table.get(key))
                .and_then(|item| item.as_str());
            if written != Some(value.as_str()) {
                anyhow::bail!(
                    "the updated config for {} would not read back \
                     `destinations.{name}.options.{key}`; nothing was written",
                    path.display()
                );
            }
        }

        // The tool must be able to *use* what was written, not merely parse it.
        // `from_text` runs the whole load path — path expansion, and the
        // `env:NAME` resolution that turns a written reference into the option
        // the backend receives — so a block that parses but does not load is
        // caught here, with the user's original file untouched.
        let loaded = Config::from_text(&next).with_context(|| {
            format!(
                "the updated config for {} would not load; nothing was written",
                path.display()
            )
        })?;
        if !loaded.destinations.contains_key(name) {
            anyhow::bail!(
                "the updated config for {} parses but declares no destination `{name}`; nothing \
                 was written",
                path.display()
            );
        }

        write_atomic(&path, next.as_bytes())
            .with_context(|| format!("write {}", path.display()))?;
        Ok(DestinationWrite::Added)
    }

    /// Record `[sources]` answers (ADR-065 D8) and touch nothing else in the
    /// file.
    ///
    /// Only the `[sources]` table changes. Every comment, every other section
    /// and the file's line endings survive byte for byte, for the reason
    /// [`Config::set_native_host_stage`] gives: this is a hand-written file and
    /// a serde round-trip would delete what the user wrote. A requested value
    /// the table already holds is not rewritten, and a call that changes
    /// nothing does not write the file at all.
    ///
    /// A file that exists but is not valid TOML is an error, never an
    /// overwrite. An absent file starts from the documented template, the same
    /// first-run path `init` takes.
    pub fn set_source_states(edits: &[(String, SourceChoice)]) -> anyhow::Result<SourcesWrite> {
        let path = config_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Config::init_default(DEFAULT_CONFIG_TEMPLATE)
                    .with_context(|| format!("write default config {}", path.display()))?;
                std::fs::read_to_string(&path)
                    .with_context(|| format!("read {}", path.display()))?
            }
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let (updated, outcome) = apply_source_edits(&raw, edits)
            .with_context(|| format!("update [sources] in {}", path.display()))?;
        if outcome.file_untouched {
            return Ok(outcome);
        }
        // The post-condition, checked rather than assumed: the text about to be
        // written must load as a config and read back every requested answer.
        // Writing a file the tool cannot read would be worse than failing here,
        // where the user's original file is still untouched.
        let loaded = Config::from_text(&updated).with_context(|| {
            format!(
                "the updated config for {} would not load; nothing was written",
                path.display()
            )
        })?;
        // reason: a table the text failed to produce reads back empty, and the
        // comparison below then refuses the write; nothing is assumed present.
        let table = loaded.sources.unwrap_or_default();
        for (id, choice) in edits {
            if table.get(id) != Some(choice) {
                anyhow::bail!(
                    "the updated config for {} would not read back `sources.{id}`; nothing was \
                     written",
                    path.display()
                );
            }
        }
        write_atomic(&path, updated.as_bytes())
            .with_context(|| format!("write {}", path.display()))?;
        Ok(outcome)
    }

    /// Expand `[stage] path`. Unlike every other path, a bad one is recorded
    /// on the stage and does not make the file unusable.
    ///
    /// A relative stage is bad: it would name a different directory for every
    /// working directory, and this one is deleted from.
    fn expand_stage_path(&mut self) {
        let slot = match self.stage.as_mut() {
            Some(stage) => &mut stage.path,
            None => &mut self.stage_error_path,
        };
        let Some(raw) = slot.as_deref() else { return };
        let why = match expand_and_verify(raw) {
            Ok(path) if path.is_absolute() => {
                *slot = Some(path.to_string_lossy().into_owned());
                return;
            }
            Ok(_) => "must be an absolute path (or start with `~/`)".to_string(),
            Err(e) => e.to_string(),
        };
        let why = format!("`stage.path`: {why}");
        self.stage = None;
        self.stage_error_path = None;
        self.stage_path_bad = true;
        self.stage_error = Some(match self.stage_error.take() {
            Some(earlier) => format!("{earlier}; {why}"),
            None => why,
        });
    }

    /// Record `[stage] path` and `[stage] reclaim` (ADR-067 D1, D6), keeping
    /// every other byte of the file, then read the file back.
    ///
    /// A `path` that already names the same directory under the user's own
    /// spelling (`~/…`) keeps that spelling. A `[stage]` written as an inline
    /// table or with dotted keys cannot be spliced and is refused, leaving the
    /// file untouched. An absent file starts from the documented template.
    pub fn set_stage_policy(
        path: &str,
        choice: StageReclaimChoice,
    ) -> anyhow::Result<StagePolicyWrite> {
        let file = config_path();
        let raw = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Config::init_default(DEFAULT_CONFIG_TEMPLATE)
                    .with_context(|| format!("write default config {}", file.display()))?;
                std::fs::read_to_string(&file)
                    .with_context(|| format!("read {}", file.display()))?
            }
            Err(e) => return Err(e).with_context(|| format!("read {}", file.display())),
        };
        let wanted = expand_and_verify(path).context("stage.path")?;
        if !wanted.is_absolute() {
            anyhow::bail!("stage.path: must be an absolute path (or start with `~/`)");
        }
        let updated = apply_stage_edits(&raw, path, choice)
            .with_context(|| format!("update [stage] in {}", file.display()))?;
        let Some(updated) = updated else {
            return Ok(StagePolicyWrite::Unchanged);
        };
        let reads_back = |text: &str| -> anyhow::Result<bool> {
            let loaded = Config::from_text(text)?;
            if let Some(why) = loaded.stage_error {
                anyhow::bail!("{why}");
            }
            Ok(loaded.stage.is_some_and(|stage| {
                stage.reclaim == Some(choice)
                    && stage.path.as_deref().map(Path::new) == Some(wanted.as_path())
            }))
        };
        if !reads_back(&updated).with_context(|| {
            format!(
                "the updated config for {} would not load; nothing was written",
                file.display()
            )
        })? {
            anyhow::bail!(
                "the updated config for {} would not read back `[stage]`; nothing was written",
                file.display()
            );
        }
        write_atomic(&file, updated.as_bytes())
            .with_context(|| format!("write {}", file.display()))?;
        // Read the file, not the string: a caller removes the old weekly job on
        // the strength of this answer.
        let written = std::fs::read_to_string(&file)
            .with_context(|| format!("read back {}", file.display()))?;
        if !reads_back(&written)? {
            anyhow::bail!(
                "{} did not read back `[stage]` after writing",
                file.display()
            );
        }
        Ok(StagePolicyWrite::Written)
    }

    /// Expand every path-typed field in place. Fields whose `~` cannot be
    /// expanded (missing home, `~otheruser`) — or that still contain a literal
    /// `~` component after expansion — are *dropped to their default* (`None`,
    /// an empty/removed map entry) and the problem is recorded in `problems`.
    /// A literal `~` must never survive into a path the tool then hands to the
    /// filesystem.
    ///
    /// Called from [`Config::load`] so every consumer of the effective config
    /// sees expanded paths and no consumer has to remember to expand.
    fn expand_all_paths(&mut self, problems: &mut Vec<String>) {
        expand_opt_field("archive_root", &mut self.archive_root, problems);
        expand_opt_field(
            "claude_projects_dir",
            &mut self.claude_projects_dir,
            problems,
        );
        expand_opt_field("codex_sessions_dir", &mut self.codex_sessions_dir, problems);
        expand_opt_field("rustic_repo", &mut self.rustic_repo, problems);
        expand_opt_field("rustic_key_file", &mut self.rustic_key_file, problems);
        expand_opt_field("rustic_cache_dir", &mut self.rustic_cache_dir, problems);

        if let Some(native_host) = self.native_host.as_mut() {
            expand_opt_field("native_host.stage", &mut native_host.stage, problems);
        }

        self.expand_stage_path();

        if let Some(cache) = self.cache.as_mut() {
            // `[cache] dir` is a path like any other, so it goes through the
            // same `~` handling. `max_bytes` is a size, not a path, and is
            // deliberately not touched here.
            expand_opt_field("cache.dir", &mut cache.dir, problems);
        }

        let mut bad_harness_roots: Vec<String> = Vec::new();
        for (id, root) in &mut self.harness_roots {
            match expand_and_verify(root) {
                Ok(path) => *root = path.to_string_lossy().into_owned(),
                Err(e) => {
                    problems.push(format!("harness_roots.{id}: {e}"));
                    bad_harness_roots.push(id.clone());
                }
            }
        }
        for id in bad_harness_roots {
            self.harness_roots.remove(&id);
        }

        // A relative entry would resolve against whatever directory the
        // scheduled job happens to start in, so only absolute homes are taken.
        for (id, homes) in &mut self.harness_extra_roots {
            homes.retain_mut(|home| match expand_and_verify(home) {
                Ok(path) if path.is_absolute() => {
                    *home = path.to_string_lossy().into_owned();
                    true
                }
                Ok(_) => {
                    problems.push(format!(
                        "harness_extra_roots.{id}: an entry must be an absolute path (or start with `~/`)"
                    ));
                    false
                }
                Err(e) => {
                    problems.push(format!("harness_extra_roots.{id}: {e}"));
                    false
                }
            });
        }

        for (name, dest) in &mut self.destinations {
            let repo_label = format!("destinations.{name}.repo");
            expand_opt_field(&repo_label, &mut dest.repo, problems);
            let key_label = format!("destinations.{name}.key_file");
            expand_opt_field(&key_label, &mut dest.key_file, problems);
            let cache_dir_label = format!("destinations.{name}.cache_dir");
            expand_opt_field(&cache_dir_label, &mut dest.cache_dir, problems);
            // Backend option values are forwarded verbatim to rustic, but a
            // value that names a local file (e.g. `key`/`root` for
            // `opendal:sftp`) is a path and gets the same `~` handling. Values
            // without a leading `~` are untouched by `expand_and_verify`.
            let mut bad_options: Vec<String> = Vec::new();
            for (key, value) in &mut dest.options {
                let label = format!("destinations.{name}.options.{key}");
                match expand_and_verify(value) {
                    Ok(path) => *value = path.to_string_lossy().into_owned(),
                    Err(e) => {
                        problems.push(format!("{label}: {e}"));
                        bad_options.push(key.clone());
                    }
                }
            }
            for key in bad_options {
                dest.options.remove(&key);
            }
        }

        if let Some(pull) = &mut self.pull {
            if let Some(letta) = &mut pull.letta {
                expand_opt_field("pull.letta.inbox", &mut letta.inbox, problems);
                expand_opt_field("pull.letta.state", &mut letta.state, problems);
            }
        }
    }
}

/// Run the post-parse path expansion over an effective config, returning an
/// error when any field could not be resolved.
///
/// A configured path that cannot be expanded is a config this tool cannot act
/// on, and *acting on the default instead* is the failure this whole module is
/// arranged to prevent (a `rustic_repo` of `~/stash/repo` silently becoming the
/// built-in repo path would push to a different repository than the one written
/// down). The fields are still cleared in place — a literal `~` is never handed
/// to the filesystem — but the caller does not keep the resulting config.
///
/// [`resolve_option_env_refs`] runs in the same pass, and its failures are
/// deliberately not part of this refusal: an `env:NAME` reference that cannot be
/// resolved **removes** the option instead of substituting a value, and the run
/// that needs it fails loudly. Removing a key cannot silently point a
/// destination at a value the file did not write — the destination is left
/// without the option its author named. The reason is **not printed per load**
/// (ISSUE-007 P0: a declared-but-unconfigured destination alarmed every
/// scheduled run, two lines an hour, while `status` said nothing a user could
/// act on); it is visible where it belongs instead — in `status`'s destination
/// availability list, in the `--help` epilogue, and as the one-line refusal
/// the destination's own use prints (`destdiag::missing_credentials_line`) —
/// which is not the
/// "act on a default nobody asked for" failure this function exists to refuse.
/// See `docs-dev/install.md` §4.5 for the operator-facing contract.
fn expand_config_paths(cfg: &mut Config) -> anyhow::Result<()> {
    let mut problems: Vec<String> = Vec::new();
    cfg.expand_all_paths(&mut problems);
    if !problems.is_empty() {
        return Err(unusable_config(
            &config_path(),
            format!(
                "it sets a path this tool cannot resolve: {}",
                problems.join("; ")
            ),
        ));
    }
    // Deliberately silent (ISSUE-007 P0 · the quiet hourly run): a destination
    // whose `env:NAME` references this process cannot see is a *steady state*
    // of the machine, not an event of this run, so it must not be re-announced
    // on every config load — the hourly timer logs showed it twice per run,
    // every run. The finding keeps its proper homes instead: `status`'s
    // availability rows and the `--help` epilogue name the destination and
    // the variables, and a command that actually reads or writes that
    // destination refuses with `destdiag::missing_credentials_line` before
    // dialing anything. Dropping the option stays fail-visible *to the
    // destination's own run*, exactly as before.
    let mut _env_problems: Vec<String> = Vec::new();
    resolve_option_env_refs(cfg, &mut _env_problems);
    // The persistent credential references are fail-closed, unlike `env:NAME`:
    // a `file:` / `env-file:` / `keychain:` reference that cannot be resolved
    // refuses the config, naming the option and the missing credential. This is
    // the fix for a scheduler or GUI process, which has no login shell and so
    // would otherwise find the option quietly gone and the destination
    // unreachable for no stated reason.
    if let Err(reason) = resolve_option_credential_refs(cfg) {
        return Err(CredentialRefused::new(&config_path(), reason).into());
    }
    Ok(())
}

/// The error for a config file that exists but cannot be used.
///
/// One shape for all three causes (unreadable, not valid TOML, a path that
/// cannot be resolved) so the user sees the same two things every time: the file
/// that has to be fixed, and what is wrong with it. The hint names the one action
/// that turns this back into a working run — and deliberately spells out that a
/// *missing* config file is a different, normal state, because the failure being
/// reported is easy to misread as "you have no config".
fn unusable_config(path: &Path, reason: String) -> anyhow::Error {
    anyhow::anyhow!(
        "config file {} exists but cannot be used: {reason}\n\
         hint: fix that file, or move it aside — an absent config file is the normal first-run \
         state and runs with the built-in defaults; this one exists and is not being ignored",
        path.display()
    )
}

/// A config refusal caused by a persistent credential reference that could not
/// be resolved — the fail-closed case of [`resolve_option_credential_refs`].
///
/// The rendered message is identical to any other unusable config; the type
/// exists so a `--json` caller can classify the refusal structurally (an
/// `anyhow` downcast, never a word matched in the prose), the same rule ADR-023
/// encodes with `RemoteErrorKind` slugs for remote failures: a menubar app that
/// cannot reach a `keychain:` / `file:` / `env-file:` reference needs its own
/// card, and it must not have to guess that from the sentence the CLI printed.
#[derive(Debug)]
pub struct CredentialRefused(String);

impl CredentialRefused {
    /// The refusal message: [`unusable_config`]'s own rendering, so the one
    /// wording exists in exactly one place and this type cannot drift from
    /// what any other unusable config prints.
    fn new(path: &Path, reason: String) -> Self {
        Self(format!("{:#}", unusable_config(path, reason)))
    }
}

impl std::fmt::Display for CredentialRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CredentialRefused {}

/// Replacement for an `env:NAME` option value, or the reason there is none.
///
/// The two states are kept apart here rather than inside the loop so that every
/// arm is reachable in a test on every platform: an environment variable whose
/// value is not valid Unicode cannot be planted portably, but the `Err` it
/// produces can be written down as a value.
enum EnvReference {
    /// The variable was set and non-empty; this is the secret.
    Resolved(String),
    /// The reference could not be used. Carries the message to print, which
    /// names the option and the variable and never the value.
    Unusable(String),
}

/// Turn one lookup outcome into a value or a named reason.
///
/// `NotPresent` and `NotUnicode` are different states with different fixes, so
/// they get different messages: collapsing them into one "unavailable" would
/// tell the operator to look for a variable that is already set.
fn classify_env_reference(
    label: &str,
    name: &str,
    lookup: Result<String, std::env::VarError>,
) -> EnvReference {
    match lookup {
        Ok(value) if !value.is_empty() => EnvReference::Resolved(value),
        Ok(_) => EnvReference::Unusable(format!(
            "{label}: environment variable {name} is set but empty"
        )),
        Err(std::env::VarError::NotUnicode(_)) => EnvReference::Unusable(format!(
            "{label}: environment variable {name} is set to a value that is not valid Unicode"
        )),
        Err(std::env::VarError::NotPresent) => EnvReference::Unusable(format!(
            "{label}: environment variable {name} is not set in this process"
        )),
    }
}

/// Whether `name` is a legal environment-variable name for an `env:NAME`
/// reference: a non-empty run of `A-Z`, `0-9` and `_`, not starting with a
/// digit.
///
/// One definition, used in two places that must agree — the config loader that
/// resolves such a reference ([`resolve_option_env_refs`]) and the wizard that
/// *writes* one from a name the user typed (`setup`'s `--remote-…-env` flags).
/// If they disagreed, the wizard could write a reference its own loader refuses,
/// and the destination would come back missing a credential with no explanation
/// of where it went.
///
/// The strictness carries a second duty at the writing end: a pasted credential
/// is not a legal variable name (AWS keys contain lowercase letters; a secret
/// access key contains `/` and `+`; a token contains `.` or `-`), so a secret
/// typed where a variable name was meant is refused by shape rather than
/// silently written into the config as a literal `env:` reference that would
/// never resolve.
pub fn is_env_reference_name(name: &str) -> bool {
    let mut chars = name.chars();
    // The first character cannot be a digit. `env:1FOO` names a variable no
    // shell can export, so accepting it accepts a reference that can only
    // resolve if something other than a shell set the variable.
    //
    // Written as two steps rather than one `enumerate`-indexed `match` because
    // that is what this used to be, and the first-character arm was
    // **unreachable**: the arm below it keyed on `_` for the index, so it
    // matched every first character the first arm did. The rule was stated and
    // not enforced, and a test written for the wizard (whose messages tell the
    // user this rule) is what found it.
    match chars.next() {
        Some(first) if first.is_ascii_uppercase() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
}

/// Whether `name` can be written as a **bare** TOML key in a table header —
/// the only form [`Config::set_destination`] writes.
///
/// Deliberately narrower than what TOML accepts. A quoted key (`"my.dest"`) is
/// legal TOML and would work in a header, but a *dotted* name is what this has
/// to exclude: `[destinations.a.b]` is a nested table, not a destination called
/// `a.b`, and `destinations` would stop deserializing as a map of
/// [`DestinationConfig`] — taking the whole config file down with it. Refusing
/// the shape is the difference between "that name is not allowed" and "your
/// config no longer loads".
///
/// No first-character rule, unlike [`is_env_reference_name`]: TOML's bare keys
/// are `A-Za-z0-9_-`, and a leading digit is legal there — `[destinations.1box]`
/// is a key called `1box`, and nothing about that is ambiguous in a header.
fn is_bare_toml_key(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Replace backend option values spelled `env:NAME` with the matching process
/// environment value. Invalid, empty, non-Unicode, and unset references are all
/// omitted, each with its own message; the value itself must never enter a log,
/// and neither must a malformed reference, which may be a secret pasted by
/// mistake.
fn resolve_option_env_refs(cfg: &mut Config, problems: &mut Vec<String>) {
    for (destination, entry) in &mut cfg.destinations {
        let mut unresolved = Vec::new();
        for (key, value) in &mut entry.options {
            let Some(name) = value.strip_prefix("env:") else {
                continue;
            };
            let label = format!("destinations.{destination}.options.{key}");
            if !is_env_reference_name(name) {
                // Deliberately does not echo `name`: a typo here is often a
                // secret written where a variable name was meant.
                problems.push(format!("{label}: invalid environment variable reference"));
                unresolved.push(key.clone());
                continue;
            }
            match classify_env_reference(&label, name, std::env::var(name)) {
                EnvReference::Resolved(secret) => *value = secret,
                EnvReference::Unusable(reason) => {
                    problems.push(reason);
                    unresolved.push(key.clone());
                }
            }
        }
        for key in unresolved {
            entry.options.remove(&key);
        }
    }
}

/// Resolve the persistent credential references (`file:`, `env-file:`,
/// `keychain:`) in every destination option, replacing each with its secret.
///
/// Returns the first failure as a sentence naming the option and the missing
/// credential, or `Ok(())` when every reference resolved (or none was one).
/// Unlike [`resolve_option_env_refs`] this is **fail-closed**: a reference that
/// cannot be used refuses the whole config, because silently dropping it is
/// exactly how a scheduled run and the menubar app end up unable to reach a
/// destination for a reason nobody can see. The rule and the reference syntax
/// live in [`crate::credentials`].
fn resolve_option_credential_refs(cfg: &mut Config) -> Result<(), String> {
    for (destination, entry) in &mut cfg.destinations {
        for (key, value) in &mut entry.options {
            match crate::credentials::resolve(value) {
                crate::credentials::Resolved::NotReference => {}
                crate::credentials::Resolved::Value(secret) => *value = secret,
                crate::credentials::Resolved::Missing(reason) => {
                    return Err(format!(
                        "destinations.{destination}.options.{key}: {reason}"
                    ));
                }
            }
        }
    }
    // The declared pull producer's credential goes through the same
    // resolver, fail-closed for the same reason: a timer-unreachable
    // reference would make every scheduled pass exit 3 at the credential
    // check, which is exactly the invisible failure this refusal exists to
    // turn into the one sentence the user can act on.
    if let Some(letta) = cfg.pull.as_mut().and_then(|pull| pull.letta.as_mut()) {
        if let Some(value) = &letta.api_key {
            match crate::credentials::resolve(value) {
                crate::credentials::Resolved::NotReference => {}
                crate::credentials::Resolved::Value(secret) => letta.api_key = Some(secret),
                crate::credentials::Resolved::Missing(reason) => {
                    return Err(format!("pull.letta.api_key: {reason}"));
                }
            }
        }
    }
    Ok(())
}

/// The two lines a backslash-repaired config is reported with.
fn warn_windows_paths() {
    eprintln!(
        "warning: config contains unescaped backslash paths (Windows spelling), read as literal paths: {}",
        config_path().display()
    );
    eprintln!(
        "         `\\` is the escape character in TOML; write 'C:\\path' (single quotes) or \"C:\\\\path\" to silence this warning"
    );
}

/// The config a file means when its only unreadable part is `[cache]`.
///
/// `None` unless removing the `cache` key is what makes the text parse — which
/// is exactly the case where every other key is fine and `[cache]` is the sole
/// problem. A file broken anywhere else keeps the caller's existing behaviour:
/// this recovery is deliberately scoped to the one section the body cache owns,
/// so it can never quietly promote a *different* broken section into a config
/// that looks valid.
fn salvage_unreadable_cache(text: &str) -> Option<Config> {
    let mut table: toml::Table = text.parse().ok()?;
    table.remove("cache")?;
    Config::deserialize(toml::Value::Table(table)).ok()
}

/// The config a file means when `[stage]` holds an unknown key or a bad value,
/// with the reason in [`Config::stage_error`]. `None` when `[stage]` is not at
/// fault or the file is broken elsewhere (a broken `[cache]` beside it is
/// recovered too).
fn salvage_bad_stage(text: &str) -> Option<Config> {
    let mut table: toml::Table = text.parse().ok()?;
    let stage = table.remove("stage")?;
    let problems = stage_problems(&stage);
    if problems.is_empty() {
        return None;
    }
    let mut cfg = match Config::deserialize(toml::Value::Table(table.clone())) {
        Ok(cfg) => cfg,
        Err(e) => {
            table.remove("cache")?;
            let mut cfg = Config::deserialize(toml::Value::Table(table)).ok()?;
            cfg.cache_error = Some(format!("`[cache]` could not be read: {e}"));
            cfg
        }
    };
    cfg.stage_error = Some(problems.join("; "));
    match stage.get("path") {
        Some(toml::Value::String(path)) => cfg.stage_error_path = Some(path.clone()),
        Some(_) => cfg.stage_path_bad = true,
        None => {}
    }
    Some(cfg)
}

/// One sentence per key of `[stage]` that cannot be read, each naming it.
fn stage_problems(stage: &toml::Value) -> Vec<String> {
    let Some(table) = stage.as_table() else {
        return vec!["`stage` must be a [stage] table".to_string()];
    };
    table
        .iter()
        .filter_map(|(key, value)| {
            let one = toml::Table::from_iter([(key.clone(), value.clone())]);
            StageSectionConfig::deserialize(toml::Value::Table(one))
                .err()
                .map(|e| format!("`stage.{key}`: {}", e.to_string().trim()))
        })
        .collect()
}

/// Characters that may legally follow a backslash inside a TOML basic string,
/// excluding the two hex escapes (`\uXXXX` / `\UXXXXXXXX`) handled separately.
///
/// Seven, and five of them stand for a **control character**: `\b` (0x08), `\t`,
/// `\n`, `\f`, `\r`. That is why they are the ambiguous half of the table, and
/// why [`repair_basic_string`] rewrites them too once a string is known to be
/// carrying a Windows path: no path contains a control character.
const TOML_SIMPLE_ESCAPES: [char; 7] = ['b', 't', 'n', 'f', 'r', '"', '\\'];

/// String-literal state while walking a config file. Only basic (double-quoted)
/// strings treat `\` as an escape, so only those may be rewritten.
#[derive(PartialEq, Eq, Clone, Copy)]
enum TomlSpan {
    Outside,
    Comment,
    Literal,
    MultiLiteral,
    Basic,
    MultiBasic,
}

/// True when `chars[i]` (a backslash) begins an escape TOML actually defines.
fn is_toml_escape(chars: &[char], i: usize) -> bool {
    let Some(&next) = chars.get(i + 1) else {
        return false;
    };
    if TOML_SIMPLE_ESCAPES.contains(&next) {
        return true;
    }
    // Line-ending backslash: in a multi-line basic string a backslash followed
    // by nothing but whitespace-to-end-of-line trims the newline. Doubling that
    // one would change a string TOML already reads correctly.
    if next == '\n' || next == '\r' {
        return true;
    }
    if next == ' ' || next == '\t' {
        return matches!(
            chars[i + 1..]
                .iter()
                .find(|c| **c != ' ' && **c != '\t')
                .copied(),
            Some('\n') | Some('\r')
        );
    }
    let digits = match next {
        'u' => 4,
        'U' => 8,
        _ => return false,
    };
    chars.len() > i + 1 + digits
        && chars[i + 2..i + 2 + digits]
            .iter()
            .all(|c| c.is_ascii_hexdigit())
}

/// Whether the basic string at `chars[start..end]` holds a backslash that is not
/// a TOML escape — which is the same statement as "this string carries a raw
/// Windows path", because a backslash that is not an escape is a separator.
///
/// Walks escape by escape rather than character by character: the second
/// backslash of a `\\` is not a separator, and reading it as one would put a
/// string that is spelled correctly into the case [`repair_basic_string`] calls
/// `strong`.
fn string_carries_a_raw_path(chars: &[char], start: usize, end: usize) -> bool {
    let mut i = start;
    while i < end {
        if chars[i] != '\\' {
            i += 1;
            continue;
        }
        if is_toml_escape(chars, i) {
            i += 2;
            continue;
        }
        return true;
    }
    false
}

/// Rewrite the basic string at `chars[start..end]` as the literal text the user
/// wrote, and say whether anything had to be doubled.
///
/// `strong` is set for a string that is already known to carry a raw Windows
/// path ([`string_carries_a_raw_path`]). It is what makes `\b`, `\t`, `\n`, `\f`
/// and `\r` separators too, and the reason is one sentence long: those five are
/// the escapes that stand for a control character, and no path contains a
/// control character. So in a string that is already a raw path,
/// `C:\Users\me\body-cache` is a path and `C:` + backspace + `ody-cache` is not
/// anything the user can have meant. Leaving them alone is exactly how a
/// repaired `[cache] dir` reached the body cache as a name Windows refuses
/// (`ERROR_INVALID_NAME`, "The filename, directory name, or volume label syntax
/// is incorrect", `os error 123`).
///
/// The three escapes that do **not** stand for one are still left alone even
/// here. `\\` is already a single literal backslash and doubling it would make
/// two; `\"` is the string's own delimiter and doubling it would end the string
/// early; `\uXXXX` / `\UXXXXXXXX` spell their payload out digit by digit, so a
/// separator is not what one looks like. (A control character written that way —
/// `\u0008` — therefore still survives a repair. It is reachable only by writing
/// those digits where a path separator belongs, which is not something a path
/// spells, and it is a value the strict parse already accepted as text.)
///
/// Every backslash that is not an escape, and every control escape in a `strong`
/// string, is doubled: the escape machinery of the *repair* is the same as the
/// one TOML reads, so `\\b` is a separator followed by the letter `b`.
fn repair_basic_string(chars: &[char], start: usize, end: usize, strong: bool) -> (String, bool) {
    let mut out = String::with_capacity(end - start + 8);
    let mut rewrote = false;
    let mut i = start;
    while i < end {
        let c = chars[i];
        if c != '\\' {
            out.push(c);
            i += 1;
            continue;
        }
        let next = chars.get(i + 1).copied();
        let doubles = !is_toml_escape(chars, i)
            || (strong && matches!(next, Some('b' | 't' | 'n' | 'f' | 'r')));
        if doubles {
            // Two backslashes, then the character after this one is read as
            // ordinary text — which is what turns `\b` into one separator.
            out.push('\\');
            out.push('\\');
            rewrote = true;
            i += 1;
            continue;
        }
        // An escape TOML defines, copied whole so its payload is never
        // re-examined as if it were text.
        out.push('\\');
        match next {
            Some(next) => {
                out.push(next);
                i += 2;
            }
            None => i += 1,
        }
    }
    (out, rewrote)
}

/// Emit one basic string — the text between its delimiters, `chars[start..end]` —
/// into `out`, repaired.
///
/// Whether the strong rule applies is decided here, once, at the end of the
/// string: it is a property of *this* string, so a file recovered for one path
/// keeps every other string's escapes exactly as they were.
fn emit_basic_string(
    out: &mut String,
    chars: &[char],
    start: usize,
    end: usize,
    rewrote: &mut bool,
) {
    if start >= end {
        return;
    }
    let strong = string_carries_a_raw_path(chars, start, end);
    let (fixed, changed) = repair_basic_string(chars, start, end, strong);
    *rewrote |= changed;
    out.push_str(&fixed);
}

/// Second chance for a config whose only problem is a Windows path pasted
/// verbatim into a basic string.
///
/// `cursor = "C:\Users\me\AppData\Roaming\Cursor\...\state.vscdb"` is the way a
/// Windows user naturally writes a path down — and it is not valid TOML, because
/// `\U` starts an 8-hex-digit escape. Rejecting the whole file over it means the
/// tool acts as if the user never stated where their store lives, which is the
/// same false claim `harness_roots` exists to prevent, one layer earlier.
///
/// So: every backslash that does **not** begin an escape TOML defines is doubled
/// (inside basic strings only — literal `'...'` strings, comments and bare keys
/// are copied untouched). Returns `None` when there was nothing to rewrite, so
/// the caller reports the original parse error rather than a misleading one.
///
/// This is strictly a *recovery* path: it only runs after a strict parse has
/// already failed, and it can never change the meaning of an escape sequence
/// TOML defines — with one boundary, which is the whole point of the second
/// half of this walk. A basic string that is *already* carrying a raw Windows
/// path (see [`string_carries_a_raw_path`]) has its control escapes read as
/// separators as well, because a control character cannot appear in a path and
/// the file did not parse as written anyway. Everything outside such a string —
/// and every escape in every string that needed no repair — is copied as it is.
///
/// The repair is decided per string and only at its closing delimiter, so each
/// basic string's text is held in `chars[start..]` until then rather than
/// emitted as it is read. Holding it is also what makes the rule checkable
/// rather than cumulative: one string's repair cannot reach into the next one.
fn recover_windows_paths(raw: &str) -> Option<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len() + 32);
    let mut span = TomlSpan::Outside;
    // Where the basic string being walked begins: the index just past its
    // opening delimiter. Only meaningful while `span` is `Basic`/`MultiBasic`.
    let mut start = 0;
    let mut rewrote = false;
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        match span {
            TomlSpan::Outside => {
                if c == '#' {
                    span = TomlSpan::Comment;
                } else if c == '\'' {
                    if chars[i + 1..].starts_with(&['\'', '\'']) {
                        out.push_str("'''");
                        i += 3;
                        span = TomlSpan::MultiLiteral;
                        continue;
                    }
                    span = TomlSpan::Literal;
                } else if c == '"' {
                    if chars[i + 1..].starts_with(&['"', '"']) {
                        out.push_str("\"\"\"");
                        i += 3;
                        start = i;
                        span = TomlSpan::MultiBasic;
                        continue;
                    }
                    span = TomlSpan::Basic;
                    start = i + 1;
                }
            }
            TomlSpan::Comment => {
                if c == '\n' {
                    span = TomlSpan::Outside;
                }
            }
            // Literal strings keep backslashes verbatim — nothing to fix, and
            // rewriting one would change its value.
            TomlSpan::Literal => {
                if c == '\'' || c == '\n' {
                    span = TomlSpan::Outside;
                }
            }
            TomlSpan::MultiLiteral => {
                if c == '\'' && chars[i + 1..].starts_with(&['\'', '\'']) {
                    out.push_str("'''");
                    i += 3;
                    span = TomlSpan::Outside;
                    continue;
                }
            }
            TomlSpan::Basic | TomlSpan::MultiBasic => {
                // The closing delimiter, and with it the end of the string this
                // call has been holding: one repair decision, made once.
                let delimiters = if span == TomlSpan::MultiBasic {
                    (c == '"' && chars[i + 1..].starts_with(&['"', '"'])).then_some(3)
                } else {
                    (c == '"').then_some(1)
                };
                if let Some(delimiters) = delimiters {
                    emit_basic_string(&mut out, &chars, start, i, &mut rewrote);
                    for _ in 0..delimiters {
                        out.push('"');
                    }
                    i += delimiters;
                    span = TomlSpan::Outside;
                    continue;
                }
                if c == '\n' && span == TomlSpan::Basic {
                    // Unterminated basic string; the strict error stands.
                    emit_basic_string(&mut out, &chars, start, i, &mut rewrote);
                    out.push(c);
                    span = TomlSpan::Outside;
                    i += 1;
                    continue;
                }
                // A backslash takes the character after it with it, whatever
                // that character is: that is what makes `\"` not close the
                // string, and finding the end of the string is the only thing
                // this walk needs to know TOML's escape syntax for. Whether the
                // bytes mean an escape or a separator is decided at the end.
                i += if c == '\\' && chars.get(i + 1).is_some() {
                    2
                } else {
                    1
                };
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    // A string still open at the end of the file is emitted the same way, so the
    // text handed back is never missing a span. It cannot parse either way, and
    // the caller reports the original error when it does not.
    if let TomlSpan::Basic | TomlSpan::MultiBasic = span {
        emit_basic_string(&mut out, &chars, start, chars.len(), &mut rewrote);
    }

    rewrote.then_some(out)
}

/// Absolute path of the config file.
///
/// Uses `$XDG_CONFIG_HOME` when set (Linux/Unix convention), otherwise the
/// user's home directory. `std::env::home_dir` is deprecated in favour of
/// reading `HOME` directly; both are shelled out with [`std::env::home_dir`]
/// avoided because it is no longer guaranteed on macOS.
///
/// `CONFIG_RELATIVE_PATH` is split into its components before being joined,
/// rather than handed to `Path::join` as one literal. `join` does not translate
/// the separator it is given, so on Windows the single literal came back out as
/// `…\chat-stasher/config.toml` — a spelling no Windows tool prints, in the one
/// message that tells the user which file to go and fix. Joining component by
/// component yields the path in the platform's own spelling, and it is the same
/// file either way: `/` is a separator to the Windows file APIs too, which is
/// exactly why the wrong spelling survived — it opened the right file while
/// naming it wrong.
pub fn config_path() -> PathBuf {
    let config_home = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(xdg) => PathBuf::from(xdg),
        None => home_dir().join(".config"),
    };
    Path::new(CONFIG_RELATIVE_PATH)
        .components()
        .fold(config_home, |path, part| path.join(part.as_os_str()))
}

/// Best-effort `$HOME` / user home directory.
pub fn home_dir() -> PathBuf {
    match home_from_env() {
        Some(home) => PathBuf::from(home),
        None => {
            // Never turn a missing identity into `.`: that would make every
            // default harness path point at the caller's working tree. The
            // per-process temp quarantine is deliberately not presented as a
            // real home and is normally absent, so probes remain unknown
            // instead of reading the repository.
            std::env::temp_dir().join(format!(
                "chat-stasher-home-unavailable-{}",
                std::process::id()
            ))
        }
    }
}

/// `$XDG_DATA_HOME/chat-stasher`, or `~/.local/share/chat-stasher`.
///
/// One definition for what had been three copies (the CLI's, `doctor`'s and the
/// host's). They must agree exactly: this directory holds the machine identity
/// file whose 128-bit value *is* this machine's archive partition, so a second
/// spelling of the path would silently create a second identity and split the
/// archive in two.
pub fn default_data_root() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("chat-stasher");
    }
    home_dir().join(".local").join("share").join("chat-stasher")
}

/// The current user's home directory from the environment, when one is
/// declared. `$HOME` first (Unix convention), `$USERPROFILE` second (Windows
/// convention); an empty value counts as unset. `None` when neither is set —
/// the caller decides whether that is fatal.
fn home_from_env() -> Option<String> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .map(|value| value.to_string_lossy().into_owned())
}

/// Why a `~` in a path could not be expanded.
///
/// This is deliberately a hard error rather than a best effort: the failure
/// being guarded against — writing a masterkey into a literal `~` directory in
/// the current working directory — is worse than refusing to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TildeError {
    /// `~` / `~/` seen but no home directory is available
    /// (`$HOME` and `$USERPROFILE` both unset or empty).
    MissingHome { input: String },
    /// `~somebody/...` — another user's home. Only the current user's `~` is
    /// supported, so this is rejected rather than silently treated as a
    /// relative path (which is exactly how `~` ends up as a literal directory).
    OtherUserTilde { input: String },
    /// A path that was about to reach the filesystem still contains a literal
    /// `~` component — i.e. a `~` that was never expanded. See
    /// [`assert_no_literal_tilde`].
    LiteralTildeRemains { path: String },
}

impl std::fmt::Display for TildeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingHome { input } => write!(
                f,
                "`{input}` starts with `~` but neither $HOME nor $USERPROFILE is set, so it cannot be expanded to a home directory"
            ),
            Self::OtherUserTilde { input } => write!(
                f,
                "`{input}` is `~username` form; this tool only supports the current user's `~` (not another user's home); use an absolute path"
            ),
            Self::LiteralTildeRemains { path } => write!(
                f,
                "`{path}` still contains a literal `~` component — almost certainly a tilde that was never expanded; start with `~/` or use an absolute path"
            ),
        }
    }
}

impl std::error::Error for TildeError {}

/// Expand a leading `~` / `~/` to the current user's home directory.
///
/// This is the single place a config (or CLI) path's `~` is resolved. Rules:
///
/// - `~` and `~/...` resolve to the home directory.
/// - Windows: `~\...` is accepted as well (the natural spelling there), and
///   the remainder is joined with the platform separator, so
///   `~/AppData/Roaming/...` works too. Note that backslashes in the *config
///   file* have no meaning here — TOML escaping is handled by the parser; by
///   the time a string reaches this function it is the literal path text.
/// - `~somebody` (another user's home) is **rejected** (`OtherUserTilde`),
///   never silently treated as a relative path, because that is precisely how
///   a literal `~` directory gets created in the current working directory.
/// - When no home is available the function **errors** (`MissingHome`) rather
///   than return a literal `~`: a `~` that reaches the filesystem is the bug
///   this whole module exists to prevent. Every caller treats that error as
///   fatal, including config load: a configured path that cannot be resolved
///   makes the config unusable rather than quietly falling back to a different
///   path than the one written down.
/// - A `~` that is *not* the first character (e.g. `stash/~/x`) is left alone
///   here; [`assert_no_literal_tilde`] is the check that rejects those.
pub fn expand_tilde(s: &str) -> Result<PathBuf, TildeError> {
    expand_tilde_with_home(s, home_from_env().as_deref())
}

/// [`expand_tilde`] with the home directory supplied explicitly, so the
/// `$HOME`-missing branch is testable without mutating process env vars.
fn expand_tilde_with_home(s: &str, home: Option<&str>) -> Result<PathBuf, TildeError> {
    if s == "~" {
        return home
            .map(PathBuf::from)
            .ok_or_else(|| TildeError::MissingHome {
                input: s.to_string(),
            });
    }
    if let Some(rest) = s.strip_prefix('~') {
        let rest = match rest.strip_prefix('/') {
            Some(rest) => rest,
            None => match rest.strip_prefix('\\') {
                Some(rest) => rest,
                None => {
                    return Err(TildeError::OtherUserTilde {
                        input: s.to_string(),
                    });
                }
            },
        };
        let home = home.ok_or_else(|| TildeError::MissingHome {
            input: s.to_string(),
        })?;
        return Ok(PathBuf::from(home).join(rest));
    }
    Ok(PathBuf::from(s))
}

/// Reject a path that still contains a literal `~` component.
///
/// [`expand_tilde`] only expands a *leading* `~`; a `~` in the middle of a
/// path (e.g. `stash/~/x`) or a `~alice` component in a CLI override would
/// otherwise reach the filesystem as a directory literally named `~`. A `~`
/// component almost always means the tilde was written but never expanded —
/// the exact failure that once wrote a masterkey into a literal `~` directory
/// in the current working directory.
pub fn assert_no_literal_tilde(p: &Path) -> Result<(), TildeError> {
    for component in p.components() {
        let name = component.as_os_str().to_string_lossy();
        if name.starts_with('~') {
            return Err(TildeError::LiteralTildeRemains {
                path: p.display().to_string(),
            });
        }
    }
    Ok(())
}

/// Expand a leading `~` and then reject any residual literal `~` component.
///
/// The combined guarantee: the returned path contains no `~` component at all,
/// so it is safe to hand to the filesystem. Config load and the repo/key
/// resolution boundary both use this.
pub fn expand_and_verify(value: &str) -> Result<PathBuf, TildeError> {
    let path = expand_tilde(value)?;
    assert_no_literal_tilde(&path)?;
    Ok(path)
}

/// Expand an `Option<String>` path field in place via [`expand_and_verify`].
/// On failure, clear the field (`None`) and record the reason — a literal `~`
/// must never survive into a path the tool then hands to the filesystem. The
/// recorded reason is what makes [`Config::load`] fail, so the cleared field is
/// never part of a config a caller gets to act on.
fn expand_opt_field(label: &str, value: &mut Option<String>, problems: &mut Vec<String>) {
    let Some(raw) = value.as_deref() else { return };
    match expand_and_verify(raw) {
        Ok(path) => *value = Some(path.to_string_lossy().into_owned()),
        Err(e) => {
            problems.push(format!("{label}: {e}"));
            *value = None;
        }
    }
}

/// The template written by `init` — comments explain each knob.
pub const DEFAULT_CONFIG_TEMPLATE: &str = r#"# chat-stasher configuration
#
# Every value is optional. Omitted values fall back to the per-machine
# standard locations for each harness.
#
# Path values: a leading `~/` expands to your home directory (`~` alone is the
# home directory too). Windows: `~\` is accepted, and `/`-separated relative
# tails like `~/AppData/Roaming/...` work as well. `~username` (another user's
# home) is not supported and is rejected. If a path here cannot be resolved (no
# home available, or `~username`), the commands that read this file refuse to run
# and say which option is at fault; they never substitute a default for it — a
# `~` directory is never created, and a path is never silently replaced.
#
# A file that exists must be readable and valid: a typo stops every command that
# reads it, with the file, the line and the reason. Delete or move this file
# aside instead if you want the built-in defaults — an absent config file is the
# normal first-run state.

# Where `push` will archive snapshots once that step lands.
# Default: unset (a local sibling directory of this config file).
# archive_root = "~/stash/chat-stasher"

# Local rustic repository used by `push` / `read`.
# Default: $XDG_DATA_HOME/chat-stasher/repo (or ~/.local/share/chat-stasher/repo).
# rustic_repo = "~/stash/chat-stasher/repo"

# File holding the persisted masterkey (created on repo init, needed on open).
# Default: $XDG_DATA_HOME/chat-stasher/masterkey.json.
# rustic_key_file = "~/stash/chat-stasher/masterkey.json"

# Concurrency handed to rustic. Default 4; hard ceiling 10.
# Measured (D2): raising this does not buy speed (11.32 s at 10 vs 10.00 s at 1)
# but does open more ssh ControlMasters that must later be reaped.
# rustic_connections = 4

# Where rustic keeps this machine's local metadata cache.
#
# rustic caches snapshot / index / *tree* packs — metadata only, never the
# data packs with your conversations — under a per-machine directory
# (`dirs::cache_dir()/rustic`; ~/Library/Caches/rustic on macOS,
# ~/.cache/rustic on Linux, %LOCALAPPDATA%\rustic on Windows). The cache is
# purely a speed-up for re-opening the repository; it holds no archive content.
#
# Default: follow rustic's own per-platform location. Set this to move the
# cache somewhere you can see (and, if you ever need to, delete) it.
# rustic_cache_dir = "~/Library/Caches/rustic"
#
# Completely disable the local metadata cache (rustic `no_cache`). Default
# false. Because the cache holds metadata only — never the data packs —
# disabling it loses no archive content; every open just re-reads the
# metadata instead of keeping it between runs. `doctor` reports how much the
# cache currently occupies, so you can see what this switch is saving.
# rustic_no_cache = false

# How often an unattended run should archive, in seconds. Default 3600 (hourly).
# The scheduler template reads this value; it is not installed automatically.
# backup_interval_secs = 3600

# The wall-time budget one run-once pass should fit inside, in seconds.
# Default: the interval above — a pass is expected to finish well inside the
# cadence it is scheduled at; the 2026-11-05 incident was rounds of 44–98
# minutes against an hourly cadence with nothing anywhere saying that was
# over budget. The pass records the budget in run-state.json beside its own
# duration (`status` shows both, plus whether the round ran over), and a
# pass more than 50% over the budget writes a WARN to the scheduler's error
# log naming the duration, the budget and the slowest phase. Zero is
# refused: that would be a budget every round is over.
# run_budget_secs = 3600

# Skip the run when nothing changed since the last one. Default true.
# A no-change push still writes a snapshot, which is not free.
# push_only_if_changed = true

# Nightly full re-read of every opencode session (ISSUE-008). One pass a
# day, inside these local hours, skips the incremental gate and re-reads
# every opencode session, catching the one change shape nothing cheaper can
# see: a rewrite that moved no timestamp. Default window: 0 (midnight)
# through 5, i.e. [0, 5). The window may wrap midnight; setting the same
# hour for both turns it off.
# opencode_full_sweep_start_hour = 0
# opencode_full_sweep_end_hour = 5

# Explicitly pin this machine's archive partition name.
# Existing installs set this to keep the partition they are already writing to;
# new installs leave it empty and a random identity is generated automatically.
#
# Semantics: the archive partition is no longer derived from the hostname
# (two machines with the same default hostname used to merge into one
# partition). A fresh install generates a random 128-bit identity and uses it
# as the partition; you never need to write this line. An *existing* install
# that wants to keep the partition it has been writing to must set this to that
# partition name — this is the one line that protects an archive built before
# the change. Leaving it empty is correct for new installs.
# machine = "..."

# Override the Claude Code session root.
# Default: ~/.claude/projects
# claude_projects_dir = "~/.claude/projects"

# Override the Codex session root.
# Default: ~/.codex/sessions
# codex_sessions_dir = "~/.codex/sessions"

# ----------------------------------------------------------------- cache
# This machine's *body* cache (ADR-034). Separate from `rustic_cache_dir`
# above, which is rustic's own metadata cache: this one holds the conversation
# bodies themselves, the bytes that otherwise come down the wire again on every
# read (a 107 MB session measured 22.6 s warm on a remote destination).
#
# What it stores is the destination's own ciphertext, byte for byte, under a
# content address. Nothing is decrypted to store it, no second key is
# introduced, no plaintext is written, and nothing here is ever read back
# without being re-hashed first — a damaged entry is discarded and re-fetched,
# so the cache can only ever cost speed. Deleting the directory is always safe:
# `chat-stasher cache clear` does exactly that, and `doctor` reports how much it
# currently occupies.
#
# One quota per machine, shared by every destination: there is no per-destination
# allowance to divide up. The quota counts entry files and temporary
# files being written, not filesystem overhead, and after a store
# least-recently-used entries are evicted as needed to bring those
# counted bytes within quota: a temporary file is left alone until it
# is stale, and a cache nothing can be evicted from (a read-only
# mount) stays over quota, which `doctor` reports. A session larger
# than a tenth of the quota is read through without being stored, so
# one oversized conversation cannot sweep the cache.
#
# Bulk work — `verify`, `export`, `dest-init`, `push`, `read --all-machines` —
# never enters the cache, in either direction. `verify` in particular reads to
# prove the *destination* is intact, and a cache answering for it would move the
# verdict onto the wrong disk.
#
# [cache]
# How much disk the cache may occupy. Write plain bytes or a unit: "50GB" is
# 50 x 10^9, "50GiB" is 50 x 2^30. 0 turns the cache off entirely (reads then
# go to the destination every time). Default: 2 GiB.
# max_bytes = "10GiB"
#
# Where the entries live. Default: this platform's cache directory
# (~/Library/Caches/chat-stasher/body on macOS; $XDG_CACHE_HOME/chat-stasher/body
# or ~/.cache/chat-stasher/body on Linux; %LOCALAPPDATA%\chat-stasher\body on
# Windows), chosen so that no sync or backup tool treats it as data worth
# carrying.
# dir = "~/Library/Caches/chat-stasher/body"

# ----------------------------------------------------------------- reclaim
# The stage reclaim's two knobs (ADR-060). Neither one stops anything:
# a stage over the cap is a red alarm on `status`, `doctor` and the menu bar
# and nothing else, and a degraded destination keeps receiving pushes exactly
# as before — degradation only decides who the weekly reclaim asks for proof,
# and it heals automatically with the next successful push.
#
# [reclaim]
# A destination whose last successful push is older than this many days is
# degraded: not asked for proof by the weekly stage clean-up, listed with a
# two-road alarm on every run (repair the push, or remove the destination
# from the config if it is no longer needed). Default 7 (the weekly cadence).
# Per destination, `[destinations.<name>] degrade_after_days` overrides this
# value — use it for a hand-pushed destination with its own rhythm (an
# external disk pushed about once a month declares something like 35).
# degrade_after_days = 7
#
# The stage's shard-body bytes (the sessions/ tree only; meta is excluded)
# are compared against this and the answer is an alarm only — collection and
# the weekly clean-up run exactly as before either way. Same dual spelling as
# the cache quota: "10GB" is 10 x 10^9, "10GiB" is 10 x 2^30. Default 10 GiB.
# stage_cap_bytes = "10GiB"

# ------------------------------------------------------------------- stage
# The stage: the plain local copy a run collects into before it pushes, and how
# long it is kept (ADR-067). An unknown key or value here stops reclaiming and
# is reported as an error; the backup still runs.
#
# [stage]
# Where the stage is. `--stage` on a command wins over this, and this wins over
# `[native_host] stage`.
# path = "~/stash/chat-stasher/stage"
#
# "auto": after a backup run, delete staged session bodies once every healthy
# destination proves it holds the same bytes. "off": keep them. No line: not
# answered; an installed weekly reclaim job for this stage keeps working, and
# otherwise nothing is deleted.
# reclaim = "auto"
#
# Days between two automatic reclaims, 1 to 90. Without this line: every day,
# the first time seven days after `auto` is switched on.
# reclaim_every_days = 1
#
# Stage size alarm only: never a stop and never a forced delete. Wins over
# `[reclaim] stage_cap_bytes`. Default 10 GiB.
# warn_over = "10GiB"

# ---------------------------------------------------------------- sources
# Which tools' sessions chat-stasher collects, keyed by registry harness id.
# Run `chat-stasher setup` (or `chat-stasher sources`) to choose; it writes this
# table for you and keeps everything else in this file as you wrote it.
#
#   "on"       collect this tool's sessions
#   "off"      do not collect them (nothing already archived or staged is deleted)
#   no line    not decided yet: reported as pending and NOT collected
#
# A path you state in [harness_roots] below counts as "on" for that tool unless
# you write "off" here: an explicit "off" always wins.
#
# [sources]
# claude-code = "on"
# codex = "off"

# ---------------------------------------------------------------- harness_roots
# Tell the tool where a harness actually keeps its sessions, keyed by the
# registry harness id. Use this when your install is not where the shipped path
# registry looks — or when the registry has no verified path for your platform
# at all (it then refuses to guess, and reports "unknown" rather than 0).
#
# A path you write here is a statement, not a guess: it is probed even when the
# registry cell for your platform is missing or marked unascertained. If the
# path does not exist, the count stays "unknown" — it never becomes 0.
#
# Single-file (SQLite) harnesses want the file itself; directory harnesses want
# the directory.
#
# Windows paths: `\` is TOML's escape character inside "double quotes", so
# prefer single quotes — 'C:\Users\me\AppData\Roaming\Cursor\User\globalStorage\state.vscdb'
# (or double every backslash). A path pasted verbatim into double quotes is
# still read, with a warning, rather than dropping your whole config.
# A leading `~/` (or `~\`) works here too and expands to your home directory.
#
# [harness_roots]
# cursor = "~/.config/Cursor/User/globalStorage/state.vscdb"
# grok = "~/.grok/sessions/session_search.sqlite"
# opencode = "~/.local/share/opencode/opencode.db"

# ---------------------------------------------------------------- harness_extra_roots
# A second (third, ...) home of a tool, scanned IN ADDITION to the normal one:
# for example another CODEX_HOME that some other program runs Codex with. Each
# entry is the home directory itself, so a Codex entry brings its sessions/ and
# archived_sessions/. A listed home that is missing or unreadable makes that
# tool's count "unknown", never 0. The tool still has to be "on" in [sources].
#
# [harness_extra_roots]
# codex = ["~/path/to/another-codex-home"]

# ---------------------------------------------------------------- destinations
# Named destinations. Declare as many as you keep copies in. Each one is a
# *full copy*, not a shard: `dest-init` gives a new destination the union of
# your local sources and what your existing destinations already hold.
#
# Each destination also has its **own** key file, and a second machine reads it
# with that file alone — never with `rustic_key_file`, which opens only the local
# archive. Back up every key file, and treat `key_file` below as the path a
# restored copy has to be put back at.
#
# Once this table is non-empty, commands that reach a repository require
# `--destination <name>` (or an explicit `--repo`). Retrieval commands (`search`,
# `export`, `overview`) have no default destination: naming the copy is their
# rule. The `ui` dashboard is the one place that reads a default — it opens the
# only destination declared, or the one `[native_host] destination` names when
# several are.
#
# [destinations.laptop]
# repo = "~/stash/chat-stasher/repo"
# key_file = "~/stash/chat-stasher/masterkey.json"
#
# [destinations.storagebox]
# repo = "opendal:sftp"
# key_file = "~/stash/chat-stasher/masterkey-storagebox.json"
# connections = 4
# Per-destination cache knobs. Same semantics as `rustic_cache_dir` /
# `rustic_no_cache` above, scoped to this destination's repository.
# cache_dir = "~/Library/Caches/rustic-storagebox"
# no_cache = false
# [destinations.storagebox.options]
# endpoint = "ssh://example:23"

# ---------------------------------------------------------------- pull
# API-pull producers the scheduled pass reads before it collects. Declaring
# one is how the hourly job archives a cloud service whose authoritative
# record is only reachable through its API, without a separate command.
#
# [pull.letta] lets the scheduled Letta pass read the API key from the
# environment (`LETTA_API_KEY`; see docs/pull.md). Requests are serial and
# paced (~1 per second by default, tune with pace_ms), pages stay in the
# 100–200 row band the provider serves, and 429/503 answers honor Retry-After.
# Local archiving still runs when the pull cannot finish reading; the pass
# then exits 3 ("did not finish reading") and keeps the unread remainder
# pending in the producer's state, never reported as "no messages".
#
# The account id is a stable label you choose for the account, independent of
# the API key; the inbox is where the producer's @3 bundles are published.
# Keep both stable across runs: the producer's durable state derives its
# identity from the account id, and receipts in the inbox stay pending until
# every destination proves it holds them.
#
# [pull.letta]
# account_id = "my-letta-account"
# inbox = "~/stash/chat-stasher/letta-inbox"
# pace_ms = 1000
# budget_seconds = 600
# page_size = 100

# ---------------------------------------------------------------- mirror
# This machine's local mirror (ADR-062): one declared destination, copied
# file by file, byte for byte, into the data directory's mirror/<name>.
# What it holds is ciphertext written with the destination's own existing
# key — copying the repo also copies its `keys/` directory, which is the
# same encrypted master key, not a new key and not new plaintext; syncing
# is "download what the mirror lacks and hash it against its own name",
# so the copy never decrypts anything either.
#
# Default off. With it on, the hourly pass copies after its push inside
# the round's leftover budget, and `chat-stasher mirror sync` runs the
# same copy on demand. A first fill of a large repository spans several
# rounds and `status` shows its progress; an interrupted round resumes on
# the next one, none of which is a failure. Turning it back off stops the
# copying and never deletes anything.
#
# [mirror]
# enabled = true
# mirror_of = "storagebox"
# Free-disk floor for the mirror's volume, in GiB. Default:
# max(10, min(5% of the volume's capacity, 20)). Below it the copy
# pauses rather than writing toward a full disk.
# min_free_gib = 10
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::path::Path;
    use std::sync::Mutex;

    /// Serialises tests that mutate process env vars — cargo runs tests in
    /// parallel threads and `set_var` is process-global. (Same pattern as the
    /// scanner tests.)
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn load_resolves_backend_option_environment_references() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        const SECRET: &str = "CHAT_STASHER_TEST_OPTION_SECRET";
        let old_home = std::env::var_os("HOME");
        let old_xdg = std::env::var_os("XDG_CONFIG_HOME");
        let old_userprofile = std::env::var_os("USERPROFILE");
        let old_secret = std::env::var_os(SECRET);
        let home = tempfile::TempDir::new().unwrap();
        let xdg = tempfile::TempDir::new().unwrap();
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_CONFIG_HOME", xdg.path());
        std::env::remove_var("USERPROFILE");
        std::env::set_var(SECRET, "test-only-secret-value");
        let config_dir = xdg.path().join("chat-stasher");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("config.toml"),
            "[destinations.d1.options]\nsecret = \"env:CHAT_STASHER_TEST_OPTION_SECRET\"\n",
        )
        .unwrap();

        // `Config::load` refuses a file it cannot act on, and this one is
        // loadable: the reference resolves, and no path in it needs expanding.
        let cfg =
            Config::load().expect("a config whose only option is a set env reference must load");
        let resolved = cfg.destinations["d1"].options.get("secret");
        assert!(resolved.is_some_and(|value| value == "test-only-secret-value"));

        for (name, value) in [
            ("HOME", old_home),
            ("XDG_CONFIG_HOME", old_xdg),
            ("USERPROFILE", old_userprofile),
            (SECRET, old_secret),
        ] {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }

    /// The persistent credential references resolve without a process
    /// environment, and one that cannot be resolved refuses the config naming
    /// the option — while `env:NAME` keeps its documented lenient behaviour.
    #[test]
    fn credential_references_resolve_and_a_missing_one_refuses_the_config() {
        let dir = tempfile::TempDir::new().unwrap();
        let secret_file = dir.path().join("secret");
        std::fs::write(&secret_file, "from-file\n").unwrap();

        let good = format!(
            "[destinations.d1.options]\naccess_key_id = \"file:{}\"\nsecret_access_key = \"literal\"\n",
            secret_file.display()
        );
        let cfg = Config::from_text(&good).expect("a resolvable file reference must load");
        assert_eq!(
            cfg.destinations["d1"].options["access_key_id"], "from-file",
            "the trailing newline must be trimmed"
        );

        let missing = "[destinations.d1.options]\naccess_key_id = \"file:/no/such/credential\"\n";
        let err = Config::from_text(missing)
            .expect_err("a credential file that cannot be read must refuse the config");
        let text = format!("{err:#}");
        assert!(
            text.contains("destinations.d1.options.access_key_id"),
            "the error must name the option: {text}"
        );
        assert!(
            text.contains("could not be read"),
            "the error must name the missing credential: {text}"
        );
        // The refusal carries its own type, so a `--json` caller classifies it
        // with a downcast instead of matching the prose. Its message is
        // `unusable_config`'s own rendering — the same first line and the same
        // hint, checked with a synthetic reason so the assertion does not
        // depend on platform io error wording.
        assert!(
            err.downcast_ref::<CredentialRefused>().is_some(),
            "a credential refusal must downcast to its own type"
        );
        let rendered = CredentialRefused::new(
            &std::path::PathBuf::from("/no/such/config"),
            "synthetic reason".to_string(),
        )
        .to_string();
        assert!(
            rendered.starts_with(
                "config file /no/such/config exists but cannot be used: synthetic reason\nhint: fix that file"
            ),
            "the typed refusal must render exactly like any other unusable config: {rendered}"
        );
        let unresolvable = "[destinations.d1]\nrepo = \"~alice/repo\"\n";
        let err = Config::from_text(unresolvable)
            .expect_err("a path the tool cannot resolve must refuse the config");
        let text = format!("{err:#}");
        assert!(
            text.contains("destinations.d1.repo"),
            "the error must name the option: {text}"
        );
        assert!(
            err.downcast_ref::<CredentialRefused>().is_none(),
            "only the fail-closed credential refusal is typed; every other unusable config is not: {text}"
        );

        let lenient =
            "[destinations.d1.options]\naccess_key_id = \"env:CHAT_STASHER_TEST_UNSET_XYZ\"\n";
        let cfg = Config::from_text(lenient)
            .expect("an unset `env:` reference is omitted, not fatal (install.md §4.5)");
        assert!(!cfg.destinations["d1"].options.contains_key("access_key_id"));
    }

    /// W964: the declared pull producer's credential goes through the same
    /// shared resolver, fail-closed with the key named — the timer-reachable
    /// form the `[pull.letta]` section is built around.
    #[test]
    fn pull_letta_api_key_resolves_and_refuses_named() {
        let dir = tempfile::TempDir::new().unwrap();
        let secret_file = dir.path().join("letta-key");
        std::fs::write(&secret_file, "synthetic-letta-secret\n").unwrap();

        let declared = format!(
            "[pull.letta]\naccount_id = \"synthetic-account\"\ninbox = \
             \"/tmp/w964-synthetic-inbox\"\napi_key = \"file:{}\"\n",
            secret_file.display()
        );
        let cfg = Config::from_text(&declared).expect("a resolvable producer key must load");
        assert_eq!(
            cfg.pull
                .as_ref()
                .unwrap()
                .letta
                .as_ref()
                .unwrap()
                .api_key
                .as_deref(),
            Some("synthetic-letta-secret"),
            "the reference must resolve to the file's secret, newline trimmed"
        );
        assert!(
            cfg.pull
                .as_ref()
                .unwrap()
                .letta
                .as_ref()
                .unwrap()
                .api_key
                .as_deref()
                .is_some_and(|key| key != "synthetic-letta-secret\n"),
            "the resolved credential is the trimmed secret, never labeled by form"
        );

        let missing = format!(
            "[pull.letta]\naccount_id = \"synthetic-account\"\ninbox = \
             \"/tmp/w964-synthetic-inbox\"\napi_key = \"file:/no/such/producer-key\"\n"
        );
        let err = Config::from_text(&missing)
            .expect_err("an unreadable producer credential reference must refuse the config");
        let text = format!("{err:#}");
        assert!(
            text.contains("pull.letta.api_key"),
            "the refusal must name the producer key: {text}"
        );
        assert!(
            err.downcast_ref::<CredentialRefused>().is_some(),
            "the producer credential refusal keeps the typed classification"
        );

        let literal = "[pull.letta]\naccount_id = \"synthetic-account\"\ninbox = \
             \"/tmp/w964-synthetic-inbox\"\napi_key = \"synthetic-literal\"\n";
        let cfg = Config::from_text(literal).expect("a literal credential must pass through");
        assert_eq!(
            cfg.pull
                .as_ref()
                .unwrap()
                .letta
                .as_ref()
                .unwrap()
                .api_key
                .as_deref(),
            Some("synthetic-literal"),
            "a literal is a valid declaration, left as written"
        );
    }
    #[test]
    fn backend_option_environment_references_resolve_and_missing_values_are_omitted() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        const PRESENT: &str = "CHAT_STASHER_TEST_OPTION_SECRET";
        const MISSING: &str = "CHAT_STASHER_TEST_OPTION_MISSING";
        let old_present = std::env::var_os(PRESENT);
        let old_missing = std::env::var_os(MISSING);
        std::env::set_var(PRESENT, "test-only-secret-value");
        std::env::remove_var(MISSING);

        let mut cfg: Config = toml::from_str(
            "[destinations.d1.options]\nsecret = \"env:CHAT_STASHER_TEST_OPTION_SECRET\"\nmissing = \"env:CHAT_STASHER_TEST_OPTION_MISSING\"\n",
        )
        .unwrap();
        let mut problems = Vec::new();
        resolve_option_env_refs(&mut cfg, &mut problems);

        let options = &cfg.destinations["d1"].options;
        assert!(options
            .get("secret")
            .is_some_and(|value| value == "test-only-secret-value"));
        assert!(!options.contains_key("missing"));
        assert_eq!(problems.len(), 1);
        assert!(!problems[0].contains("test-only-secret-value"));

        match old_present {
            Some(value) => std::env::set_var(PRESENT, value),
            None => std::env::remove_var(PRESENT),
        }
        match old_missing {
            Some(value) => std::env::set_var(MISSING, value),
            None => std::env::remove_var(MISSING),
        }
    }

    /// Every arm of the classifier is reachable without planting an environment
    /// variable, including the one this platform cannot portably plant (a value
    /// that is not valid Unicode). "Set but empty", "set to non-Unicode bytes",
    /// and "not set" stay three states with three repairs, and none of the
    /// messages may quote the value.
    #[test]
    fn env_reference_failures_keep_their_distinct_causes() {
        const MARKER: &str = "marker-that-must-not-be-quoted";
        let label = "destinations.d1.options.secret";
        let name = "CHAT_STASHER_TEST_OPTION_SECRET";
        let ask = |lookup: Result<String, std::env::VarError>| {
            classify_env_reference(label, name, lookup)
        };

        assert!(matches!(
            ask(Ok("resolved".to_string())),
            EnvReference::Resolved(ref value) if value == "resolved"
        ));

        let cases = [
            (Ok(String::new()), "is set but empty"),
            (
                Err(std::env::VarError::NotUnicode(std::ffi::OsString::from(
                    MARKER,
                ))),
                "not valid Unicode",
            ),
            (
                Err(std::env::VarError::NotPresent),
                "is not set in this process",
            ),
        ];
        let mut reasons = Vec::new();
        for (lookup, expected) in cases {
            match ask(lookup) {
                EnvReference::Resolved(_) => panic!("a failure was read as a value"),
                EnvReference::Unusable(reason) => reasons.push((reason, expected)),
            }
        }
        for (reason, expected) in &reasons {
            assert!(reason.contains(expected), "unexpected reason: {reason}");
            assert!(reason.contains(label), "reason lost the option label");
            assert!(reason.contains(name), "reason lost the variable name");
            assert!(!reason.contains(MARKER), "reason quoted the value");
        }
        // Three failures, three messages: a distinction that collapses into one
        // string is not a distinction the operator can act on.
        let distinct: std::collections::BTreeSet<&String> =
            reasons.iter().map(|(reason, _)| reason).collect();
        assert_eq!(distinct.len(), 3);
    }

    /// What counts as a variable name, on both sides of every boundary.
    ///
    /// This predicate is shared by the loader that resolves `env:NAME` and by
    /// the wizard that writes one, so a wrong answer here is either a config
    /// that loads a reference the tool cannot use, or a reference the tool
    /// writes and its own loader drops.
    #[test]
    fn an_env_reference_name_is_a_shell_variable_name() {
        for good in ["A", "_", "_X9", "CHAT_STASHER_R2_ACCESS_KEY_ID", "A1_B2"] {
            assert!(is_env_reference_name(good), "`{good}` is a variable name");
        }
        // A leading digit is the case a `match` on `(index, ch)` could not
        // express, because the arm for the remaining characters matched a first
        // character too: the rule was stated in prose and never enforced.
        // `env:1FOO` names a variable no shell can export, so it is refused now.
        for bad in [
            "",
            "1FOO",
            "9",
            "lowercase",
            "Mixed_Case",
            "HAS-DASH",
            "HAS.DOT",
            "HAS SLASH/",
            "UNICODE_É",
        ] {
            assert!(
                !is_env_reference_name(bad),
                "`{bad}` is not a variable name"
            );
        }
        // An access key id is the shape this cannot catch, written down here so
        // the wizard's second guard (the `AKIA`/`ASIA` prefix rule) has a
        // reason to exist that a reader can check.
        assert!(is_env_reference_name("AKIAIOSFODNN7EXAMPLE"));
    }

    /// What counts as a destination name. Narrower than TOML on purpose: a
    /// dotted name would be appended as a *nested* table and would stop the
    /// whole `destinations` map deserializing.
    #[test]
    fn a_destination_name_is_a_bare_toml_key() {
        for good in ["laptop", "storagebox", "r2", "my-dest", "_x", "1box", "A1"] {
            assert!(is_bare_toml_key(good), "`{good}` is a bare TOML key");
        }
        for bad in ["", "my.dest", "my dest", "my/dest", "naïve", "a\"b"] {
            assert!(!is_bare_toml_key(bad), "`{bad}` is not a bare TOML key");
        }
    }

    /// The block the wizard writes, read back by the tool that has to use it.
    ///
    /// The property under test is not "the text looks right" but "the config
    /// that was written is the config the loader produces" — including the
    /// `env:NAME` reference staying a reference at the file level while the
    /// loader resolves it in memory.
    #[test]
    fn a_destination_block_round_trips_with_its_credential_references() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::TempDir::new().unwrap();
        let config_home = home.path().join("config");
        let old_home = std::env::var_os("HOME");
        let old_xdg = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_CONFIG_HOME", &config_home);

        let mut options = BTreeMap::new();
        options.insert("bucket".to_string(), "a-bucket".to_string());
        options.insert(
            "endpoint".to_string(),
            "https://example.invalid".to_string(),
        );
        options.insert("access_key_id".to_string(), "env:VAR_A".to_string());
        options.insert("secret_access_key".to_string(), "env:VAR_B".to_string());

        let _ = Config::set_destination("box", "opendal:s3", &options).unwrap();
        // The file on disk carries the *reference*, not a resolved value: this
        // is what "no secret in the config" means at the byte level.
        let text = std::fs::read_to_string(config_path()).unwrap();
        assert!(text.contains("env:VAR_A"), "{text}");
        assert!(text.contains("env:VAR_B"), "{text}");
        assert!(text.contains("[destinations.box]"), "{text}");
        assert!(text.contains("repo = \"opendal:s3\""), "{text}");

        // And the tool reads its own block back with every value intact.
        let loaded = Config::load().unwrap();
        let entry = loaded.destinations.get("box").expect("the block loads");
        assert_eq!(entry.repo.as_deref(), Some("opendal:s3"));
        assert_eq!(
            entry.options.get("bucket").map(String::as_str),
            Some("a-bucket")
        );
        // Neither variable is set, so the reference is *omitted* rather than
        // substituted — a credential error rather than a silently empty value.
        assert!(!entry.options.contains_key("access_key_id"));
        assert!(!entry.options.contains_key("secret_access_key"));

        // A second call is a no-op that says so: a destination already declared
        // is the user's, and a wizard re-run must not rewrite it.
        assert_eq!(
            Config::set_destination("box", "opendal:sftp", &BTreeMap::new()).unwrap(),
            DestinationWrite::AlreadyDeclared
        );
        assert_eq!(
            std::fs::read_to_string(config_path()).unwrap(),
            text,
            "an already-declared destination must leave the file byte-for-byte as it was"
        );

        // A name that would be appended as a nested table is refused, so the
        // file cannot be broken by a name typed at a prompt.
        let dotted = Config::set_destination("a.b", "opendal:s3", &BTreeMap::new());
        assert!(dotted.is_err());
        assert_eq!(std::fs::read_to_string(config_path()).unwrap(), text);

        match old_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match old_xdg {
            Some(value) => std::env::set_var("XDG_CONFIG_HOME", value),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
    }

    /// The exact shape that made `doctor_consistency_test` red on
    /// `windows-latest`: a Windows path pasted verbatim into a basic string.
    #[test]
    fn windows_path_in_basic_string_is_recovered() {
        let raw = "[harness_roots]\ncursor = \"C:\\Users\\me\\AppData\\Roaming\\Cursor\\User\\globalStorage\\state.vscdb\"\n";
        assert!(
            toml::from_str::<Config>(raw).is_err(),
            "precondition: this config must fail strict parsing, or the recovery path would not run"
        );
        let fixed = recover_windows_paths(raw).expect("should detect unescaped backslashes");
        let cfg: Config = toml::from_str(&fixed).expect("should parse after escaping backslashes");
        assert_eq!(
            cfg.explicit_harness_root("cursor"),
            Some("C:\\Users\\me\\AppData\\Roaming\\Cursor\\User\\globalStorage\\state.vscdb"),
            "recovered path must be the literal path the user wrote"
        );
    }

    /// Recovery must not touch a file that parses: escapes TOML defines keep
    /// their meaning, and a literal `'...'` string is copied byte for byte.
    #[test]
    fn defined_escapes_and_literal_strings_are_left_alone() {
        let raw = "a = \"line\\nbreak\\tand \\u0041\"\nb = 'C:\\Users\\me'\n# comment C:\\x\n";
        assert!(
            recover_windows_paths(raw).is_none(),
            "must return None when there is nothing to fix so the caller reports the original error"
        );
    }

    /// A config that is broken for some *other* reason must not be silently
    /// "recovered" into something that parses — the original error stands.
    #[test]
    fn unrelated_syntax_error_is_not_recovered() {
        let raw = "[harness_roots\ncursor = \"C:\\Users\\me\"\n";
        let recovered = recover_windows_paths(raw)
            .map(|fixed| toml::from_str::<Config>(&fixed).is_ok())
            .unwrap_or(false);
        assert!(
            !recovered,
            "unclosed bracket must not be rescued by this recovery path"
        );
    }

    /// Recovery is a spelling fix, never a permission slip: a path that does not
    /// exist is still just a path — nothing here invents a count or a store.
    #[test]
    fn recovery_only_changes_spelling_not_meaning() {
        let raw = "[harness_roots]\ngrok = \"C:\\missing\\store.sqlite\"\n";
        let fixed = recover_windows_paths(raw).unwrap();
        let cfg: Config = toml::from_str(&fixed).unwrap();
        assert_eq!(
            cfg.explicit_harness_root("grok"),
            Some("C:\\missing\\store.sqlite")
        );
        assert!(!Path::new(cfg.explicit_harness_root("grok").unwrap()).exists());
    }

    /// A repaired path keeps **every** separator a separator, including the ones
    /// that collide with a TOML control escape.
    ///
    /// This is the shape that shipped broken, verbatim from `w120_body_cache_test`
    /// on `windows-latest`: the cache root is `<tmp>\.tmpXXXXXX\body-cache`, every
    /// separator but the last is a backslash TOML does not define (so the file is
    /// repaired), and `\b` is one it does. Left alone, the last separator became a
    /// backspace, the repaired text parsed, and the body cache was handed a path
    /// Windows refuses (`os error 123`) and reported itself unavailable with an
    /// error nobody can act on. A path separator is one backslash; a control
    /// character is never a path.
    #[test]
    fn a_repaired_path_keeps_every_separator() {
        let raw = "[cache]\ndir = \"C:\\Users\\me\\AppData\\Local\\Temp\\.tmpC2DdfN\\body-cache\"\nmax_bytes = \"10MB\"\n";
        assert!(
            toml::from_str::<Config>(raw).is_err(),
            "precondition: the raw file must fail strict parsing, or this repair would not run"
        );
        let fixed = recover_windows_paths(raw).expect("unescaped backslashes must be repaired");
        let cfg: Config = toml::from_str(&fixed).expect("the repaired file must parse");
        let dir = cfg
            .cache
            .as_ref()
            .and_then(|cache| cache.dir.as_deref())
            .expect("`cache.dir` survives the repair");
        assert_eq!(
            dir, "C:\\Users\\me\\AppData\\Local\\Temp\\.tmpC2DdfN\\body-cache",
            "every separator of a repaired Windows path must stay a separator"
        );
        assert!(
            !dir.chars().any(char::is_control),
            "the repaired path carries a control character, which no path can"
        );
    }

    /// The strong rule is a property of one string, not of the file: repairing a
    /// Windows path must not re-read the escapes in a string that needed no
    /// repair. Same file, one raw path and one ordinary string.
    #[test]
    fn a_repair_does_not_reach_another_string() {
        let raw = "[cache]\ndir = \"C:\\Users\\me\\body-cache\"\n[harness_roots]\ngrok = \"first\\nsecond\"\n";
        let fixed = recover_windows_paths(raw).expect("the raw path needs repair");
        let cfg: Config = toml::from_str(&fixed).expect("the repaired file must parse");
        assert_eq!(
            cfg.cache.as_ref().and_then(|cache| cache.dir.as_deref()),
            Some("C:\\Users\\me\\body-cache")
        );
        assert_eq!(
            cfg.explicit_harness_root("grok"),
            Some("first\nsecond"),
            "a string that needed no repair keeps the escape it was written with"
        );
    }

    /// The other half of the same rule: a separator that is already spelled
    /// correctly (`\\`) is left alone, because it is one literal backslash and
    /// doubling it again would make two. The strong rule is about the
    /// *ambiguous* escapes, not about every backslash it meets — and a correct
    /// separator next to a raw one does not rescue the raw one.
    #[test]
    fn an_already_escaped_separator_is_not_doubled_again() {
        let raw = "[harness_roots]\ncursor = \"C:\\Users\\me\\\\other\\body\"\n";
        let fixed = recover_windows_paths(raw).expect("the raw separators need repair");
        let cfg: Config = toml::from_str(&fixed).expect("the repaired file must parse");
        assert_eq!(
            cfg.explicit_harness_root("cursor"),
            Some("C:\\Users\\me\\other\\body"),
            "one correctly escaped separator stays one separator"
        );
    }

    /// The boundary this recovery deliberately does **not** cross: a path whose
    /// every backslash sequence happens to be a TOML escape (`\n`, `\t`, …) is
    /// valid TOML already, so the strict parse succeeds and recovery is never
    /// consulted. `"C:\new"` therefore still means `C:` + newline + `ew`.
    /// Guessing otherwise would be overriding a file that parsed — the opposite
    /// of taking the user at their word.
    #[test]
    fn a_path_that_is_already_valid_toml_is_not_second_guessed() {
        let raw = "[harness_roots]\ngrok = \"C:\\new\\temp.sqlite\"\n";
        let cfg: Config =
            toml::from_str(raw).expect("this config is already valid under strict parsing");
        assert_eq!(
            cfg.explicit_harness_root("grok"),
            Some("C:\new\temp.sqlite")
        );
        assert!(recover_windows_paths(raw).is_none());
    }

    // -----------------------------------------------------------------------
    // Unified `~` expansion (`expand_tilde` / `assert_no_literal_tilde`)
    // -----------------------------------------------------------------------

    #[test]
    fn expand_tilde_expands_home_and_tilde_slash() {
        let home = tempfile::TempDir::new().unwrap();
        let home_s = home.path().to_string_lossy();
        assert_eq!(
            expand_tilde_with_home("~", Some(&home_s)),
            Ok(home.path().to_path_buf())
        );
        assert_eq!(
            expand_tilde_with_home("~/x/y", Some(&home_s)),
            Ok(home.path().join("x/y"))
        );
        // Windows `~\` spelling is also accepted (expanded to home directory on every platform).
        assert_eq!(
            expand_tilde_with_home("~\\x", Some(&home_s)),
            Ok(home.path().join("x"))
        );
        // Paths without `~` are returned unchanged.
        assert_eq!(
            expand_tilde_with_home("/abs/path", Some(&home_s)),
            Ok(PathBuf::from("/abs/path"))
        );
        assert_eq!(
            expand_tilde_with_home("rel/path", Some(&home_s)),
            Ok(PathBuf::from("rel/path"))
        );
    }

    #[test]
    fn expand_tilde_env_based_home() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = tempfile::TempDir::new().unwrap();
        env::set_var("HOME", home.path());
        env::remove_var("USERPROFILE");
        assert_eq!(expand_tilde("~").unwrap(), home.path().to_path_buf());
        assert_eq!(expand_tilde("~/x").unwrap(), home.path().join("x"));
    }

    #[test]
    fn expand_tilde_missing_home_is_an_error_not_a_literal_tilde() {
        assert_eq!(
            expand_tilde_with_home("~/x", None),
            Err(TildeError::MissingHome {
                input: "~/x".into()
            })
        );
        assert_eq!(
            expand_tilde_with_home("~", None),
            Err(TildeError::MissingHome { input: "~".into() })
        );
    }

    #[test]
    fn expand_tilde_rejects_other_user_tilde() {
        let home = tempfile::TempDir::new().unwrap();
        let home_s = home.path().to_string_lossy();
        assert_eq!(
            expand_tilde_with_home("~alice/x", Some(&home_s)),
            Err(TildeError::OtherUserTilde {
                input: "~alice/x".into()
            })
        );
        assert_eq!(
            expand_tilde_with_home("~someone", Some(&home_s)),
            Err(TildeError::OtherUserTilde {
                input: "~someone".into()
            })
        );
    }

    #[test]
    fn assert_no_literal_tilde_rejects_unexpanded_component() {
        // Synthetic "escaped expansion" paths: mid-path `~` and `~username` components must be rejected.
        assert!(assert_no_literal_tilde(Path::new("stash/~/x")).is_err());
        assert!(assert_no_literal_tilde(Path::new("/home/me/~alice")).is_err());
        // Normal absolute paths after expansion must be allowed.
        let home = tempfile::TempDir::new().unwrap();
        assert!(assert_no_literal_tilde(&home.path().join("x")).is_ok());
        assert!(assert_no_literal_tilde(Path::new("/home/me/real")).is_ok());
        // `~` inside a filename not at component start is a valid filename, do not false-positive.
        assert!(assert_no_literal_tilde(Path::new("/home/me/foo~bar")).is_ok());
    }

    #[test]
    fn expand_and_verify_catches_mid_path_tilde() {
        assert!(expand_and_verify("stash/~/x").is_err());
        assert!(expand_and_verify("~/ok").is_ok());
    }

    // -----------------------------------------------------------------------
    // Per-field expansion on load + fallback to defaults when `$HOME` is missing
    // -----------------------------------------------------------------------

    #[test]
    fn load_expands_tilde_in_every_path_field() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = tempfile::TempDir::new().unwrap();
        let xdg = tempfile::TempDir::new().unwrap();
        env::set_var("HOME", home.path());
        env::set_var("XDG_CONFIG_HOME", xdg.path());
        env::remove_var("USERPROFILE");

        let cfg_dir = xdg.path().join("chat-stasher");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            r#"
archive_root = "~/arch"
claude_projects_dir = "~/cproj"
codex_sessions_dir = "~/csess"
rustic_repo = "~/repo"
rustic_key_file = "~/key.json"

[harness_roots]
claude-code = "~/cc"
grok = "~/groks/s.sqlite"

[destinations.d1]
repo = "~/dest/repo"
key_file = "~/dest/key.json"
[destinations.d1.options]
key = "~/dest/ssh-key"
root = "~/dest/remote"
"#,
        )
        .unwrap();

        let cfg = Config::load().expect("this fixture is a valid config");
        let h = home.path();
        assert_eq!(
            cfg.archive_root.as_deref(),
            Some(h.join("arch").to_str().unwrap())
        );
        assert_eq!(
            cfg.claude_projects_dir.as_deref(),
            Some(h.join("cproj").to_str().unwrap())
        );
        assert_eq!(
            cfg.codex_sessions_dir.as_deref(),
            Some(h.join("csess").to_str().unwrap())
        );
        assert_eq!(
            cfg.rustic_repo.as_deref(),
            Some(h.join("repo").to_str().unwrap())
        );
        assert_eq!(
            cfg.rustic_key_file.as_deref(),
            Some(h.join("key.json").to_str().unwrap())
        );
        assert_eq!(
            cfg.explicit_harness_root("claude-code"),
            Some(h.join("cc").to_str().unwrap())
        );
        assert_eq!(
            cfg.explicit_harness_root("grok"),
            Some(h.join("groks/s.sqlite").to_str().unwrap())
        );

        let d1 = cfg.destinations.get("d1").expect("d1 present");
        assert_eq!(
            d1.repo.as_deref(),
            Some(h.join("dest/repo").to_str().unwrap())
        );
        assert_eq!(
            d1.key_file.as_deref(),
            Some(h.join("dest/key.json").to_str().unwrap())
        );
        assert_eq!(
            d1.options.get("key").map(String::as_str),
            Some(h.join("dest/ssh-key").to_str().unwrap())
        );
        assert_eq!(
            d1.options.get("root").map(String::as_str),
            Some(h.join("dest/remote").to_str().unwrap())
        );
    }

    /// ADR-020 Phase 5: the cache knobs parse, and the path one goes through
    /// the same `~` expansion as every other path field.
    #[test]
    fn cache_fields_parse_and_expand() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = tempfile::TempDir::new().unwrap();
        let xdg = tempfile::TempDir::new().unwrap();
        env::set_var("HOME", home.path());
        env::set_var("XDG_CONFIG_HOME", xdg.path());
        env::remove_var("USERPROFILE");

        let cfg_dir = xdg.path().join("chat-stasher");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            r#"
rustic_cache_dir = "~/caches/rustic"
rustic_no_cache = true

[destinations.d1]
repo = "~/dest/repo"
cache_dir = "~/caches/rustic-d1"
no_cache = false
"#,
        )
        .unwrap();

        let cfg = Config::load().expect("this fixture is a valid config");
        let h = home.path();
        assert_eq!(
            cfg.rustic_cache_dir.as_deref(),
            Some(h.join("caches/rustic").to_str().unwrap())
        );
        assert_eq!(cfg.rustic_no_cache, Some(true));
        let d1 = cfg.destinations.get("d1").expect("d1 present");
        assert_eq!(
            d1.cache_dir.as_deref(),
            Some(h.join("caches/rustic-d1").to_str().unwrap())
        );
        assert_eq!(d1.no_cache, Some(false));
    }

    /// The knobs are optional: an absent config leaves them at their defaults
    /// (`None`/`None`), which store.rs maps to "cache on, standard dir".
    #[test]
    fn cache_fields_default_when_absent() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.rustic_cache_dir, None);
        assert_eq!(cfg.rustic_no_cache, None);
        let cfg: Config = toml::from_str("[destinations.d1]\nrepo = \"x\"\n").unwrap();
        assert_eq!(cfg.destinations["d1"].cache_dir, None);
        assert_eq!(cfg.destinations["d1"].no_cache, None);
    }

    /// The `[cache]` section is a *new* key family (the body cache of
    /// ADR-034), and it must not be confused with the `rustic_*` metadata-cache
    /// knobs above: both may be present in one config, and each keeps its own
    /// value and location.
    #[test]
    fn body_cache_section_parses_alongside_the_metadata_cache_knobs() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = tempfile::TempDir::new().unwrap();
        let xdg = tempfile::TempDir::new().unwrap();
        env::set_var("HOME", home.path());
        env::set_var("XDG_CONFIG_HOME", xdg.path());
        env::remove_var("USERPROFILE");

        let cfg_dir = xdg.path().join("chat-stasher");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            r#"
rustic_cache_dir = "~/caches/rustic"

[cache]
dir = "~/caches/bodies"
max_bytes = "50GB"
"#,
        )
        .unwrap();

        let cfg = Config::load().expect("this fixture is a usable config");
        let h = home.path();
        assert_eq!(
            cfg.rustic_cache_dir.as_deref(),
            Some(h.join("caches/rustic").to_str().unwrap()),
            "the metadata cache root must be untouched by the new section"
        );
        let cache = cfg.cache.as_ref().expect("[cache] present");
        assert_eq!(
            cache.dir.as_deref(),
            Some(h.join("caches/bodies").to_str().unwrap()),
            "cache.dir goes through the same `~` expansion as every other path"
        );
        let settings =
            crate::body_cache::settings_for(&cfg).expect("body cache settings must resolve");
        assert_eq!(settings.max_bytes, 50_000_000_000);
        assert_eq!(settings.root, h.join("caches/bodies"));

        // A plain integer is the other accepted spelling, and both must mean
        // exactly what they say.
        let cfg: Config = toml::from_str("[cache]\nmax_bytes = 5368709120\n").unwrap();
        assert_eq!(
            crate::body_cache::settings_for(&cfg)
                .expect("resolve")
                .max_bytes,
            5_368_709_120
        );
        // `"0"` is the documented way to switch the cache off, and it must
        // arrive as a real zero rather than as "unset".
        let cfg: Config = toml::from_str("[cache]\nmax_bytes = \"0\"\n").unwrap();
        let settings = crate::body_cache::settings_for(&cfg).expect("resolve");
        assert_eq!(settings.max_bytes, 0);
        assert!(!settings.enabled());
    }

    /// An absent `[cache]` section, or a section without `max_bytes`, means the
    /// documented default quota — never an error and never "off".
    #[test]
    fn body_cache_defaults_when_absent() {
        let cfg: Config = toml::from_str("").unwrap();
        assert!(cfg.cache.is_none());
        let settings = crate::body_cache::settings_for(&cfg).expect("resolve");
        assert_eq!(settings.max_bytes, crate::body_cache::DEFAULT_MAX_BYTES);
        assert!(settings.enabled());

        let cfg: Config = toml::from_str("[cache]\n").unwrap();
        let settings = crate::body_cache::settings_for(&cfg).expect("resolve");
        assert_eq!(settings.max_bytes, crate::body_cache::DEFAULT_MAX_BYTES);
        // The default root is this platform's cache directory, which is never
        // inside the data or config directory an archive lives in.
        assert!(
            !settings
                .root
                .starts_with(crate::config::default_data_root()),
            "the body cache must not default into the archive's own directory"
        );
    }

    /// A size the parser does not understand is an error. A config file that
    /// silently fell back to the default would report a quota the user never
    /// asked for as if they had asked for it.
    #[test]
    fn an_unparsable_body_cache_size_is_a_config_error() {
        let err = toml::from_str::<Config>("[cache]\nmax_bytes = \"50G\"\n")
            .expect_err("an unknown unit must not be read as a number");
        let text = err.to_string();
        assert!(
            text.contains("50G"),
            "the error must quote the value the user wrote: {text}"
        );
    }

    /// ADR-060 D5: the `[reclaim]` section parses with both knobs, keeps the
    /// dual size spelling `cache.max_bytes` uses (10GB = 10⁹ is not 10GiB
    /// = 2³⁰, so a value meant as one thing cannot be read as the other),
    /// and rides beside the unaffected `[cache]` section.
    #[test]
    fn reclaim_section_parses_both_knobs_with_the_dual_size_spelling() {
        let cfg: Config = toml::from_str(
            "[reclaim]\ndegrade_after_days = 4\nstage_cap_bytes = \"10GB\"\n[cache]\nmax_bytes = \
             \"50GB\"\n",
        )
        .unwrap();
        let reclaim = cfg.reclaim.as_ref().expect("[reclaim] present");
        assert_eq!(reclaim.degrade_after_days, Some(4));
        assert_eq!(
            reclaim
                .stage_cap_bytes
                .map(crate::body_cache::CacheSize::bytes),
            Some(10_000_000_000),
            "GB is the power-of-1000 spelling"
        );
        assert_eq!(
            cfg.cache
                .as_ref()
                .and_then(|cache| cache.max_bytes)
                .map(crate::body_cache::CacheSize::bytes),
            Some(50_000_000_000),
            "the body cache quota is untouched by the new section"
        );

        let cfg: Config = toml::from_str("[reclaim]\nstage_cap_bytes = \"10GiB\"\n").unwrap();
        assert_eq!(
            cfg.reclaim
                .as_ref()
                .unwrap()
                .stage_cap_bytes
                .map(crate::body_cache::CacheSize::bytes),
            Some(10 * 1024 * 1024 * 1024),
            "GiB is the power-of-1024 spelling"
        );
    }

    /// ADR-060 D2/D5: the section and both keys are optional, and a
    /// destination's `degrade_after_days` override parses beside the
    /// singular destination knobs — the A1 key, on the destination it
    /// overrides. Absent everywhere is `None`s, which the reclaim reads as
    /// the documented defaults (7 days, 10 GiB), never as zeros.
    #[test]
    fn reclaim_knobs_and_the_per_destination_override_are_optional() {
        let cfg: Config = toml::from_str("").unwrap();
        assert!(cfg.reclaim.is_none());

        let cfg: Config = toml::from_str("[destinations.extdisk]\nrepo = \"x\"\n").unwrap();
        assert!(cfg.reclaim.is_none());
        assert_eq!(cfg.destinations["extdisk"].degrade_after_days, None);

        let cfg: Config = toml::from_str(
            "[reclaim]\ndegrade_after_days = 14\n\n[destinations.extdisk]\nrepo = \"x\"\n\
             degrade_after_days = 35\n",
        )
        .unwrap();
        assert_eq!(cfg.reclaim.as_ref().unwrap().degrade_after_days, Some(14));
        assert_eq!(
            cfg.destinations["extdisk"].degrade_after_days,
            Some(35),
            "the per-destination override is the A1 key, on its own destination"
        );
    }

    /// An unparsable `[reclaim]` value is a config error, quoted like every
    /// other unusable value — the section never carries the [cache]
    /// quarantine, because a broken stage cap or a non-numeric
    /// degrade-after must not quietly run the reclaim under defaults the
    /// user did not write.
    #[test]
    fn an_unparsable_reclaim_value_is_a_config_error() {
        let err = toml::from_str::<Config>("[reclaim]\nstage_cap_bytes = \"10G\"\n")
            .expect_err("an unknown unit must not be read as a number");
        assert!(
            err.to_string().contains("10G"),
            "the error must quote the value the user wrote: {err}"
        );
        let err = toml::from_str::<Config>("[reclaim]\ndegrade_after_days = \"week\"\n")
            .expect_err("a day count is a number");
        assert!(
            err.to_string().contains("week"),
            "the error must quote the value the user wrote: {err}"
        );
    }

    /// A `[cache]` value the parser rejects must not take the rest of the file
    /// down with it, and must not turn the cache on at the default quota. The
    /// cache goes off, the reason travels with it, and every other section is
    /// still in force.
    #[test]
    fn an_unreadable_cache_section_leaves_the_rest_of_the_config_in_force() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let xdg = tempfile::TempDir::new().unwrap();
        env::set_var("XDG_CONFIG_HOME", xdg.path());

        let cfg_dir = xdg.path().join("chat-stasher");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            r#"
machine = "m-alpha"

[destinations.d1]
repo = "/nonexistent/repo"

[cache]
max_bytes = "50G"
"#,
        )
        .unwrap();

        let cfg = Config::load().expect("the cache recovery is a successful load, not a refusal");
        // The typo does not cost the user the rest of the file: this is the
        // half of the change that has nothing to do with the cache itself.
        assert_eq!(cfg.machine.as_deref(), Some("m-alpha"));
        assert!(
            cfg.destinations.contains_key("d1"),
            "an unreadable `[cache]` must not drop `[destinations]` either: {:?}",
            cfg.destinations.keys().collect::<Vec<&String>>()
        );
        // And it does not silently activate a cache nobody asked for.
        let problem = cfg
            .cache_error
            .as_deref()
            .expect("the reason must be recorded on the config");
        assert!(
            problem.contains("50G"),
            "the reason must quote the value the user wrote: {problem}"
        );
        assert!(
            crate::body_cache::settings_for(&cfg).is_err(),
            "a cache whose quota could not be read has no quota to report"
        );
        match crate::body_cache::for_operation(&cfg, crate::body_cache::Policy::ReadThrough) {
            crate::body_cache::Availability::Invalid(why) => {
                assert!(why.contains("50G"), "the state carries the reason: {why}");
            }
            other => {
                panic!("an unreadable `[cache]` must not read as off, let alone as on: {other:?}")
            }
        }
    }

    /// The recovery is scoped to `[cache]`: a file broken anywhere else is
    /// refused outright, so this can never quietly promote a *different* broken
    /// section into a config that looks valid.
    ///
    /// Its pair is the test directly above: there `[cache]` is the *only* broken
    /// thing and the load succeeds with `cache_error` set. Here the cache is not
    /// the problem, and the same recovery must not fire.
    #[test]
    fn the_cache_recovery_does_not_mask_a_break_somewhere_else() {
        // `connections` is not a number, and `[cache]` is absent. Removing a
        // `cache` key cannot be what makes this parse — there is no such key —
        // so the refusal has to be about the real break.
        let other_break =
            "machine = \"m-alpha\"\n[destinations.d1]\nrepo = \"/tmp/x\"\nconnections = \"lots\"\n";
        let err = Config::from_text(other_break)
            .expect_err("a break outside `[cache]` must refuse the file, not default it");
        let text = format!("{err:#}");
        assert!(
            text.contains("not valid TOML"),
            "the refusal must name the real problem: {text}"
        );
        assert!(
            text.contains("connections"),
            "the refusal must point at the offending key: {text}"
        );

        // A readable `[cache]` next to a break elsewhere: removing the cache
        // key does not make the file parse, so this is not the cache recovery
        // either — and the refusal must not be phrased as a cache problem.
        let mixed =
            "[cache]\nmax_bytes = 0\n[destinations.d1]\nrepo = \"/tmp/x\"\nconnections = \"lots\"\n";
        let err = Config::from_text(mixed)
            .expect_err("a readable `[cache]` must not buy a break elsewhere an exemption");
        let text = format!("{err:#}");
        assert!(
            !text.contains("could not be read"),
            "the readable `[cache]` section is not what failed here: {text}"
        );
        assert!(
            text.contains("connections"),
            "the refusal must point at the offending key: {text}"
        );
    }

    /// The config path is spelled with this platform's separator all the way
    /// through — asserted on the printed string, not on `Path` equality.
    ///
    /// `PathBuf` compares component-wise, so on Windows
    /// `…\chat-stasher/config.toml` and `…\chat-stasher\config.toml` are *equal
    /// paths*: the file opens either way, which is why the wrong spelling
    /// survived unnoticed. It is not invisible, though. This is the string the
    /// refusal message sends the user to go and fix, and a Windows shell does
    /// not accept it. The comparison is therefore on `display()` — the form the
    /// user is shown — against a path built by joining the same components the
    /// tool joins.
    #[test]
    fn config_path_is_spelled_with_this_platforms_separator() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let xdg = tempfile::TempDir::new().unwrap();
        env::set_var("XDG_CONFIG_HOME", xdg.path());

        let expected = xdg.path().join("chat-stasher").join("config.toml");
        assert_eq!(
            config_path().display().to_string(),
            expected.display().to_string(),
            "the path the tool prints must be the one this platform spells"
        );
    }

    /// A configured path that cannot be expanded makes the whole config
    /// unusable. This used to reset the field to its (possibly different)
    /// default and carry on — which meant `rustic_repo = "~/repo"` with no
    /// `$HOME` silently became the *built-in* repo path, i.e. a push to a
    /// different repository than the one written down.
    #[test]
    fn load_refuses_when_a_path_cannot_be_expanded() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let xdg = tempfile::TempDir::new().unwrap();
        env::set_var("XDG_CONFIG_HOME", xdg.path());
        env::remove_var("HOME");
        env::remove_var("USERPROFILE");

        let cfg_dir = xdg.path().join("chat-stasher");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            r#"
rustic_repo = "~/repo"
[destinations.d1]
key_file = "~/dest/key.json"
"#,
        )
        .unwrap();

        let err = Config::load().expect_err("an unresolvable path must not fall back to defaults");
        let text = format!("{err:#}");
        // The user has to be told which file and which option; the raw
        // `MissingHome` text alone names neither.
        assert!(
            text.contains(&cfg_dir.join("config.toml").display().to_string()),
            "the error must name the config file: {text}"
        );
        assert!(
            text.contains("rustic_repo") && text.contains("destinations.d1.key_file"),
            "the error must name every option that could not be resolved: {text}"
        );
    }

    /// The other half of the asymmetry: a *missing* file is not an error and
    /// still yields the built-in defaults.
    #[test]
    fn load_without_a_config_file_is_defaults_not_an_error() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let xdg = tempfile::TempDir::new().unwrap();
        env::set_var("XDG_CONFIG_HOME", xdg.path());

        let cfg = Config::load().expect("an absent config file is the normal first-run state");
        assert_eq!(cfg.source, ConfigSource::DefaultsMissing);
        assert!(cfg.destinations.is_empty());
    }

    /// The integration suites name the override through their shared fixture
    /// (`crate::test_support`), which cannot import it (the fixture is compiled
    /// both as a library module and inside a test crate, and the two do not
    /// share a path to it). That copy is a drift risk, so it is asserted here
    /// rather than trusted.
    #[test]
    fn test_support_restates_the_cache_dir_env_name() {
        assert_eq!(
            RUSTIC_CACHE_DIR_ENV,
            crate::test_support::RUSTIC_CACHE_DIR_ENV,
            "the shared test fixture must spell the override exactly as the product does"
        );
    }

    /// [`RUSTIC_CACHE_DIR_ENV`] pins the metadata cache even when no config file
    /// names one. This is the relocation a spawned child needs on Windows,
    /// where rustic's own default root is the Known Folder API and `HOME` /
    /// `XDG_CACHE_HOME` do not move it (W289).
    #[test]
    fn rustic_cache_dir_env_pins_the_cache_with_no_config_file() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let xdg = tempfile::TempDir::new().unwrap();
        let cache = tempfile::TempDir::new().unwrap();
        let old_xdg = env::var_os("XDG_CONFIG_HOME");
        let old_cache = env::var_os(RUSTIC_CACHE_DIR_ENV);
        env::set_var("XDG_CONFIG_HOME", xdg.path());
        env::set_var(RUSTIC_CACHE_DIR_ENV, cache.path());

        let cfg = Config::load().expect("an absent config file is the normal first-run state");
        assert_eq!(
            cfg.rustic_cache_dir.as_deref(),
            cache.path().to_str(),
            "the environment must supply the cache dir when the file is silent"
        );

        match old_xdg {
            Some(v) => env::set_var("XDG_CONFIG_HOME", v),
            None => env::remove_var("XDG_CONFIG_HOME"),
        }
        match old_cache {
            Some(v) => env::set_var(RUSTIC_CACHE_DIR_ENV, v),
            None => env::remove_var(RUSTIC_CACHE_DIR_ENV),
        }
    }

    /// The environment is applied after the file, so a wrapper can relocate the
    /// cache for one run without editing the user's config; and an *empty*
    /// variable is "unset", never a cache dir of "" that would resolve to the
    /// current directory.
    #[test]
    fn rustic_cache_dir_env_wins_over_the_file_but_an_empty_one_is_unset() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let xdg = tempfile::TempDir::new().unwrap();
        let cache = tempfile::TempDir::new().unwrap();
        let old_xdg = env::var_os("XDG_CONFIG_HOME");
        let old_cache = env::var_os(RUSTIC_CACHE_DIR_ENV);
        env::set_var("XDG_CONFIG_HOME", xdg.path());
        let cfg_dir = xdg.path().join("chat-stasher");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            "rustic_cache_dir = '/from-file'\n",
        )
        .unwrap();

        env::set_var(RUSTIC_CACHE_DIR_ENV, cache.path());
        let cfg = Config::load().expect("this fixture is a valid config");
        assert_eq!(
            cfg.rustic_cache_dir.as_deref(),
            cache.path().to_str(),
            "a named variable must win over the file's value"
        );

        env::set_var(RUSTIC_CACHE_DIR_ENV, "");
        let cfg = Config::load().expect("this fixture is a valid config");
        assert_eq!(
            cfg.rustic_cache_dir.as_deref(),
            Some("/from-file"),
            "an empty variable is unset, so the file's value stays in force"
        );

        match old_xdg {
            Some(v) => env::set_var("XDG_CONFIG_HOME", v),
            None => env::remove_var("XDG_CONFIG_HOME"),
        }
        match old_cache {
            Some(v) => env::set_var(RUSTIC_CACHE_DIR_ENV, v),
            None => env::remove_var(RUSTIC_CACHE_DIR_ENV),
        }
    }

    /// A file that exists and is not TOML is an error naming the file and the
    /// position — never a defaults-filled `Config`.
    #[test]
    fn load_refuses_invalid_toml_instead_of_using_defaults() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let xdg = tempfile::TempDir::new().unwrap();
        env::set_var("XDG_CONFIG_HOME", xdg.path());

        let cfg_dir = xdg.path().join("chat-stasher");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let path = cfg_dir.join("config.toml");
        std::fs::write(&path, "this is not valid TOML = [\n").unwrap();

        let err = Config::load().expect_err("invalid TOML must not fall back to defaults");
        let text = format!("{err:#}");
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(
            text.contains("line 1"),
            "a TOML error must carry its position: {text}"
        );
    }

    #[test]
    fn default_template_is_valid_toml() {
        // All examples in the template are comments, so parsing must yield an
        // empty Config (and not panic).
        let cfg: Config =
            toml::from_str(DEFAULT_CONFIG_TEMPLATE).expect("the template itself must parse");
        assert!(cfg.harness_roots.is_empty());
        assert!(cfg.destinations.is_empty());
    }

    /// ADR-018: the `machine` field pins an existing install's partition name.
    #[test]
    fn machine_field_parses_and_template_documents_it() {
        let cfg: Config = toml::from_str("machine = \"mac\"\n").unwrap();
        assert_eq!(cfg.machine.as_deref(), Some("mac"));
        // An empty value must be treated as unset, never as a partition named "".
        let cfg: Config = toml::from_str("machine = \"\"\n").unwrap();
        assert!(
            cfg.machine.as_deref().map(str::is_empty).unwrap_or(false),
            "an empty machine value is allowed to parse and is filtered at use site"
        );
        assert!(
            DEFAULT_CONFIG_TEMPLATE.contains("machine = \"...\""),
            "the init template must document the machine field"
        );
    }

    // -----------------------------------------------------------------------
    // `set_existing_section_stage` and `insert_missing_stage_line` regression
    // tests for defects found in R83 review (fixed in this worker branch).
    // -----------------------------------------------------------------------

    /// A `stage.flag = true` dotted key inside `[native_host]` makes
    /// `toml_edit` produce an implicit table item with no byte span.  The
    /// previous code called `.expect()` on that span and panicked.  After the
    /// fix the function must return an error (not panic) and must not modify
    /// any data.
    #[test]
    fn dotted_stage_key_returns_error_not_panic() {
        let raw = "[native_host]\nmachine = \"desk\"\nstage.flag = true\n";
        let doc = toml_edit::ImDocument::parse(raw).unwrap();
        let table = doc
            .get("native_host")
            .and_then(|s| s.as_table())
            .expect("fixture has [native_host]");
        let literal = toml_edit::Value::from("C:/stage").to_string();
        let result = set_existing_section_stage(raw, table, &literal);
        assert!(
            result.is_err(),
            "a dotted stage key must return an error, not panic; got: {result:?}"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("dotted") || msg.contains("implicit") || msg.contains("table"),
            "error message should mention the dotted/implicit-table shape; got: {msg}"
        );
    }

    /// A `[native_host]` section with no `stage` key whose last line has no
    /// trailing newline, inside a CRLF file.  The previous code inserted a lone
    /// `\n` instead of `\r\n`.
    ///
    /// Fixture bytes: `# c1\r\n[native_host]\r\nmachine = "desk"` (no final
    /// newline).
    #[test]
    fn insert_stage_in_crlf_file_with_no_trailing_newline_uses_crlf_separator() {
        let raw = "# c1\r\n[native_host]\r\nmachine = \"desk\"";
        let doc = toml_edit::ImDocument::parse(raw).unwrap();
        let table = doc
            .get("native_host")
            .and_then(|s| s.as_table())
            .expect("fixture has [native_host]");
        let literal = toml_edit::Value::from("C:/stage").to_string();
        let result =
            set_existing_section_stage(raw, table, &literal).expect("insert should succeed");
        assert!(
            result.contains("\r\nstage = "),
            "inserted stage line must be preceded by CRLF, not a lone LF; \
             result bytes: {:?}",
            result.as_bytes()
        );
        let lone_lf_count = result
            .bytes()
            .enumerate()
            .filter(|&(i, b)| b == b'\n' && (i == 0 || result.as_bytes()[i - 1] != b'\r'))
            .count();
        assert_eq!(
            lone_lf_count,
            0,
            "result must contain no lone LF bytes; result bytes: {:?}",
            result.as_bytes()
        );
        let reparsed: toml_edit::DocumentMut = result.parse().expect("must parse back");
        assert_eq!(
            reparsed
                .get("native_host")
                .and_then(|s| s.get("stage"))
                .and_then(|i| i.as_str()),
            Some("C:/stage")
        );
    }

    /// The root-level dotted spelling `native_host.stage.flag = true` produces
    /// the same implicit `stage` table as the in-section form, so it must take
    /// the same error path instead of panicking.
    #[test]
    fn root_dotted_stage_key_returns_error_not_panic() {
        let raw = "native_host.stage.flag = true\n";
        let doc = toml_edit::ImDocument::parse(raw).unwrap();
        let table = doc
            .get("native_host")
            .and_then(|s| s.as_table())
            .expect("fixture has an implicit native_host table");
        let literal = toml_edit::Value::from("C:/stage").to_string();
        let result = set_existing_section_stage(raw, table, &literal);
        assert!(
            result.is_err(),
            "a root dotted stage key must return an error, not panic; got: {result:?}"
        );
    }

    /// An empty `[native_host]` header as the file's last line with no trailing
    /// newline, in a CRLF file, must get a `\r\n` before the inserted line.
    #[test]
    fn insert_stage_in_empty_crlf_section_at_eof_uses_crlf_separator() {
        let raw = "# c1\r\n[native_host]";
        let doc = toml_edit::ImDocument::parse(raw).unwrap();
        let table = doc
            .get("native_host")
            .and_then(|s| s.as_table())
            .expect("fixture has [native_host]");
        let literal = toml_edit::Value::from("C:/stage").to_string();
        let result =
            set_existing_section_stage(raw, table, &literal).expect("insert should succeed");
        assert!(
            result.contains("[native_host]\r\nstage = "),
            "empty section insert must be preceded by CRLF, not a lone LF; \
             result bytes: {:?}",
            result.as_bytes()
        );
        let lone_lf_count = result
            .bytes()
            .enumerate()
            .filter(|&(i, b)| b == b'\n' && (i == 0 || result.as_bytes()[i - 1] != b'\r'))
            .count();
        assert_eq!(
            lone_lf_count,
            0,
            "result must contain no lone LF bytes; result bytes: {:?}",
            result.as_bytes()
        );
        let reparsed: toml_edit::DocumentMut = result.parse().expect("must parse back");
        assert_eq!(
            reparsed
                .get("native_host")
                .and_then(|s| s.get("stage"))
                .and_then(|i| i.as_str()),
            Some("C:/stage")
        );
    }

    /// When `[native_host]` is followed by `[native_host.child]`, the stage
    /// line must be inserted into `[native_host]`'s own key block (before the
    /// child header), not after the child's last key.
    #[test]
    fn insert_stage_succeeds_when_native_host_has_child_subtable() {
        let raw = "[native_host]\nmachine = \"desk\"\n[native_host.child]\nfoo = 1\n";
        let doc = toml_edit::ImDocument::parse(raw).unwrap();
        let table = doc
            .get("native_host")
            .and_then(|s| s.as_table())
            .expect("fixture has [native_host]");
        let literal = toml_edit::Value::from("/tmp/stage").to_string();
        let result = set_existing_section_stage(raw, table, &literal)
            .expect("insert with child subtable must succeed");
        let stage_pos = result.find("stage =").expect("stage line must be present");
        let child_pos = result
            .find("[native_host.child]")
            .expect("child header must be present");
        assert!(
            stage_pos < child_pos,
            "stage must be inserted before [native_host.child]; \
             stage_pos={stage_pos} child_pos={child_pos};\n{result}"
        );
        let reparsed: toml_edit::DocumentMut = result.parse().expect("must parse back");
        assert_eq!(
            reparsed
                .get("native_host")
                .and_then(|s| s.get("stage"))
                .and_then(|i| i.as_str()),
            Some("/tmp/stage")
        );
    }

    /// Update path: an existing `stage` line with a CRLF ending, an inline
    /// comment, a Windows backslash path, and no trailing newline at EOF.  Only
    /// the value bytes may change; the comment, the CRLF and the absent trailing
    /// newline must all survive untouched.
    #[test]
    fn update_stage_with_comment_crlf_backslash_no_trailing_newline() {
        let raw = "[native_host]\r\nstage = 'C:\\Users\\old' # keep this comment";
        let doc = toml_edit::ImDocument::parse(raw).unwrap();
        let table = doc
            .get("native_host")
            .and_then(|s| s.as_table())
            .expect("fixture has [native_host]");
        let new_stage = "C:\\Users\\new";
        let literal = toml_edit::Value::from(new_stage).to_string();
        let result = set_existing_section_stage(raw, table, &literal).expect("update must succeed");
        assert!(
            result.contains("# keep this comment"),
            "inline comment must survive the splice; result: {result:?}"
        );
        assert!(
            !result.ends_with('\n'),
            "absent trailing newline must remain absent; result: {result:?}"
        );
        let lone_lf_count = result
            .bytes()
            .enumerate()
            .filter(|&(i, b)| b == b'\n' && (i == 0 || result.as_bytes()[i - 1] != b'\r'))
            .count();
        assert_eq!(
            lone_lf_count,
            0,
            "result must not introduce a lone LF; result bytes: {:?}",
            result.as_bytes()
        );
        let reparsed: toml_edit::DocumentMut = result.parse().expect("must parse back");
        assert_eq!(
            reparsed
                .get("native_host")
                .and_then(|s| s.get("stage"))
                .and_then(|i| i.as_str()),
            Some(new_stage)
        );
    }
}

/// Rewrite `[native_host]` inside an existing `raw` so that only the bytes of
/// the `stage` value change, and return the new full text. The `table` is
/// borrowed from a span-preserving `ImDocument` of `raw`, so the spans it
/// exposes are byte offsets into `raw`.
///
/// Splices the new value's TOML literal over the old value's byte span, or,
/// when the key is absent, inserts a line for it at the section's last line. In
/// both cases every byte outside the changed span — comments, other sections, a
/// BOM, and the line endings (CRLF, LF or a mix) — is preserved.
///
/// Returns an error when the `stage` key exists but is a dotted or implicit
/// table (`stage.flag = true`), which has no byte span to splice. In that case
/// the file is left untouched.
fn set_existing_section_stage(
    raw: &str,
    table: &toml_edit::Table,
    literal: &str,
) -> anyhow::Result<String> {
    match table.get("stage") {
        // The key is already there: replace exactly its bytes. The span covers
        // the whole TOML literal including its quotes, so the splice swaps
        // value-for-value and touches nothing else.
        Some(stage_item) => {
            // An implicit dotted table (`stage.flag = true`) is represented as an
            // Item::Table with no byte span. Splicing is impossible and the
            // value cannot be read back as a string, so refuse without touching
            // the file.
            let span = stage_item.span().ok_or_else(|| {
                anyhow::anyhow!(
                    "`native_host.stage` is a dotted or implicit table, not a string; \
                     `stage` cannot be set while that shape is present"
                )
            })?;
            let mut out = String::with_capacity(raw.len() + literal.len().max(span.len()));
            out.push_str(&raw[..span.start]);
            out.push_str(literal);
            out.push_str(&raw[span.end..]);
            Ok(out)
        }
        // The key is missing inside the section: append a line for it, reusing
        // the line ending of the line it follows so a CRLF file stays CRLF and
        // a mixed file stays mixed.
        None => insert_missing_stage_line(raw, table, literal),
    }
}

/// Insert `stage = <literal>` as a new line at the end of an existing,
/// non-empty section (or straight under `[native_host]` when the section has
/// no rows), so every pre-existing byte is kept. `table` is the same
/// span-preserving borrow described on [`set_existing_section_stage`].
///
/// When `[native_host]` is followed by a child subtable such as
/// `[native_host.child]`, the child appears as a `Table` item in the iterator.
/// Only direct key-value items (i.e. `item.is_value()`) are considered when
/// locating the insertion point so the new line lands in `[native_host]`'s own
/// key block, not under the child.
fn insert_missing_stage_line(
    raw: &str,
    table: &toml_edit::Table,
    literal: &str,
) -> anyhow::Result<String> {
    // `base` is the byte offset of the end of the line the new one follows:
    // the section's last direct key-value row, or the `[native_host]` header
    // when empty or when every child entry is a subtable.
    //
    // Only `is_value()` items are direct key-value pairs; a child subtable such
    // as `[native_host.child]` is an `Item::Table` (`is_table() == true`) and
    // its span covers the child's entire block — inserting there would put
    // `stage` under the child, not under `[native_host]`.
    let base = match table
        .iter()
        .filter(|(_, item)| item.is_value())
        .last()
        .and_then(|(_, item)| item.span())
    {
        Some(span) => span.end,
        None => {
            // Either the section has no direct key-value rows (empty or
            // only subtables), or spans were not preserved. Insert straight
            // after the section header.
            table
                .span()
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "`native_host` section has no byte span; \
                         `stage` cannot be inserted"
                    )
                })?
                .end
        }
    };

    // The line we follow may be the file's last and carry no newline of its
    // own, so there is nothing local to copy. Read the file's own convention
    // instead — but only from line breaks that are *structure*: a `\r\n` that
    // is data inside a string must not choose the separator. See
    // [`dominant_line_ending`].
    let dominant_ending = dominant_line_ending(raw, base);

    // The character after `base`, past the line we are appending to.
    let Some(newline) = raw[base..].find('\n') else {
        // The line we follow is the file's last and carries no newline: our
        // line gets its own separator using the file's dominant ending, and the
        // file's absent trailing newline stays absent.
        let mut out = String::with_capacity(raw.len() + literal.len() + dominant_ending.len());
        out.push_str(raw);
        out.push_str(dominant_ending);
        out.push_str(&format!("stage = {literal}"));
        return Ok(out);
    };
    let nl = base + newline; // absolute offset of that newline
    let ending = if raw[..nl].ends_with('\r') {
        "\r\n"
    } else {
        "\n"
    };

    let mut out = String::with_capacity(raw.len() + literal.len() + ending.len());
    out.push_str(&raw[..nl + 1]);
    out.push_str(&format!("stage = {literal}{ending}"));
    out.push_str(&raw[nl + 1..]);
    Ok(out)
}

/// Decide which line ending a line appended at the end of the file should use,
/// when the line it follows carries no newline of its own.
///
/// Only line breaks that are *structure* count. A `\r\n` that is data inside a
/// TOML string — most easily a multi-line string — is string content, not the
/// file's line-ending convention, and must not choose the separator. The
/// string literals are read back from the same text through the span-preserving
/// parser, so the count matches the lines the file really lays out.
///
/// The majority ending wins, so a mostly-LF file with one stray CRLF, or a CRLF
/// that is only string data, stays LF. When the two counts tie there is no
/// dominant convention; the ending that terminates the line the new one follows
/// — the nearest newline before `before` — is reused, and a file with no line
/// break at all falls back to `\n`.
fn dominant_line_ending(raw: &str, before: usize) -> &'static str {
    let bytes = raw.as_bytes();
    let mut string_spans: Vec<std::ops::Range<usize>> = Vec::new();
    // `raw` was parsed by the caller, so this succeeds for every input that
    // reaches here; the empty-span fallback only avoids a second panic path.
    if let Ok(doc) = toml_edit::ImDocument::parse(raw) {
        collect_string_spans(doc.as_table(), &mut string_spans);
    }

    let (mut crlf, mut lf) = (0usize, 0usize);
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'\n' || string_spans.iter().any(|s| i >= s.start && i < s.end) {
            continue;
        }
        if i > 0 && bytes[i - 1] == b'\r' {
            crlf += 1;
        } else {
            lf += 1;
        }
    }

    if crlf > lf {
        "\r\n"
    } else if lf > crlf {
        "\n"
    } else {
        preceding_line_ending(raw, before).unwrap_or("\n")
    }
}

/// The line ending that terminates the line before `before`, when the text has
/// one: `\r\n` if the nearest preceding `\n` is preceded by `\r`, else `\n`.
fn preceding_line_ending(raw: &str, before: usize) -> Option<&'static str> {
    let bytes = raw.as_bytes();
    let mut i = before.min(bytes.len());
    while i > 0 {
        i -= 1;
        if bytes[i] == b'\n' {
            return Some(if i > 0 && bytes[i - 1] == b'\r' {
                "\r\n"
            } else {
                "\n"
            });
        }
    }
    None
}

/// Collect the byte spans of every string literal in `table`, including those
/// nested in inline tables and arrays, so line breaks inside a string can be
/// told apart from the ones that lay out the file.
fn collect_string_spans(table: &toml_edit::Table, spans: &mut Vec<std::ops::Range<usize>>) {
    for (_, item) in table.iter() {
        collect_item_string_spans(item, spans);
    }
}

fn collect_item_string_spans(item: &toml_edit::Item, spans: &mut Vec<std::ops::Range<usize>>) {
    match item {
        toml_edit::Item::Value(value) => collect_value_string_spans(value, spans),
        toml_edit::Item::Table(table) => collect_string_spans(table, spans),
        toml_edit::Item::ArrayOfTables(tables) => {
            for table in tables.iter() {
                collect_string_spans(table, spans);
            }
        }
        toml_edit::Item::None => {}
    }
}

fn collect_value_string_spans(value: &toml_edit::Value, spans: &mut Vec<std::ops::Range<usize>>) {
    match value {
        toml_edit::Value::String(_) => {
            if let Some(span) = value.span() {
                spans.push(span);
            }
        }
        toml_edit::Value::Array(array) => {
            for value in array.iter() {
                collect_value_string_spans(value, spans);
            }
        }
        toml_edit::Value::InlineTable(table) => {
            for (_, value) in table.iter() {
                collect_value_string_spans(value, spans);
            }
        }
        _ => {}
    }
}

/// The comment block that heads a `[stage]` table this tool appends.
const STAGE_SECTION_HEADER: &str = "\
# ---------------------------------------------------------------- stage
# The stage and its retention. reclaim = \"auto\" deletes staged copies, after a
# backup run, once every healthy destination proves it holds the same bytes.
# \"off\" keeps them. Change it with `chat-stasher stage reclaim auto|off`.
";

/// Set `[stage] path` and `reclaim` in config text without touching any other
/// byte. `None` means the text already says exactly this.
fn apply_stage_edits(
    raw: &str,
    path: &str,
    choice: StageReclaimChoice,
) -> anyhow::Result<Option<String>> {
    // A byte-order mark shifts every span the parser reports, so it is set
    // aside and put back.
    let (bom, body) = match raw.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", raw),
    };
    let path_literal = toml_edit::Value::from(path).to_string();
    let choice_literal = toml_edit::Value::from(choice.word()).to_string();
    let mut text = body.to_string();

    let doc = toml_edit::ImDocument::parse(&text).context("parse the config as TOML")?;
    if doc.get("stage").is_none() {
        let ending = dominant_line_ending(&text, text.len());
        if !text.is_empty() && !text.ends_with('\n') {
            text.push_str(ending);
        }
        let mut section = String::from(if text.is_empty() { "" } else { "\n" });
        section.push_str(STAGE_SECTION_HEADER);
        section.push_str(&format!(
            "[stage]\npath = {path_literal}\nreclaim = {choice_literal}\n"
        ));
        if ending == "\r\n" {
            section = section.replace('\n', "\r\n");
        }
        text.push_str(&section);
        return Ok(Some(format!("{bom}{text}")));
    }

    let mut changed = false;
    for (key, value, literal) in [
        ("path", path, &path_literal),
        ("reclaim", choice.word(), &choice_literal),
    ] {
        let next = {
            let doc = toml_edit::ImDocument::parse(&text).context("parse the config as TOML")?;
            let table = doc
                .get("stage")
                .and_then(|item| item.as_table())
                .filter(|table| !table.is_dotted())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "`stage` is written as an inline table or with dotted keys, so it cannot \
                         be edited in place; rewrite it as a [stage] table"
                    )
                })?;
            match table.get(key) {
                Some(existing) => {
                    let same = existing.as_str().is_some_and(|old| {
                        old == value
                            || (key == "path"
                                && matches!(
                                    (expand_tilde(old), expand_tilde(value)),
                                    (Ok(a), Ok(b)) if a == b
                                ))
                    });
                    if same {
                        None
                    } else {
                        let span = existing.span().ok_or_else(|| {
                            anyhow::anyhow!("`stage.{key}` has no byte span to replace")
                        })?;
                        Some(format!(
                            "{}{literal}{}",
                            &text[..span.start],
                            &text[span.end..]
                        ))
                    }
                }
                None => Some(insert_source_line(&text, table, key, literal)?),
            }
        };
        if let Some(next) = next {
            text = next;
            changed = true;
        }
    }
    Ok(changed.then(|| format!("{bom}{text}")))
}

/// The comment block that heads a `[sources]` table this tool appends.
const SOURCES_SECTION_HEADER: &str = "\
# ---------------------------------------------------------------- sources
# Which tools' sessions chat-stasher collects, keyed by registry harness id.
# \"on\" collects them; \"off\" does not. A tool with no line here has not been
# decided yet: it is reported as pending and is NOT collected until you choose.
# Written by `chat-stasher setup` and `chat-stasher sources`; a hand edit works
# too. Turning a source off stops new collection and deletes nothing: sessions
# already archived stay, and copies already in the stage stay until reclaimed.
";

/// Apply `[sources]` edits to config text without touching any other byte.
///
/// Pure (text in, text out) so every file shape can be asserted without a
/// filesystem. Returns the new text and what happened per id. When nothing
/// changes, `file_untouched` is set and the returned text is the input.
fn apply_source_edits(
    raw: &str,
    edits: &[(String, SourceChoice)],
) -> anyhow::Result<(String, SourcesWrite)> {
    let mut text = raw.to_string();
    let mut changed: Vec<(String, Option<SourceChoice>)> = Vec::new();
    let mut unchanged: Vec<String> = Vec::new();
    let mut wrote_empty_table = false;
    // No answers to record is still an answer when none was ever recorded: an
    // empty `[sources]` table is the decision that nothing is collected (for
    // example `setup` on a machine where no supported tool was found), and it
    // is what separates "decided: nothing" from "never asked".
    if edits.is_empty() {
        let has_table = toml_edit::ImDocument::parse(&text)
            .context("parse the config as TOML")?
            .get("sources")
            .is_some();
        if !has_table {
            let ending = dominant_line_ending(&text, text.len());
            if !text.is_empty() && !text.ends_with('\n') {
                text.push_str(ending);
            }
            let mut section = String::from(if text.is_empty() { "" } else { "\n" });
            section.push_str(SOURCES_SECTION_HEADER);
            section.push_str("[sources]\n");
            if ending == "\r\n" {
                section = section.replace('\n', "\r\n");
            }
            text.push_str(&section);
            wrote_empty_table = true;
        }
    }
    for (id, choice) in edits {
        if !is_bare_toml_key(id) {
            anyhow::bail!(
                "`{id}` cannot be a [sources] key: a registry harness id is letters, digits, `_` \
                 or `-`"
            );
        }
        let literal = toml_edit::Value::from(choice.word()).to_string();
        let next: Option<String> = {
            let doc = toml_edit::ImDocument::parse(&text).context("parse the config as TOML")?;
            match doc.get("sources") {
                None => {
                    let ending = dominant_line_ending(&text, text.len());
                    let mut out = text.clone();
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push_str(ending);
                    }
                    let mut section = String::from(if out.is_empty() { "" } else { "\n" });
                    section.push_str(SOURCES_SECTION_HEADER);
                    section.push_str(&format!("[sources]\n{id} = {literal}\n"));
                    if ending == "\r\n" {
                        section = section.replace('\n', "\r\n");
                    }
                    out.push_str(&section);
                    changed.push((id.clone(), None));
                    Some(out)
                }
                Some(item) => {
                    let table = item.as_table().ok_or_else(|| {
                        anyhow::anyhow!(
                            "`sources` is not a standard [sources] table (an inline or dotted \
                             form was found), so it cannot be edited in place"
                        )
                    })?;
                    if table.is_dotted() {
                        anyhow::bail!(
                            "`sources` is written with dotted keys, so it cannot be edited in \
                             place; rewrite it as a [sources] table"
                        );
                    }
                    match table.get(id) {
                        Some(existing) => {
                            let previous = match existing.as_str() {
                                Some("on") => Some(SourceChoice::On),
                                Some("off") => Some(SourceChoice::Off),
                                _ => None,
                            };
                            if previous == Some(*choice) {
                                unchanged.push(id.clone());
                                None
                            } else {
                                let span = existing.span().ok_or_else(|| {
                                    anyhow::anyhow!("`sources.{id}` has no byte span to replace")
                                })?;
                                let mut out = String::with_capacity(text.len() + literal.len());
                                out.push_str(&text[..span.start]);
                                out.push_str(&literal);
                                out.push_str(&text[span.end..]);
                                changed.push((id.clone(), previous));
                                Some(out)
                            }
                        }
                        None => {
                            let out = insert_source_line(&text, table, id, &literal)?;
                            changed.push((id.clone(), None));
                            Some(out)
                        }
                    }
                }
            }
        };
        if let Some(next) = next {
            text = next;
        }
    }
    let file_untouched = changed.is_empty() && !wrote_empty_table;
    Ok((
        if file_untouched {
            raw.to_string()
        } else {
            text
        },
        SourcesWrite {
            changed,
            unchanged,
            file_untouched,
        },
    ))
}

/// Add `<key> = <literal>` as a new line inside an existing `[sources]` or
/// `[stage]` table:
/// after its last key, or straight under the header when it has none. Same
/// line-ending rules as [`insert_missing_stage_line`], which this mirrors for a
/// different table and key.
fn insert_source_line(
    raw: &str,
    table: &toml_edit::Table,
    key: &str,
    literal: &str,
) -> anyhow::Result<String> {
    let base = match table
        .iter()
        .filter(|(_, item)| item.is_value())
        .last()
        .and_then(|(_, item)| item.span())
    {
        Some(span) => span.end,
        None => {
            table
                .span()
                .ok_or_else(|| anyhow::anyhow!("the table has no byte span; cannot insert"))?
                .end
        }
    };
    let dominant_ending = dominant_line_ending(raw, base);
    let Some(newline) = raw[base..].find('\n') else {
        let mut out = String::with_capacity(raw.len() + literal.len() + key.len() + 8);
        out.push_str(raw);
        out.push_str(dominant_ending);
        out.push_str(&format!("{key} = {literal}"));
        return Ok(out);
    };
    let nl = base + newline;
    let ending = if raw[..nl].ends_with('\r') {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = String::with_capacity(raw.len() + literal.len() + key.len() + 8);
    out.push_str(&raw[..nl + 1]);
    out.push_str(&format!("{key} = {literal}{ending}"));
    out.push_str(&raw[nl + 1..]);
    Ok(out)
}

#[cfg(test)]
mod line_ending_tests {
    use super::*;

    /// Insert `stage = "C:/stage"` into a fixture's `[native_host]` section.
    fn insert_into(raw: &str) -> String {
        let doc = toml_edit::ImDocument::parse(raw).expect("fixture must be valid TOML");
        let table = doc
            .get("native_host")
            .and_then(|s| s.as_table())
            .expect("fixture must have [native_host]");
        let literal = toml_edit::Value::from("C:/stage").to_string();
        set_existing_section_stage(raw, table, &literal).expect("insert should succeed")
    }

    /// R83b fixture: 21 LF breaks and a single CRLF on the first line. On main
    /// the lone CRLF made the appended line use a CRLF separator.
    #[test]
    fn insert_after_last_line_uses_lf_when_crlf_is_a_minority() {
        let mut raw = String::from("# intro\r\n");
        for i in 0..20 {
            raw.push_str(&format!("k{i} = {i}\n"));
        }
        raw.push_str("[native_host]\nmachine = \"desk\"");
        let result = insert_into(&raw);
        assert!(
            result.contains("machine = \"desk\"\nstage = "),
            "a mostly-LF file must get an LF separator; result bytes: {:?}",
            result.as_bytes()
        );
        assert!(
            !result.contains("machine = \"desk\"\r\nstage = "),
            "the lone CRLF must not be read as the file's ending; result bytes: {:?}",
            result.as_bytes()
        );
    }

    /// R83b fixture: the only CRLF is data inside a multi-line string; every
    /// structural line break is LF.
    #[test]
    fn insert_after_last_line_ignores_crlf_inside_a_multiline_string() {
        let raw = "[native_host]\nnote = \"\"\"\nkeep\r\nme\n\"\"\"\nmachine = \"desk\"";
        let result = insert_into(raw);
        assert!(
            result.contains("machine = \"desk\"\nstage = "),
            "a CRLF inside a string must not choose the separator; result bytes: {:?}",
            result.as_bytes()
        );
        assert!(
            !result.contains("machine = \"desk\"\r\nstage = "),
            "the separator must not be CRLF; result bytes: {:?}",
            result.as_bytes()
        );
    }

    /// A pure-CRLF file keeps its CRLF when a line is appended at EOF.
    #[test]
    fn insert_after_last_line_keeps_crlf_in_a_pure_crlf_file() {
        let raw = "[native_host]\r\nmachine = \"desk\"";
        let result = insert_into(raw);
        assert!(
            result.contains("machine = \"desk\"\r\nstage = "),
            "a pure-CRLF file must keep a CRLF separator; result bytes: {:?}",
            result.as_bytes()
        );
    }

    /// A pure-LF file keeps its LF and gains no `\r`.
    #[test]
    fn insert_after_last_line_keeps_lf_in_a_pure_lf_file() {
        let raw = "[native_host]\nmachine = \"desk\"";
        let result = insert_into(raw);
        assert!(
            result.contains("machine = \"desk\"\nstage = "),
            "a pure-LF file must keep an LF separator; result bytes: {:?}",
            result.as_bytes()
        );
        assert!(
            !result.contains('\r'),
            "a pure-LF file must gain no CR byte; result bytes: {:?}",
            result.as_bytes()
        );
    }

    /// A tie in the structural-break counts has no dominant ending, so the
    /// ending of the line the new one follows is reused.
    #[test]
    fn insert_after_last_line_on_a_tie_reuses_the_followed_line_ending() {
        let raw = "[native_host]\r\nmachine = \"desk\"\nnote = \"x\"";
        let result = insert_into(raw);
        assert!(
            result.contains("note = \"x\"\nstage = "),
            "a tie must reuse the ending of the followed line; result bytes: {:?}",
            result.as_bytes()
        );
    }
}

// ——————————————————————————————————————————————————————————————————————————
// [mirror] (ADR-062 / LM-2). Appended at the file's end so introducing it
// moved no cited line, for the same reason `store.rs` appends its impl
// blocks instead of inserting them.
// ——————————————————————————————————————————————————————————————————————————

/// The `[mirror]` section (ADR-062): one declared destination, copied file
/// by file onto this machine.
///
/// Every key is optional and the whole section is optional; the resolved
/// defaults live with the consumer ([`crate::mirror::MirrorSettings`]), so
/// an absent value stays "use this machine's default", never a silent
/// number.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MirrorSectionConfig {
    /// The on/off switch for the post-push copy step and `mirror sync`.
    ///
    /// Default false — the mirror is a whole-archive copier and nothing
    /// about a default install opts into one (ADR-062 D1).
    pub enabled: Option<bool>,
    /// The declared name of the destination to copy. Uses the exact key
    /// from the `[destinations]` table; declaring no `[mirror]` section,
    /// or one without `enabled = true`, leaves the mirror off.
    pub mirror_of: Option<String>,
    /// Free-disk floor for the mirror's volume, in GiB (ADR-062 ruling 6).
    ///
    /// Default: max(10, min(5% of the volume's capacity, 20)). Below the
    /// floor the copy pauses instead of writing on — never writing the
    /// disk full is a rule, not a best effort.
    pub min_free_gib: Option<f64>,
}

// -----------------------------------------------------------------------
// [mirror] (ADR-062 / LM-2).
// -----------------------------------------------------------------------

/// The `[mirror]` section parses alongside everything else, and one
/// config can carry destinations and a mirror naming one of them — the
/// shape every fleet machine will hold (ADR-062 D1).
#[test]
fn mirror_section_parses_alongside_destinations() {
    let cfg: Config = toml::from_str(
        r#"
[destinations.storagebox]
repo = "~/stash/repo"
key_file = "~/stash/key.json"

[mirror]
enabled = true
mirror_of = "storagebox"
min_free_gib = 12.5
"#,
    )
    .unwrap();
    let mirror = cfg.mirror.as_ref().expect("the [mirror] section parses");
    assert_eq!(mirror.enabled, Some(true));
    assert_eq!(mirror.mirror_of.as_deref(), Some("storagebox"));
    assert_eq!(mirror.min_free_gib, Some(12.5));
    assert!(
        cfg.destinations.contains_key("storagebox"),
        "the mirrored destination stays a normal destination row"
    );
}

/// Every key is optional exactly like the rest of the file: absent means
/// "this machine does not mirror / use the default floor", never a
/// silent number (the resolved defaults live in `mirror.rs`, at use
/// site, per the file's own convention).
#[test]
fn mirror_section_defaults_when_absent() {
    let cfg: Config = toml::from_str("").unwrap();
    assert!(cfg.mirror.is_none());

    let cfg: Config = toml::from_str("[mirror]\nenabled = true\n").unwrap();
    let mirror = cfg.mirror.as_ref().unwrap();
    assert_eq!(mirror.enabled, Some(true));
    assert_eq!(mirror.mirror_of, None);
    assert_eq!(mirror.min_free_gib, None);
}

/// The commented template stays parseable-empty with the mirror block
/// in it, and the block documents the default the code resolves.
#[test]
fn template_documents_the_mirror_and_stays_empty() {
    let cfg: Config =
        toml::from_str(DEFAULT_CONFIG_TEMPLATE).expect("the template must still parse");
    assert!(cfg.mirror.is_none());
    assert!(
        DEFAULT_CONFIG_TEMPLATE.contains("# [mirror]"),
        "the template's mirror block is present as comments"
    );
    assert!(
        DEFAULT_CONFIG_TEMPLATE.contains("mirror_of = \"storagebox\""),
        "the template names the mirror_of key"
    );
}

#[cfg(test)]
mod sources_edit_tests {
    use super::*;

    fn edit(raw: &str, edits: &[(&str, SourceChoice)]) -> (String, SourcesWrite) {
        let edits: Vec<(String, SourceChoice)> =
            edits.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        apply_source_edits(raw, &edits).unwrap()
    }

    #[test]
    fn appending_a_table_keeps_every_existing_byte() {
        let raw = "# my notes\nrustic_repo = \"/x\" # keep me\n\n[harness_roots]\ncodex = \"/c\"\n";
        let (out, write) = edit(raw, &[("claude-code", SourceChoice::On)]);
        assert!(out.starts_with(raw), "existing bytes must be a prefix");
        assert!(out.contains("[sources]\nclaude-code = \"on\"\n"));
        assert_eq!(write.changed.len(), 1);
        let cfg: Config = toml::from_str(&out).unwrap();
        assert_eq!(cfg.sources.unwrap()["claude-code"], SourceChoice::On);
    }

    #[test]
    fn updating_and_adding_inside_an_existing_table_keeps_comments_and_order() {
        let raw = "# top\n[sources]\n# why codex\ncodex = \"on\" # trailing\nzed = \"off\"\n\n# after\n[harness_roots]\ncursor = \"/c\"\n";
        let (out, write) = edit(
            raw,
            &[
                ("codex", SourceChoice::Off),
                ("zed", SourceChoice::Off),
                ("cursor", SourceChoice::On),
            ],
        );
        assert_eq!(
            out,
            "# top\n[sources]\n# why codex\ncodex = \"off\" # trailing\nzed = \"off\"\ncursor = \"on\"\n\n# after\n[harness_roots]\ncursor = \"/c\"\n"
        );
        assert_eq!(write.unchanged, vec!["zed".to_string()]);
        assert_eq!(
            write.changed[0],
            ("codex".to_string(), Some(SourceChoice::On))
        );
    }

    #[test]
    fn a_no_op_edit_does_not_touch_the_file() {
        let raw = "[sources]\ncodex = \"on\"\n";
        let (out, write) = edit(raw, &[("codex", SourceChoice::On)]);
        assert!(write.file_untouched);
        assert_eq!(out, raw);
    }

    #[test]
    fn crlf_files_stay_crlf() {
        let raw = "# c\r\n[sources]\r\ncodex = \"on\"\r\n";
        let (out, _) = edit(raw, &[("zed", SourceChoice::Off)]);
        assert_eq!(
            out,
            "# c\r\n[sources]\r\ncodex = \"on\"\r\nzed = \"off\"\r\n"
        );
        let (out, _) = edit("# c\r\n", &[("zed", SourceChoice::Off)]);
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "no bare LF: {out:?}"
        );
    }

    #[test]
    fn an_empty_table_header_gets_the_key_under_it() {
        let raw = "[sources]\n# nothing yet\n[harness_roots]\n";
        let (out, _) = edit(raw, &[("zed", SourceChoice::On)]);
        let cfg: Config = toml::from_str(&out).unwrap();
        assert_eq!(cfg.sources.unwrap()["zed"], SourceChoice::On);
        assert!(out.contains("# nothing yet"));
        assert!(out.ends_with("[harness_roots]\n"));
    }

    #[test]
    fn the_shipped_template_gains_a_table_and_still_parses() {
        let (out, _) = edit(DEFAULT_CONFIG_TEMPLATE, &[("codex", SourceChoice::On)]);
        assert!(out.starts_with(DEFAULT_CONFIG_TEMPLATE));
        let cfg: Config = toml::from_str(&out).unwrap();
        assert_eq!(cfg.sources.unwrap()["codex"], SourceChoice::On);
    }
}

#[cfg(test)]
mod stage_section_tests {
    use super::*;

    /// A path that is absolute on this platform; written in single quotes,
    /// where TOML leaves a backslash alone.
    const ABS: &str = if cfg!(windows) { r"C:\s" } else { "/tmp/s" };

    /// The file loads, the stage table is dropped, and this is why.
    fn refused(raw: &str) -> String {
        let cfg = Config::from_text(&format!("machine = \"m\"\n{raw}"))
            .expect("a bad [stage] must not make the file unusable");
        assert!(cfg.stage.is_none(), "{raw:?}");
        assert_eq!(cfg.machine.as_deref(), Some("m"), "the rest is in force");
        cfg.stage_error.expect("the reason is recorded")
    }

    fn splice(raw: &str, path: &str, choice: StageReclaimChoice) -> String {
        apply_stage_edits(raw, path, choice)
            .unwrap()
            .expect("an edit was expected")
    }

    fn reads(text: &str) -> StageSectionConfig {
        toml::from_str::<Config>(text.trim_start_matches('\u{feff}'))
            .unwrap()
            .stage
            .unwrap()
    }

    #[test]
    fn a_stage_table_parses_with_every_key() {
        let cfg = Config::from_text(&format!(
            "[stage]\npath = '{ABS}'\nreclaim = \"auto\"\nreclaim_every_days = 90\nwarn_over = \"1GiB\"\n"
        ))
        .unwrap();
        let stage = cfg.stage.unwrap();
        assert_eq!(stage.path.as_deref(), Some(ABS));
        assert_eq!(stage.reclaim, Some(StageReclaimChoice::Auto));
        assert_eq!(stage.reclaim_every_days, Some(90));
        assert_eq!(stage.warn_over.map(|v| v.bytes()), Some(1 << 30));
        assert!(Config::from_text("").unwrap().stage.is_none());
    }

    #[test]
    fn a_typo_or_unknown_value_drops_the_table_and_names_the_key() {
        assert!(refused("[stage]\nreclam = \"off\"\n").contains("stage.reclam"));
        assert!(refused("[stage]\nreclaim = \"Auto\"\n").contains("stage.reclaim"));
        assert!(refused("[stage]\nreclaim = true\n").contains("stage.reclaim"));
        assert!(refused("[stage]\nwarn_over = \"lots\"\n").contains("stage.warn_over"));
        assert!(refused("stage = 5\n").contains("[stage]"));
    }

    #[test]
    fn a_bad_stage_keeps_a_usable_path_and_never_keeps_a_bad_one() {
        let cfg = Config::from_text(&format!("[stage]\npath = '{ABS}'\noops = 1\n")).unwrap();
        assert_eq!(cfg.stage_error_path.as_deref(), Some(ABS));
        assert!(!cfg.stage_path_bad);
        for raw in [
            "[stage]\npath = \"relative/stage\"\n",
            "[stage]\npath = 3\n",
            "[stage]\npath = \"rel\"\nreclaim = \"no\"\n",
        ] {
            let cfg = Config::from_text(raw).unwrap();
            assert!(cfg.stage_path_bad, "{raw:?}");
            assert!(cfg.stage.is_none() && cfg.stage_error_path.is_none());
            assert!(cfg.stage_error.unwrap().contains("stage.path"));
        }
    }

    /// A Windows path pasted into double quotes is read and warned about in
    /// `[stage] path` exactly as in `[harness_roots]`, also beside a bad key.
    #[test]
    fn a_backslash_path_in_double_quotes_is_repaired_like_a_harness_root() {
        for raw in [
            "[stage]\npath = \"C:\\Users\\me\\stage\"\n",
            "[harness_roots]\ncodex = \"C:\\Users\\me\\codex\"\n",
            "[stage]\npath = \"C:\\Users\\me\\stage\"\noops = 1\n",
        ] {
            let cfg = Config::from_text(raw).unwrap();
            assert_eq!(
                cfg.source,
                ConfigSource::FileAfterWindowsPathRepair,
                "{raw}"
            );
            if raw.contains("[stage]") {
                // Only on Windows is that an absolute path.
                assert_eq!(cfg.stage_path_bad, !cfg!(windows), "{raw}");
            }
        }
    }

    #[test]
    fn a_bad_cache_beside_a_bad_stage_is_recovered_too_but_syntax_is_not() {
        let cfg = Config::from_text("[stage]\nx = 1\n[cache]\nmax_bytes = \"lots\"\n").unwrap();
        assert!(cfg.stage_error.is_some() && cfg.cache_error.is_some());
        assert!(Config::from_text("[stage]\nreclaim = \n").is_err());
    }

    #[test]
    fn reclaim_every_days_outside_the_band_names_the_key() {
        for bad in ["0", "91", "-1"] {
            let why = refused(&format!("[stage]\nreclaim_every_days = {bad}\n"));
            assert!(why.contains("stage.reclaim_every_days"), "{why}");
        }
        for good in ["1", "90"] {
            Config::from_text(&format!("[stage]\nreclaim_every_days = {good}\n")).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_tilde_path_is_expanded_on_load() {
        let cfg = Config::from_text("[stage]\npath = \"~/x/stage\"\n").unwrap();
        let path = cfg.stage.unwrap().path.unwrap();
        assert_eq!(Path::new(&path), home_dir().join("x/stage"));
    }

    #[test]
    fn appending_a_table_keeps_every_byte() {
        for raw in [
            "# mine\n[reclaim]\ndegrade_after_days = 3\n",
            "# mine\r\n[reclaim]\r\ndegrade_after_days = 3",
            "\u{feff}machine = \"m\"\n",
            DEFAULT_CONFIG_TEMPLATE,
        ] {
            let out = splice(raw, "/tmp/s", StageReclaimChoice::Off);
            assert!(out.starts_with(raw), "{raw:?}");
            assert_eq!(reads(&out).reclaim, Some(StageReclaimChoice::Off));
            if raw.contains("\r\n") {
                assert_eq!(out.matches('\n').count(), out.matches("\r\n").count());
            }
        }
    }

    #[test]
    fn only_the_two_values_change_inside_an_existing_table() {
        let raw = "\u{feff}# top\r\n[stage] # here\r\npath = \"/old\"   # p\r\nreclaim = 'off' # why\r\nreclaim_every_days = 3\r\n\r\n[cache]\r\n";
        let out = splice(raw, "/new", StageReclaimChoice::Auto);
        assert_eq!(
            out,
            raw.replace("\"/old\"", "\"/new\"")
                .replace("'off'", "\"auto\"")
        );
        assert!(apply_stage_edits(&out, "/new", StageReclaimChoice::Auto)
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_missing_key_is_inserted_in_a_table_at_eof_without_newline() {
        let raw = "[stage]\r\npath = \"/s\"";
        let out = splice(raw, "/s", StageReclaimChoice::Auto);
        assert_eq!(out, "[stage]\r\npath = \"/s\"\r\nreclaim = \"auto\"");
        let out = splice("[stage]", "/s", StageReclaimChoice::Auto);
        let stage = reads(&out);
        assert_eq!(stage.path.as_deref(), Some("/s"));
        assert_eq!(stage.reclaim, Some(StageReclaimChoice::Auto));
    }

    #[cfg(unix)]
    #[test]
    fn a_tilde_spelling_of_the_same_path_is_kept() {
        let full = home_dir().join("st").to_string_lossy().into_owned();
        let out = splice("[stage]\npath = \"~/st\"\n", &full, StageReclaimChoice::Off);
        assert_eq!(out, "[stage]\npath = \"~/st\"\nreclaim = \"off\"\n");
    }

    #[test]
    fn dotted_and_inline_stage_are_refused() {
        for raw in [
            "stage.reclaim = \"off\"\n",
            "stage = { reclaim = \"off\" }\n",
        ] {
            let why = apply_stage_edits(raw, "/s", StageReclaimChoice::Auto)
                .unwrap_err()
                .to_string();
            assert!(why.contains("[stage] table"), "{why}");
        }
    }
}
