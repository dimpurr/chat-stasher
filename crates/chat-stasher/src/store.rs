//! BackupStore — wrap `rustic_core` so a batch of sealed session shards is
//! moved into an append-only rustic repository.
//!
//! Rules fixed by spike measurements (see spike report, do not re-derive):
//!   * **Sealed shards, not chunking, is the incremental scheme.** A shard
//!     file is written once and never appended to again. Old shards keep their
//!     size+mtime so rustic's file-level parent match hits `files_unmodified`
//!     and the old files are never re-read (`data_added ≈ 0`).
//!   * **Paths are partitioned**: `sessions/<machine>/<session-id>/<bucket>/NNNNNN.jsonl`.
//!     Two machines can never claim the same path, so every machine's data is
//!     permanently addressable. The zero-padded sequence keeps lexicographic
//!     order equal to chronological order. The reader also accepts the legacy
//!     unbucketed `sessions/<machine>/<session-id>/NNNNNN.jsonl` layout.
//!   * **The chunker is left at rustic's default** (Rabin / 1 MiB) — the
//!     sealed-shard scheme does not depend on it.
//!   * **append_only is set at init time** — after the chunker is fixed, so the
//!     repository config is sealed from day one (`apply_config` is rejected in
//!     append-only repos, verified in spike A4).
//!   * **The snapshot `host` is pinned** to the same normalised machine name
//!     used for the path partition (`id::normalize_machine`), so a reinstall /
//!     rename cannot silently split one machine into several snapshot groups.
//!   * **Concurrency is a config knob, default ≤ 10.** rustic's read side fans
//!     out to ~CPU cores via rayon/pariter and knows nothing about a remote
//!     endpoint's connection limit; we cap it here so the limit exists before
//!     a remote backend is wired in (spike A4 bound the SFTP path via the
//!     backend `connections` option; locally we pin the global rayon pool,
//!     which backs `decrypt.rs`'s read fan-out).

pub use crate::opencode_records::BodyView;
use anyhow::{anyhow, Context};
use rayon::ThreadPoolBuilder;
use rustic_backend::BackendOptions;
use rustic_core::repofile::{MasterKey, NodeType, SnapshotFile};
use rustic_core::{
    BackupOptions, ConfigOptions, Credentials, FileType, IndexedFullStatus, KeyOptions,
    LocalSourceSaveOptions, LsOptions, NoProgressBars, ParentOptions, PathList, ProgressBars,
    Repository, RepositoryBackends, RepositoryOptions, SnapshotOptions, TimeOption,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Hard ceiling for concurrency handed to rustic.
///
/// Bounded by what a remote backend will accept (Hetzner Storage Box allows 10
/// simultaneous SFTP connections), not by anything we measured.
pub const MAX_CONNECTIONS: usize = 10;

/// Default concurrency handed to rustic.
///
/// Deliberately well below `MAX_CONNECTIONS`. D2 measured that `connections`
/// is not a free knob and does not buy speed: at `connections=10` a single
/// `read` opened a peak of 4 independent ssh ControlMasters (vs exactly 1 at
/// `connections=1`), while wall clock was 11.32 s vs 10.00 s — i.e. raising it
/// only adds masters that must later be reaped. The default is therefore a
/// measured trade-off, not the backend's limit.
pub const DEFAULT_CONNECTIONS: usize = 4;
/// Top-level directory inside the repository holding every machine's shards.
pub const SESSIONS_DIR: &str = "sessions";
/// Suffix used for every sealed shard file.
pub const SHARD_SUFFIX: &str = ".jsonl";
/// Default maximum number of sealed shards in one bucket.
///
/// G7 measured 20-shard buckets at 21,568 B fixed overhead on push 200 versus
/// 238,755 B when all shards shared one directory; the cap is therefore a
/// measured bound, not a filesystem limit.
pub const DEFAULT_SHARD_BUCKET_CAP: usize = 20;

/// The only production code paths allowed to create stage content.
///
/// The registry is deliberately kept next to the low-level stage writer: a
/// new writer must name itself here and provide its reconciliation hook before
/// it can call the writer API. The unit test below makes a missing hook a
/// visible failure instead of relying on a convention in a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageWriter {
    Collect,
    Ingest,
    Seal,
    /// `dest-init`: shards copied back from an *existing* destination because
    /// the local source no longer has them (ADR-013 difference set).
    Restore,
    /// ADR-055 D4: a raw platform export file archived byte-exact into the
    /// `export-files/` namespace, outside the session set.
    Export,
}

impl StageWriter {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Collect => "collect",
            Self::Ingest => "ingest",
            Self::Seal => "seal",
            Self::Restore => "restore",
            Self::Export => "export-file",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct StageWriterRegistration {
    pub writer: StageWriter,
    pub reconciliation_hook: Option<&'static str>,
}

pub const STAGE_WRITER_REGISTRY: &[StageWriterRegistration] = &[
    StageWriterRegistration {
        writer: StageWriter::Collect,
        reconciliation_hook: Some("collector cursor + stage shard audit"),
    },
    StageWriterRegistration {
        writer: StageWriter::Ingest,
        reconciliation_hook: Some("consumed file_sha256 audit"),
    },
    StageWriterRegistration {
        writer: StageWriter::Seal,
        reconciliation_hook: Some("stage-owned rename audit"),
    },
    StageWriterRegistration {
        writer: StageWriter::Restore,
        reconciliation_hook: Some("restored concat sha256 vs source destination"),
    },
    StageWriterRegistration {
        writer: StageWriter::Export,
        reconciliation_hook: Some("export-files content address vs export-files-v1.jsonl row"),
    },
];

/// Runtime guard used by each production writer before it mutates stage.
pub fn assert_stage_writer_audited(writer: StageWriter) -> anyhow::Result<()> {
    let Some(registration) = STAGE_WRITER_REGISTRY
        .iter()
        .find(|registration| registration.writer == writer)
    else {
        anyhow::bail!(
            "stage writer `{}` is not registered for reconciliation",
            writer.name()
        );
    };
    if registration.reconciliation_hook.is_none_or(str::is_empty) {
        anyhow::bail!(
            "stage writer `{}` has no reconciliation hook",
            writer.name()
        );
    }
    Ok(())
}

/// One field of a node, as the tree's own serialization spells it. An absent
/// field and a `null` one are different states and are printed differently.
fn render_json(value: Option<&serde_json::Value>) -> String {
    value.map_or_else(|| "(absent)".to_string(), serde_json::Value::to_string)
}

/// Everything BackupStore needs to reach a repository.
#[derive(Debug, Clone, Default)]
pub struct StoreConfig {
    /// Repository location. A plain path = local repo (this spike); the same
    /// slot later takes a backend string such as `opendal:sftp`.
    pub repo_root: String,
    /// Path of the persisted masterkey file (written on init, read on open).
    pub key_file: PathBuf,
    /// Concurrency handed to rustic, clamped into `1..=MAX_CONNECTIONS`.
    pub connections: usize,
    /// Extra backend options (e.g. `endpoint`/`user`/`key`/`root` for
    /// `opendal:sftp`). Forwarded verbatim to the backend; only keys the
    /// backend documents are honoured (unknown ones are ignored).
    pub options: BTreeMap<String, String>,
    /// Custom local metadata-cache root, forwarded as rustic's `cache_dir`.
    ///
    /// `None` follows rustic's per-machine default (`dirs::cache_dir()/rustic`,
    /// see [`rustic_cache_roots`]). Ignored when [`no_cache`](Self::no_cache)
    /// is set — rustic declares `cache_dir` and `no_cache` `conflicts_with`
    /// (rustic_core-0.12.0 `src/repository.rs:108`).
    pub cache_dir: Option<PathBuf>,
    /// Disable rustic's local metadata cache entirely (rustic `no_cache`).
    ///
    /// The cache holds snapshot / index / *tree* packs — metadata only, never
    /// the data packs — so disabling it loses no archive content; it only
    /// re-reads that metadata on every open instead of keeping it between runs.
    pub no_cache: bool,
}

impl StoreConfig {
    /// Clamp into the allowed range.
    ///
    /// Unset falls back to `DEFAULT_CONNECTIONS` (a measured trade-off);
    /// values above `MAX_CONNECTIONS` are capped (a hard backend ceiling).
    /// Raising it past the default is allowed but buys no measured speed.
    pub fn with_capped_connections(mut self, user_value: Option<usize>) -> Self {
        let n = user_value.unwrap_or(DEFAULT_CONNECTIONS);
        self.connections = n.clamp(1, MAX_CONNECTIONS);
        self
    }

    /// rustic's repository options for this config, honouring the cache knobs.
    ///
    /// The default is exactly rustic's own [`RepositoryOptions::default()`] —
    /// cache enabled, standard per-machine cache dir — so a config that never
    /// sets the new fields behaves byte-for-byte as it did when every caller
    /// passed the default directly. `no_cache` turns the cache off entirely;
    /// `cache_dir` redirects where it lives. When `no_cache` is set the custom
    /// dir is deliberately not forwarded: rustic declares the two
    /// `conflicts_with` (rustic_core-0.12.0 `src/repository.rs:108`), so under
    /// `no_cache` a `cache_dir` would be silently ignored anyway.
    pub fn repository_options(&self) -> RepositoryOptions {
        if self.no_cache {
            RepositoryOptions::default().no_cache(true)
        } else if let Some(dir) = &self.cache_dir {
            RepositoryOptions::default().cache_dir(dir.clone())
        } else {
            RepositoryOptions::default()
        }
    }
}

/// A sealed shard batch that was handed to (or read back from) the store.
#[derive(Debug, Clone)]
pub struct PushSummary {
    pub stage_shards: usize,
    pub files_new: u64,
    pub files_changed: u64,
    pub files_unmodified: u64,
    pub data_blobs: u64,
    pub data_added: u64,
    pub data_added_packed: u64,
    pub snapshots_in_repo: usize,
    /// Whether this push actually wrote a snapshot.
    ///
    /// `false` only when the caller asked for an unchanged tree not to be
    /// published ([`BackupStore::push_only_if_changed`]) and the repository
    /// already held one equal to what the stage would produce. The rest of the
    /// summary is still filled in: it describes the comparison that was made,
    /// not a snapshot that was written.
    pub snapshot_written: bool,
    pub snapshot_host: String,
    pub repo_was_init: bool,
    /// Packs the backend held that no index file named, and what this push's
    /// open did about them. `None` means the repository was created by this
    /// push (a fresh repository has no packs at all).
    pub orphans: Option<crate::orphans::OrphanOutcome>,
    /// What this push did about naming the packs its open verified in a new
    /// index file. `None` when there was nothing to name — no adoption
    /// happened, or the repository was created by this push — so the healthy
    /// and the refused case both stay silent where the earlier behaviour was
    /// silent. Named/NotWritten say what the push connection wrote (W1066).
    pub persisted: Option<crate::orphans::PersistOutcome>,
}

/// BackupStore: owns repository open/init, push, and read-back.
///
/// Every operation opens the repository fresh (spike A5: a fresh open re-reads
/// the index, which is what makes the dedup semantics of a later push correct).
pub struct BackupStore {
    pub cfg: StoreConfig,
    /// Normalised machine name — used for both the path partition *and* the
    /// snapshot `host`.
    pub machine: String,
    /// The body cache this store serves conversation-body reads from, when the
    /// operation is allowed to use one (ADR-034). `None` is the default, the
    /// whole-cache-off case, and every bulk operation alike — see
    /// [`BackupStore::with_body_cache`].
    body_cache: Option<std::sync::Arc<crate::body_cache::BodyCache>>,
    /// The per-destination snapshot session cache this store's searches read
    /// from (SRCH-1b). `None` is the default and the whole-cache-off case — see
    /// [`BackupStore::with_snapshot_cache`].
    snapshot_cache: Option<std::sync::Arc<crate::snapshot_cache::SnapshotCache>>,
    /// The mirror-first read seam (ADR-062 D3 / LM-3): when set, this store's
    /// reads take the local mirror of the destination before the remote, file
    /// by file, falling back to the remote per missing file. `None` is the
    /// default, the every-store-before-LM-3 shape — and the guarantee
    /// `verify` keeps for good (a copy may never certify itself, so its
    /// store is built without this and its reads stay remote).
    mirror_reads: Option<std::sync::Arc<crate::mirror_read::MirrorReads>>,
    /// The offline mirror seam (W1053 `--offline`): set together with
    /// `mirror_reads` by [`BackupStore::with_offline_mirror`], and never
    /// otherwise — a store with this flag never constructs the declared
    /// repository's backend at all ([`BackupStore::backends`] builds the
    /// mirror's local backend alone), so no run through it can open a
    /// remote connection, and every file its reads need must be on the
    /// copy or in a local cache or the read refuses.
    offline_mirror: bool,
    /// How this store joins a session's shards: collapse unbound byte-identical
    /// replay shards by default, while retaining exact sequence-bound captured
    /// duplicates; or hand back every shard. See [`DuplicateShardPolicy`].
    shard_policy: DuplicateShardPolicy,
    /// Packs no index names that this command has already verified, shared with
    /// [`BackupStore::owned_twin`], so no reader downloads one twice.
    verified_packs: std::sync::Arc<crate::orphans::VerifiedCache>,
}

impl BackupStore {
    /// Best-effort cap on rustic's parallel fan-out right before any repository
    /// operation: pins the rayon global pool (used by `decrypt.rs` stream_list)
    /// to `connections`. Once another part of the process built a bigger pool
    /// this is a no-op — the hard bound lives at the backend layer.
    fn limit_parallelism(connections: usize) {
        #[allow(
            clippy::let_underscore_must_use,
            reason = "Rayon's global pool is intentionally best-effort because another initializer may already own it."
        )]
        let _ = ThreadPoolBuilder::new()
            .num_threads(connections)
            .build_global();
    }

    pub fn new(cfg: StoreConfig, machine: String) -> Self {
        Self::limit_parallelism(cfg.connections);
        BackupStore {
            cfg,
            machine,
            body_cache: None,
            snapshot_cache: None,
            mirror_reads: None,
            offline_mirror: false,
            shard_policy: DuplicateShardPolicy::Collapse,
            verified_packs: std::sync::Arc::default(),
        }
    }

    /// Construct a store for operations that inspect repository metadata across
    /// every machine and never select a local partition. The empty field is an
    /// internal sentinel, not a machine name; partition-aware methods remain
    /// available only through [`BackupStore::new`].
    pub fn for_metadata_query(cfg: StoreConfig) -> Self {
        Self::limit_parallelism(cfg.connections);
        BackupStore {
            cfg,
            machine: String::new(),
            body_cache: None,
            snapshot_cache: None,
            mirror_reads: None,
            offline_mirror: false,
            shard_policy: DuplicateShardPolicy::Collapse,
            verified_packs: std::sync::Arc::default(),
        }
    }

    /// Set how this store joins a session's shards (default
    /// [`DuplicateShardPolicy::Collapse`]).
    ///
    /// The opt-out exists because unbound collapse is a *reader* decision applied
    /// to bytes that are still, and always will be, on the destination. Selecting
    /// [`DuplicateShardPolicy::KeepAll`] shows every stored shard, so an operator
    /// can see exactly what a collapse dropped. It changes no bytes anywhere.
    pub fn with_shard_policy(mut self, policy: DuplicateShardPolicy) -> Self {
        self.shard_policy = policy;
        self
    }

    /// The shard-joining policy this store reads with.
    pub fn shard_policy(&self) -> DuplicateShardPolicy {
        self.shard_policy
    }

    /// Serve this store's conversation-body reads from `cache` (ADR-034).
    ///
    /// Deliberately a per-store decision rather than a global setting, because
    /// whether a run may use the cache is a property of the *operation*: a
    /// single-session read may fill it, while `export`, `verify`, `dest-init`
    /// and `read --all-machines` are bulk work whose whole point is to be
    /// independent of what happens to be cached. `verify` in particular reads
    /// to prove the **remote** is intact, and a cache answering for the remote
    /// would move the verdict onto the wrong disk.
    ///
    /// Callers pass [`crate::body_cache::for_operation`]; the default (no call)
    /// is `None`, which is also what a store built for bulk work keeps.
    pub fn with_body_cache(
        mut self,
        cache: Option<std::sync::Arc<crate::body_cache::BodyCache>>,
    ) -> Self {
        self.body_cache = cache;
        self
    }

    /// The cache this store would serve body reads from, if any.
    pub fn body_cache(&self) -> Option<&std::sync::Arc<crate::body_cache::BodyCache>> {
        self.body_cache.as_ref()
    }

    /// Serve this store's searches from `cache` (SRCH-1b).
    ///
    /// Like [`BackupStore::with_body_cache`], a per-store decision rather than
    /// a global one: whether a run may use the cache is a property of the
    /// operation. Unlike the body cache it is not a correctness question — a
    /// snapshot cache entry can only ever reproduce the tree walk that wrote it
    /// — but the same discipline is kept, so a caller has to say when it wants
    /// one instead of a test or a bulk job silently inheriting a directory on
    /// the developer's own machine.
    ///
    /// The default (no call) is `None`: an uncached search, which is the run
    /// this tool had before SRCH-1b and the one every existing test still
    /// exercises. Callers pass [`crate::snapshot_cache::SnapshotCache::for_identity`].
    pub fn with_snapshot_cache(
        mut self,
        cache: Option<std::sync::Arc<crate::snapshot_cache::SnapshotCache>>,
    ) -> Self {
        self.snapshot_cache = cache;
        self
    }

    /// The snapshot cache this store's searches would read from, if any.
    pub fn snapshot_cache(&self) -> Option<&std::sync::Arc<crate::snapshot_cache::SnapshotCache>> {
        self.snapshot_cache.as_ref()
    }

    /// Serve this store's reads from the local mirror first, when it has the
    /// file (ADR-062 D3 / LM-3).
    ///
    /// Deliberately a per-store decision, exactly like [`Self::with_body_cache`],
    /// and for the same reason with an ADR behind it: **`verify` never gets
    /// one** — it asks the remote so a copy may never certify itself (47
    /// §5.5) — and neither do the write paths, which read exactly the
    /// repository they write. The readers ADR-062 D3 names — `read` /
    /// `search` / `ui` / index rebuild / `export` — attach one when the
    /// configuration owns a usable mirror of this destination
    /// ([`crate::mirror_read::decide`]); a store built without this call
    /// keeps its pre-LM-3 reads bit for bit.
    ///
    /// Ruling 7 rides in the combination: with a mirror set, the body cache
    /// is installed **inside** the mirror seam rather than around it, so
    /// mirror-served bytes never enter the cache and remote-fallback bytes
    /// still do.
    pub fn with_mirror_reads(
        mut self,
        mirror: Option<std::sync::Arc<crate::mirror_read::MirrorReads>>,
    ) -> Self {
        self.mirror_reads = mirror;
        self
    }

    /// The mirror seam this store reads through, if any.
    pub fn mirror_reads(&self) -> Option<&std::sync::Arc<crate::mirror_read::MirrorReads>> {
        self.mirror_reads.as_ref()
    }

    /// Serve this store's reads from the local mirror **only** (W1053
    /// `--offline`): the destination's backend is never constructed, so a
    /// store built this way cannot open a remote connection at all — every
    /// read answers from the mirror copy, the body cache, or rustic's local
    /// metadata cache, and a file none of them holds is the refusal the
    /// caller words in the "did not finish" family (`3`), never an empty
    /// answer.
    ///
    /// The mirror handle is the same [`MirrorReads`] a serving store
    /// attaches online ([`crate::mirror_read::decide`] produced it), so the
    /// counters the run moves reach the same served line the online report
    /// prints — reworded for a run whose remote leg is structurally zero.
    /// Distinguishing an offline store from an online mirror-first one by
    /// a flag rather than a different type is what keeps every read path
    /// below it unchanged: the walk, the decode and the readers never
    /// learn which seam answered them.
    ///
    /// `verify` may take it too, and that is not the mirror seam ADR-062
    /// D3 keeps off `verify`: this flag services an explicit
    /// `verify --offline`, whose verdict certifies the copy by name (the
    /// same stance `mirror_copy` detection words for `verify --repo <the
    /// copy>`, 47 §5.5) — an online `verify` is still built without a
    /// mirror and still never consults the copy.
    pub fn with_offline_mirror(
        mut self,
        mirror: std::sync::Arc<crate::mirror_read::MirrorReads>,
    ) -> Self {
        self.mirror_reads = Some(mirror);
        self.offline_mirror = true;
        self
    }

    /// Whether this store serves reads from the local mirror only (W1053):
    /// the callers that word offline absences — an offline walk cannot
    /// claim proof of absence the way an online one can, because the
    /// remote may hold a snapshot the copy does not — key on this instead
    /// of re-deriving it from the seams.
    pub fn is_offline_mirror(&self) -> bool {
        self.offline_mirror
    }

    /// The mirrored destination's name, for an offline store's verdict
    /// wording (W1053). Private on purpose: `with_offline_mirror` is the
    /// only way to set the flag and it carries the handle, so an offline
    /// store always knows whose copy it reads — the `unreachable` branch
    /// is a construction bug rather than a default, because an empty
    /// name here would surface in user-facing refusal sentences.
    fn offline_mirror_of(&self) -> &str {
        match &self.mirror_reads {
            Some(reads) => &reads.mirror_of,
            None => std::unreachable!(
                "an offline store is built only by `with_offline_mirror`, which carries the \
                 mirror's name"
            ),
        }
    }

    /// An owned twin of this store: the same configuration values and the same
    /// cache/mirror handles (shared [`std::sync::Arc`]s, so every counter the
    /// twin moves shows up here too) — one store for a worker thread the run
    /// may have to abandon (W1052's detached deadline workers cannot borrow
    /// this one, and a wedged worker must not take the only store with it).
    ///
    /// Every field is either copied, cloned or `Arc`-cloned in; nothing is
    /// opened or dialed here — a twin opens backends exactly when the store
    /// it came from does, at the first operation.
    pub fn owned_twin(&self) -> Self {
        BackupStore {
            cfg: self.cfg.clone(),
            machine: self.machine.clone(),
            body_cache: self.body_cache.clone(),
            snapshot_cache: self.snapshot_cache.clone(),
            mirror_reads: self.mirror_reads.clone(),
            offline_mirror: self.offline_mirror,
            shard_policy: self.shard_policy,
            verified_packs: std::sync::Arc::clone(&self.verified_packs),
        }
    }

    /// Build the backend handles.
    ///
    /// Local paths use rustic_backend's `LocalBackend` directly. When a remote
    /// backend string (`opendal:sftp`) is later configured, the proven A4
    /// wiring applies the connections cap as the backend `connections` option
    /// (`ConcurrentLimitLayer`).
    pub fn backends(&self) -> anyhow::Result<RepositoryBackends> {
        // W1053 `--offline`: the declared repository's options are never
        // turned into a backend at all — this branch returns before
        // `to_backends()` sees `repo_root`, so no opendal operator is
        // built, no ssh master is spawned and no socket can open, however
        // the destination is spelled. The mirror's own local backend is
        // the whole stack, with the body cache inside it exactly as the
        // online mirror seam holds it (ruling 7: the copy's bytes never
        // enter the cache).
        if self.offline_mirror {
            let Some(mirror) = &self.mirror_reads else {
                anyhow::bail!(
                    "an offline store was built without a mirror to serve from — this is a \
                     construction bug, not a state a command can run in"
                );
            };
            let repository = crate::mirror_read::OfflineMirrorBackend::wrap(
                std::sync::Arc::clone(mirror),
                self.body_cache.clone(),
                self.cfg.repo_root.clone(),
            )?;
            return Ok(RepositoryBackends::new(repository, None));
        }
        let mut opts = BackendOptions::default().repository(self.cfg.repo_root.as_str());
        if self.cfg.repo_root.starts_with("opendal:") || self.cfg.repo_root.starts_with("rest:") {
            // Built by `StoreConfig::backend_options`, which is defined at the
            // end of this file so that introducing it moved no cited line; the
            // destination values are preserved, with a connections default
            // and filesystem atomic staging added when not explicitly supplied.
            opts = opts.options(self.cfg.backend_options());
        }
        let backends = opts.to_backends().context("build backend options")?;
        // ADR-063 D1: on the SFTP and local-directory families a pack upload
        // is written under a tmp name, verified and renamed. The wrapper is
        // lazy (no second connection until the first pack write) and sits
        // below every read seam, so reads are untouched.
        let backends = RepositoryBackends::new(
            crate::atomic_pack::AtomicPackBackend::wrap(backends.repository(), &self.cfg),
            backends.repo_hot(),
        );
        // The read seam, outermost first: ADR-062 D3's mirror-first reads
        // (LM-3) hold the body cache inside them when a mirror is attached,
        // because ruling 7 keys on provenance — a cache wrapped *around* a
        // mirror seam would store exactly the mirror bytes the ruling keeps
        // out. With no mirror attached, the stack is unchanged from ADR-034:
        // the body cache sits *below* rustic, wrapped over the backend
        // handles themselves.
        if let Some(mirror) = &self.mirror_reads {
            let repository = crate::mirror_read::MirrorFirstBackend::wrap(
                backends.repository(),
                std::sync::Arc::clone(mirror),
                self.body_cache.clone(),
            )?;
            let hot = match backends.repo_hot() {
                Some(hot) => Some(crate::mirror_read::MirrorFirstBackend::wrap(
                    hot,
                    std::sync::Arc::clone(mirror),
                    self.body_cache.clone(),
                )?),
                None => None,
            };
            return Ok(RepositoryBackends::new(repository, hot));
        }
        // ADR-034: the body cache sits *below* rustic, as a wrapper over the
        // backend handles — the only seam where a conversation body can be
        // observed as the remote's own ciphertext. `rustic_backend` hands back
        // `Arc<dyn WriteBackend>`, so this needs no fork: the wrapper delegates
        // every non-body operation unchanged.
        #[cfg(test)]
        let backends = crate::proofread::tests::slow(backends);
        let Some(cache) = &self.body_cache else {
            return Ok(backends);
        };
        Ok(RepositoryBackends::new(
            crate::body_cache::BodyCacheBackend::wrap(backends.repository(), Some(cache.clone())),
            backends
                .repo_hot()
                .map(|hot| crate::body_cache::BodyCacheBackend::wrap(hot, Some(cache.clone()))),
        ))
    }

    fn repo_exists(&self, backends: &RepositoryBackends) -> anyhow::Result<bool> {
        Ok(!backends.repository().list(FileType::Config)?.is_empty())
    }

    /// Whether the configured repository has been initialised.
    pub fn repository_exists(&self) -> anyhow::Result<bool> {
        let backends = self.backends()?;
        self.repo_exists(&backends)
    }

    /// Open the repo if present, otherwise init it fresh.
    ///
    /// `append_only` is applied at init only — after the chunker (here the
    /// default) is fixed, so the config is sealed from day one.
    pub fn open_or_init(
        &self,
        mk: &MasterKey,
    ) -> anyhow::Result<(Repository<IndexedFullStatus>, bool)> {
        self.open_or_init_with_progress(mk, NoProgressBars {})
            .map(|(r, init, _, _)| (r, init))
    }

    /// Open an existing repository and build its index, reaching the packs no
    /// index file names (see [`crate::orphans`]).
    ///
    /// Every read path goes through here. For a repository whose index and
    /// backend agree — every healthy one — this is the plain `to_indexed()` open
    /// and nothing else. It differs only when the backend holds a pack no index
    /// file names, which is the state a killed push leaves behind: then the
    /// index is rebuilt with those packs reachable, which is what lets a read of
    /// a snapshot written after such a push resolve its content at all. The
    /// second element is what that open did, for callers that report it — a
    /// refusal is a real state, not a detail.
    pub fn open_indexed(
        &self,
        mk: &MasterKey,
    ) -> anyhow::Result<(Repository<IndexedFullStatus>, crate::orphans::OrphanOutcome)> {
        let backends = self.backends()?;
        crate::orphans::open_adopting(&self.cfg, &backends, mk)
    }

    /// Packs no index file names that nothing in this command has verified, as
    /// `(count, backend bytes)`. A reader does not open them unless a snapshot
    /// needs one, so a command that certifies the archive has to name them.
    ///
    /// # Errors
    ///
    /// If the repository cannot be opened, listed or its index files read: the
    /// count is then unknown, not zero.
    pub fn unexamined_packs(&self, mk: &MasterKey) -> anyhow::Result<(usize, u64)> {
        let backends = self.backends()?;
        let repo = crate::orphans::open_for_survey(&self.cfg, &backends, mk)?;
        let report = crate::orphans::survey(&repo, &backends)?;
        let known = self
            .verified_packs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(report
            .unindexed
            .iter()
            .filter(|(hex, _)| !known.contains_key(hex))
            .fold((0, 0), |(n, total), (_, bytes)| (n + 1, total + bytes)))
    }

    /// Run a reader over the archive: [`crate::orphans::read_adopting_lazily`]
    /// with this store's configuration. `attempt` may run twice.
    ///
    /// # Errors
    ///
    /// As [`crate::orphans::read_adopting_lazily`].
    pub fn read_lazily<T>(
        &self,
        backends: &RepositoryBackends,
        mk: &MasterKey,
        what: &'static str,
        attempt: impl FnMut(
            &Repository<IndexedFullStatus>,
            &crate::orphans::IndexMiss,
        ) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        crate::orphans::read_adopting_lazily(
            &self.cfg,
            backends,
            mk,
            &self.verified_packs,
            what,
            attempt,
        )
    }

    /// Like [`BackupStore::open_or_init`], but the freshly created repository
    /// carries a caller-supplied [`ProgressBars`] so a `push` can observe the
    /// backup as it runs. All other call sites keep the silent
    /// `NoProgressBars` default.
    ///
    /// The third element is what the open found out about packs the index files
    /// do not name, and what it did about them; a repository this call creates
    /// has none, and reports `None`. The fourth is the backend handles the
    /// open built and is what a push re-uses for its own post-backup writes
    /// (the persist step) instead of dialing the destination a second time.
    fn open_or_init_with_progress<P: ProgressBars>(
        &self,
        mk: &MasterKey,
        pb: P,
    ) -> anyhow::Result<(
        Repository<IndexedFullStatus>,
        bool,
        Option<crate::orphans::OrphanOutcome>,
        RepositoryBackends,
    )> {
        let backends = self.backends()?;
        let repo = Repository::new_with_progress(&self.cfg.repository_options(), &backends, pb)?;
        let creds = Credentials::Masterkey(mk.clone());
        if self.repo_exists(&backends)? {
            let opened = repo.open(&creds).context("open existing repository")?;
            let (r, outcome) = crate::orphans::index_adopting(opened, &backends, mk)?;
            Ok((r, false, Some(outcome), backends))
        } else {
            let config_opts = ConfigOptions::default().set_append_only(true);
            let r = repo
                .init(&creds, &KeyOptions::default(), &config_opts)
                .context("init new repository")?
                .to_indexed()
                .context("index new repository")?;
            Ok((r, true, None, backends))
        }
    }

    /// Push the whole stage tree (`sessions/<machine>/<id>/NNNNNN.jsonl`) into
    /// a fresh snapshot. The stage root must already hold only sealed shards.
    pub fn push(&self, stage_root: &Path, mk: &MasterKey) -> anyhow::Result<PushSummary> {
        self.push_with(stage_root, mk, false, None)
    }

    /// Push, but let the repository decline to write the snapshot when its tree
    /// is identical to the one this machine's newest snapshot there already
    /// holds — "the destination already holds what would be published".
    ///
    /// This is the destination-side counterpart of the check `run-once` makes
    /// before it calls [`BackupStore::push`]: `push_only_if_changed` decides
    /// *whether a push is attempted*, and this decides whether one that was
    /// attempted has anything to record. Only `dest-init` uses it, because only
    /// `dest-init` can be re-run over a stage it already published: an explicit
    /// `push` is a request to record the stage as it stands, and `run-once`'s
    /// stage-side check cannot see that a *new* destination already holds the
    /// content (a fresh destination is also one where the pass wrote nothing).
    ///
    /// The comparison is rustic's own — the same content-addressing that
    /// decides "modified" everywhere else — so it covers every byte of the
    /// stage, session shards and machine metadata alike, and it is made against
    /// the snapshot group the parent search uses (this machine, the stage path).
    pub fn push_only_if_changed(
        &self,
        stage_root: &Path,
        mk: &MasterKey,
    ) -> anyhow::Result<PushSummary> {
        self.push_with(stage_root, mk, true, None)
    }

    /// Push with a stage-shard count already taken by the caller (run-once's
    /// collect-time audit). The count is reused only while its freshness token
    /// still matches the stage; otherwise it is retaken here, so a shard
    /// written between the caller's count and this backup is never omitted.
    pub fn push_with_count(
        &self,
        stage_root: &Path,
        mk: &MasterKey,
        counted: Option<&CountedStageShards>,
    ) -> anyhow::Result<PushSummary> {
        self.push_with(stage_root, mk, false, counted)
    }

    fn push_with(
        &self,
        stage_root: &Path,
        mk: &MasterKey,
        skip_if_unchanged: bool,
        counted: Option<&CountedStageShards>,
    ) -> anyhow::Result<PushSummary> {
        // This must run before opening or backing up the repository. A stage
        // assembled for machine A must never be snapshotted as machine B.
        validate_stage_machines(stage_root, &self.machine)?;
        // A count the caller took at collection time is reused only while the
        // stage tree still matches its freshness token; a mismatch means files
        // were written or removed since, and the count must be retaken so the
        // empty-stage guard below and the progress total stay honest.
        let stage_shards = match counted.and_then(|c| c.fresh_count(stage_root)) {
            Some(count) => count,
            None => sealed_shard_count(stage_root)?,
        };
        // This guard used to refuse any shard-less stage: while readers looked only at the
        // newest snapshot per machine, an empty snapshot made the machine look as if it
        // held nothing. ADR-021 made those readers cumulative, so the guard now refuses
        // only when the stage holds neither sealed shards nor machine metadata (ADR-022).
        // A machine-log generation counts as content too (ADR-053 D4): a
        // machine whose only captured product is its harness input log is not
        // an empty stage, and refusing here would silently drop it.
        if stage_shards == 0
            && !crate::metahash::has_meta_files(stage_root, &self.machine)?
            && !crate::metahash::has_machine_log_files(stage_root, &self.machine)?
        {
            anyhow::bail!(
                "refusing empty snapshot: stage contains no sealed shards; collect or restore the stage first"
            );
        }
        // Live progress for what is usually the longest phase of a push. The
        // reporter is driven by rustic's byte-level callbacks; `stage_shards`
        // is already counted above and gives the `shards=N/total` scale.
        let push_progress =
            std::sync::Arc::new(crate::push_progress::PushProgress::new(stage_shards as u64));
        let (r, init, orphans, backends) = self.open_or_init_with_progress(
            mk,
            crate::push_progress::PushProgressBars::new(push_progress),
        )?;
        let snap_opt = SnapshotOptions::default().host(self.machine.clone());
        let snap = snap_opt.to_snapshot().context("build snapshot opts")?;
        let source = PathList::from_string(
            stage_root
                .canonicalize()
                .context("canonicalize stage root")?
                .to_str()
                .ok_or_else(|| anyhow!("stage root is not valid utf-8"))?,
        )
        .context("parse stage root")?
        .sanitize()
        .context("sanitize stage root")?;
        // The node metadata policy, in both halves. The parent options say which
        // fields may differ without a file counting as changed; the save options
        // say which fields the node stores at all. Both are needed, because a
        // field the comparison is told to ignore while the node still carries it
        // leaves the tree's bytes resting on a value this project has declared
        // irrelevant: Windows reports a file's creation time as `ctime`, and a
        // directory's times are the times of the writes into it, so neither of
        // them is content — and a stored value that moves on its own re-serializes
        // the tree carrying it, and every tree above it, on every push, with
        // nothing else changed. What makes a directory part of the archive is the
        // tree it holds, so dropping its times drops nothing the comparison uses,
        // while a file's mtime — what change detection reads — is untouched.
        // `docs-dev/node-metadata.md` records both measured cases and why each
        // field is dropped rather than pinned to the mtime the comparison reads.
        let build_opts = BackupOptions::default()
            .ignore_save_opts(
                LocalSourceSaveOptions::default()
                    .set_atime(TimeOption::Mtime)
                    .set_ctime(TimeOption::No)
                    .set_dir_times(TimeOption::No),
            )
            .parent_opts(
                ParentOptions::default()
                    .ignore_ctime(true)
                    .ignore_inode(true)
                    .skip_if_unchanged(skip_if_unchanged),
            );
        // W1077: the index file naming the adopted packs is published BEFORE
        // the snapshot. A snapshot that reuses a stranded pack reaches trees
        // only that pack holds, so a kill after the snapshot and before the
        // naming file left a snapshot no index could resolve. The gate runs
        // after the backup's own data, trees and index are written and
        // strictly before the snapshot file is, and a pack set it cannot name
        // fails the push with no snapshot written. The push cannot drop the
        // adoption and re-upload instead: the backup has already deduplicated
        // against the adopted packs, so the next push re-verifies and retries.
        // The write is a pure append gated by a pre-write survey (see
        // `orphans::persist_verified`).
        let verified: &[rustic_core::repofile::IndexPack] = orphans
            .as_ref()
            .map_or(&[], |outcome| outcome.verified.as_slice());
        let gate_outcome: std::cell::RefCell<Option<crate::orphans::PersistOutcome>> =
            std::cell::RefCell::new(None);
        let gate = || -> rustic_core::RusticResult<()> {
            // Only an open that verified packs has anything to name: a
            // refusal, a plain index or an all-debris survey names nothing.
            if verified.is_empty() {
                return Ok(());
            }
            let outcome = crate::orphans::persist_verified(&r, &backends, verified);
            let covered = outcome.covers_dependency();
            let reason = match &outcome {
                crate::orphans::PersistOutcome::NotWritten { why } => why.clone(),
                crate::orphans::PersistOutcome::Named { .. }
                | crate::orphans::PersistOutcome::AlreadyNamed { .. } => String::new(),
            };
            gate_outcome.replace(Some(outcome));
            if covered {
                Ok(())
            } else {
                Err(rustic_core::RusticError::new(
                    rustic_core::ErrorKind::Repository,
                    "no snapshot was written: the stranded packs this push reused could not be \
                     named in an index file first ({why}); the next push verifies them again \
                     and retries",
                )
                .attach_context("why", reason))
            }
        };
        let snap = r
            .backup_before_snapshot(&build_opts, &source, snap, &gate)
            .context("run rustic backup")
            .map_err(|error| self.explain_short_files(error))?;

        let snaps = r
            .get_all_snapshots()
            .context("list snapshots")
            .map_err(|error| self.explain_short_files(error))?;
        // A skipped snapshot is never written, so it keeps the id `to_snapshot`
        // gave it and appears in no listing. Asking the listing whether it
        // holds the snapshot we were handed is a read of the repository's own
        // answer, not a flag this function sets from its own intent.
        let snapshot_written = snaps.iter().any(|stored| stored.id == snap.id);
        // The gate did not run when no snapshot was going to be written (the
        // tree was identical to the parent's), so nothing depends on the
        // adopted packs; naming them is then the W1066 housekeeping that stops
        // the next open from re-reading them, and a failure to write it only
        // leaves them unindexed on disk, as every earlier push did.
        let persisted = gate_outcome.take().or_else(|| {
            (!verified.is_empty())
                .then(|| crate::orphans::persist_verified(&r, &backends, verified))
        });
        // ADR-063 D3 / ruling 2: this push connection is the only place
        // tmp debris is ever deleted.
        self.sweep_tmp_debris();
        let summary = snap
            .summary
            .as_ref()
            .ok_or_else(|| anyhow!("backup returned no summary"))?;
        Ok(PushSummary {
            stage_shards,
            files_new: summary.files_new,
            files_changed: summary.files_changed,
            files_unmodified: summary.files_unmodified,
            data_blobs: summary.data_blobs,
            data_added: summary.data_added,
            data_added_packed: summary.data_added_packed,
            snapshots_in_repo: snaps.len(),
            snapshot_written,
            snapshot_host: snap.hostname.clone(),
            repo_was_init: init,
            orphans,
            persisted,
        })
    }

    /// What the newest snapshot for this store's machine stored differently
    /// from the one before it, node by node and field by field.
    ///
    /// A tree is rewritten when the *bytes* of one of its nodes move, and the
    /// only thing that re-serializes a tree on an untouched stage is a stored
    /// field that moved on its own. The push summary counts files, so it
    /// cannot name that field, and a node's bytes come from the serialization
    /// of every field it has — including ones no counter separates. This
    /// walks both snapshots through `rustic_core`, and for every node present
    /// in one and not the other, or whose serialization differs, prints each
    /// field that changed. Comparing the *serialized* form is deliberate: a
    /// field this report does not know to look for cannot hide, and the
    /// `subtree` entry it prints is the child tree id whose change is what
    /// carried the churn up through the trees above it.
    ///
    /// Diagnostics, not a hot path: it decodes every tree of both snapshots.
    /// `crate::store`'s no-op-push tests call it when a push that uploaded no
    /// content still added tree bytes, which is the state a platform's
    /// metadata quirks produce and no other output distinguishes.
    pub fn node_metadata_diff(&self, mk: &MasterKey) -> anyhow::Result<String> {
        let (repo, _adoption) = self
            .open_indexed(mk)
            .context("open repository for the node metadata diff")?;
        let mut snaps: Vec<SnapshotFile> = repo
            .get_all_snapshots()
            .context("list snapshots for the node metadata diff")
            .map_err(|error| self.explain_short_files(error))?
            .into_iter()
            .filter(|snap| snap.hostname == self.machine)
            .collect();
        snaps.sort();
        let (old, new) = match snaps.as_slice() {
            [.., old, new] => (old.clone(), new.clone()),
            other => {
                return Ok(format!(
                    "node metadata diff: {} snapshot(s) for {} - nothing to compare\n",
                    other.len(),
                    self.machine
                ));
            }
        };
        let old_nodes = self.snapshot_nodes(&repo, &old)?;
        let new_nodes = self.snapshot_nodes(&repo, &new)?;

        let mut report = format!(
            "node metadata diff: {} snapshot {} (tree {}) -> snapshot {} (tree {})\n  \
             nodes: old={} new={}\n",
            self.machine,
            old.id,
            old.tree,
            new.id,
            new.tree,
            old_nodes.len(),
            new_nodes.len()
        );
        let mut changed = 0usize;
        let mut paths: BTreeSet<&String> = old_nodes.keys().collect();
        paths.extend(new_nodes.keys());
        for path in paths {
            match (old_nodes.get(path), new_nodes.get(path)) {
                (Some(before), Some(after)) if before == after => {}
                (Some(before), Some(after)) => {
                    changed += 1;
                    report.push_str(&format!("  changed: {path}\n"));
                    let mut fields: BTreeSet<&String> = before
                        .as_object()
                        .map_or_else(BTreeSet::new, |object| object.keys().collect());
                    if let Some(object) = after.as_object() {
                        fields.extend(object.keys());
                    }
                    for field in fields {
                        let was = before.get(field);
                        let now = after.get(field);
                        if was != now {
                            report.push_str(&format!(
                                "    {field}: {} -> {}\n",
                                render_json(was),
                                render_json(now)
                            ));
                        }
                    }
                }
                (Some(before), None) => {
                    changed += 1;
                    report.push_str(&format!(
                        "  removed: {path} (was {})\n",
                        render_json(Some(before))
                    ));
                }
                (None, Some(after)) => {
                    changed += 1;
                    report.push_str(&format!(
                        "  added:   {path} (now {})\n",
                        render_json(Some(after))
                    ));
                }
                (None, None) => {}
            }
        }
        if changed == 0 {
            report.push_str("  no node differs; the two snapshots store identical node metadata\n");
        }
        Ok(report)
    }

    /// Every node of one snapshot, keyed by its path inside the snapshot, in
    /// the serialized form the tree's bytes are built from.
    fn snapshot_nodes(
        &self,
        repo: &Repository<IndexedFullStatus>,
        snap: &SnapshotFile,
    ) -> anyhow::Result<BTreeMap<String, serde_json::Value>> {
        let root = repo
            .node_from_snapshot_and_path(snap, "")
            .context("read snapshot root for the node metadata diff")?;
        let mut nodes = BTreeMap::new();
        for entry in repo
            .ls(&root, &LsOptions::default())
            .context("list snapshot for the node metadata diff")?
        {
            let (path, node) = entry.context("read snapshot entry for the node metadata diff")?;
            nodes.insert(
                path.to_string_lossy().into_owned(),
                serde_json::to_value(&node).context("serialize node for the node metadata diff")?,
            );
        }
        Ok(nodes)
    }

    /// Find archived inbox `file_sha256` values in repository snapshots.
    ///
    /// This is intentionally a targeted fallback for the empty-stage guard:
    /// callers pass only hashes not found in the current stage, and the walk
    /// stops as soon as all requested hashes are found. The repository has no
    /// index for the JSON field, so the worst case still reads archived shard
    /// files; it is never used on a non-empty push.
    pub fn archived_file_sha256s(
        &self,
        mk: &MasterKey,
        wanted: &BTreeSet<String>,
    ) -> anyhow::Result<BTreeSet<String>> {
        if wanted.is_empty() {
            return Ok(BTreeSet::new());
        }
        let (repo, _adoption) = self
            .open_indexed(mk)
            .context("open repository for consumed audit")?;
        self.require_sound_packs(&repo)?;
        let snapshots = repo
            .get_all_snapshots()
            .context("list snapshots for consumed audit")
            .map_err(|error| self.explain_short_files(error))?;
        let mut found = BTreeSet::new();

        for snapshot in snapshots {
            if found.len() == wanted.len() {
                break;
            }
            let root = repo
                .node_from_snapshot_and_path(&snapshot, "")
                .context("read snapshot root for consumed audit")?;
            let entries = repo
                .ls(&root, &LsOptions::default())
                .context("list snapshot for consumed audit")?
                .collect::<rustic_core::RusticResult<Vec<_>>>()
                .context("collect snapshot entries for consumed audit")?;
            for (path, node) in entries {
                if node.node_type != NodeType::File
                    || crate::readback::bucket_shard_path(&path).is_none()
                {
                    continue;
                }
                let mut bytes = Vec::new();
                repo.dump(&node, &mut bytes)
                    .context("read archived shard for consumed audit")?;
                for line in bytes.split(|byte| *byte == b'\n') {
                    let Ok(record) = serde_json::from_slice::<AuditRecord>(line) else {
                        continue;
                    };
                    if let Some(sha) = record.file_sha256 {
                        if wanted.contains(&sha) {
                            found.insert(sha);
                        }
                    }
                }
                if found.len() == wanted.len() {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// Re-open the repository (fresh, so the index reflects everything stored)
    /// and return it plus the newest snapshot for `self.machine`.
    ///
    /// Only [`Self::read_session_readback`] still uses this. It is the
    /// stage-addressed reader — the one that takes the *archiving* machine's
    /// absolute stage root — and it is not on the CLI's path any more: `read
    /// --session` resolves the copy from the archive by `(machine, session id)`
    /// through [`Self::read_session_concat`], which needs no local prefix and
    /// reads cumulatively. See that function for why.
    fn open_with_newest_snapshot(
        &self,
        mk: &MasterKey,
    ) -> anyhow::Result<(Repository<IndexedFullStatus>, SnapshotFile)> {
        let (repo, _adoption) = self.open_indexed(mk)?;
        self.require_sound_packs(&repo)?;
        let snaps = repo
            .get_all_snapshots()
            .map_err(|error| self.explain_short_files(error.into()))?;
        let newest_for_host = snaps
            .iter()
            .filter(|s| s.hostname == self.machine)
            .max()
            .cloned()
            .ok_or_else(|| anyhow!("no snapshot for host {}", self.machine))?;
        Ok((repo, newest_for_host))
    }

    /// Relative (inside the backup root) path of one shard.
    #[allow(dead_code)]
    fn shard_in_snapshot(&self, stage_canon: &Path, session_id: &str, file_name: &str) -> PathBuf {
        stage_canon
            .strip_prefix("/")
            .unwrap_or(stage_canon)
            .join(SESSIONS_DIR)
            .join(&self.machine)
            .join(session_id)
            .join(file_name)
    }

    /// Read every sealed shard of one session (from `self.machine`'s newest
    /// snapshot) in sequence order, concatenated. Returns the bytes plus one
    /// `(name, sha256)` per shard for verification.
    pub fn read_session_readback(
        &self,
        stage_root: &Path,
        session_id: &str,
        mk: &MasterKey,
    ) -> anyhow::Result<(Vec<u8>, Vec<(String, String)>)> {
        let (repo, snap) = self.open_with_newest_snapshot(mk)?;
        let canon = stage_root
            .canonicalize()
            .context("canonicalize stage root")?;
        let dir_rel = canon
            .strip_prefix("/")
            .unwrap_or(&canon)
            .join(SESSIONS_DIR)
            .join(&self.machine)
            .join(session_id);
        let dir_node = match repo.node_from_snapshot_and_path(&snap, &dir_rel.to_string_lossy()) {
            Ok(n) => n,
            Err(e) => {
                return Err(anyhow!(
                    "session dir `{}` not in newest snapshot for host {}: {e}",
                    dir_rel.display(),
                    self.machine
                ))
            }
        };
        let entries: Vec<_> = repo
            .ls(&dir_node, &LsOptions::default())?
            .collect::<rustic_core::RusticResult<Vec<_>>>()?;
        let mut entries: Vec<_> = entries
            .into_iter()
            .filter_map(|(path, node)| {
                if node.node_type != NodeType::File {
                    return None;
                }
                let name = path.file_name()?.to_str()?.to_string();
                let seq = parse_shard_seq(&name)?;
                Some((seq, path, node))
            })
            .collect();
        entries.sort_by(|(seq_a, path_a, _), (seq_b, path_b, _)| {
            seq_a.cmp(seq_b).then_with(|| path_a.cmp(path_b))
        });
        if entries.is_empty() {
            return Err(anyhow!("session dir is empty in snapshot"));
        }
        let _scope = declare_session_scope(
            self.body_cache.as_ref(),
            entries.iter().map(|(_, _, node)| node.meta.size).sum(),
        );

        let mut concat = Vec::new();
        let mut hashes = Vec::new();
        let mut bodies = Vec::with_capacity(entries.len());
        for (_seq, _path, node) in &entries {
            let mut buf = Vec::new();
            repo.dump(&node, &mut buf).context("dump shard")?;
            bodies.push(buf);
        }
        // Newest-snapshot read of one stage root: two entries cannot share a
        // sequence number here (one stage holds one file per number), so the
        // re-seal rule has no evidence and nothing folds — a genuine
        // consecutive repeat sealed as the next sequence stays in the body.
        let paired: Vec<(Option<u64>, &Vec<u8>)> = entries
            .iter()
            .zip(bodies.iter())
            .map(|((seq, _path, _node), body)| (Some(*seq), body))
            .collect();
        let duplicates: BTreeSet<_> = duplicate_shard_indices_sequenced(&paired)
            .into_iter()
            .collect();
        for ((seq, _path, _node), (index, buf)) in entries.iter().zip(bodies.iter().enumerate()) {
            if duplicates.contains(&index) {
                continue;
            }
            let digest: [u8; 32] = Sha256::digest(&buf).into();
            concat.extend_from_slice(buf);
            hashes.push((shard_filename(*seq), hex_digest(&digest)));
        }
        Ok((concat, hashes))
    }

    /// Read one session's sealed shards cumulatively across snapshots, in global
    /// sequence order, as `(concat, [(name, sha256)])`.
    ///
    /// Unlike [`Self::read_session_readback`] this needs no local stage root:
    /// the dashboard (and `read --session`) addresses a session by
    /// `(machine, session id)`, which is exactly the partition the archive path
    /// already carries ([`crate::readback::bucket_shard_path`]). Reconstructing
    /// an absolute stage prefix just to strip it again would add a way to be
    /// wrong — the archived prefix is the source machine's, not this one's —
    /// and would put the *archiving* machine's filesystem layout in the way of
    /// reading a lost machine's conversation back.
    ///
    /// The search is cumulative over `machine`'s snapshots, newest first
    /// (ADR-021), keeping newest copies per archive-relative path and retaining
    /// older sequences absent from later snapshots. `reclaim-stage` deletes a session's bodies from
    /// the stage once every destination has proved it holds them, and every
    /// snapshot taken afterwards therefore holds the session's directory but no
    /// shards. On m3 that is 3162 of 3178 sessions in the newest snapshot, all
    /// of them present in older ones.
    ///
    /// A snapshot that cannot be walked **stops the walk** — it is not skipped.
    /// The rule the walk has to keep is not "walk until something holds the
    /// session" but "a success proves no newer snapshot holds it": the newest
    /// appearance wins (ADR-021), so the first unreadable snapshot is exactly
    /// the point past which no older copy can be shown as the current one. An
    /// older copy returned anyway would be a silent stale read — the caller
    /// asked for the session's bytes and would get a version a later snapshot
    /// may have superseded, with nothing said about it. Every such case is
    /// therefore an `Err` naming the snapshot, which the CLI reports as exit 3
    /// ("did not finish"), never as a result. The same holds when the walk ends
    /// without a holder: "not in any snapshot I could read" and "not in any
    /// snapshot" are different answers, and only the second is a negative.
    ///
    /// One carve-out, bounded: a snapshot tree that is not in the index the
    /// open loaded — a read racing a push, the READ-RACE gate in
    /// [`crate::readback`] — first costs one bounded wait, one index reload
    /// and one re-read before that `Err` stands. The re-read is the same
    /// walk, never an older snapshot: B is not the fallback here.
    ///
    /// Payload tier: this is the one call that fetches and decrypts conversation
    /// bytes. A session no snapshot holds is an `Err`, never an empty result.
    pub fn read_session_concat(
        &self,
        machine: &str,
        session_id: &str,
        mk: &MasterKey,
    ) -> anyhow::Result<(Vec<u8>, Vec<(String, String)>)> {
        self.read_session_concat_with_view(machine, session_id, mk, BodyView::Current)
    }

    /// [`Self::read_session_concat`] with the ADR-061 body view chosen: the
    /// default ([`BodyView::Current`]) is the source's final state — for a
    /// snapshot-source session, the assembled last-version-per-record
    /// projection, byte-equal to a fresh export at quiescence;
    /// [`BodyView::IncludeDeleted`] additionally emits records the source
    /// deleted at their original positions, marked `"deleted": true`. The
    /// raw shard-set identity the caller can also get stays a function of
    /// the raw bytes (D3: the raw triple remains the proof, the assembled
    /// body is the projection, and they differ by design).
    ///
    /// The READ-RACE gate sits over this read
    /// ([`crate::readback::reread_plain_once_on_index_race`]): a snapshot
    /// tree the open's index cannot resolve first costs one bounded wait,
    /// one index reload and one re-read, and only then becomes the `Err`
    /// below.
    pub fn read_session_concat_with_view(
        &self,
        machine: &str,
        session_id: &str,
        mk: &MasterKey,
        view: BodyView,
    ) -> anyhow::Result<(Vec<u8>, Vec<(String, String)>)> {
        crate::readback::reread_plain_once_on_index_race(move || {
            self.read_session_concat_attempt(machine, session_id, mk, view)
        })
    }

    /// [`Self::read_session_concat_with_view`]'s single attempt: one
    /// repository open, one cumulative walk of the machine's snapshots.
    fn read_session_concat_attempt(
        &self,
        machine: &str,
        session_id: &str,
        mk: &MasterKey,
        view: BodyView,
    ) -> anyhow::Result<(Vec<u8>, Vec<(String, String)>)> {
        let backends = self.backends()?;
        self.read_lazily(
            &backends,
            mk,
            "open repository for session content",
            |repo, miss| {
                self.require_sound_packs(repo)?;
                let snaps = repo
                    .get_all_snapshots()
                    .context("list snapshots")
                    .map_err(|error| self.explain_short_files(error))?;
                let grouped_hosts = crate::readback::snapshots_by_host_newest_first(snaps);
                // ADR-046 (draft) Phase 1: an explicit session read is a reader, so
                // the effective control stream is folded from the union of every
                // host's newest snapshot before any body is fetched, and an omitted
                // identity is a typed refusal the command layer distinguishes from a
                // read that did not finish. An unreadable or conflicting control
                // stream is an `Err`: this call fails closed — it never answers from
                // a policy it could not establish.
                let control_policy = crate::deletion_control::load_strict_reader_policy_watching(
                    repo,
                    &grouped_hosts,
                    miss,
                )?;
                if let visibility @ (crate::deletion_control::Visibility::Hidden
                | crate::deletion_control::Visibility::Purged
                | crate::deletion_control::Visibility::RedactedThroughCutoff {
                    ..
                }) = control_policy.visibility(machine, session_id)
                {
                    return Err(anyhow::anyhow!(crate::deletion_control::SessionOmitted {
                        machine: machine.to_string(),
                        session_id: session_id.to_string(),
                        state: visibility,
                    }));
                }
                let Some(host_snaps) = grouped_hosts
                    .into_iter()
                    .find(|(host, _)| host == machine)
                    .map(|(_, snaps)| snaps)
                else {
                    // Offline, "this repository" is only what the mirror copy holds:
                    // the destination was not contacted, so an empty partition set
                    // proves nothing about it (W1053 — the same three-state rule the
                    // deadline wording keeps, because absence offline is unknown).
                    if self.is_offline_mirror() {
                        let mirror_of = self.offline_mirror_of();
                        return Err(anyhow!(
                            "no snapshot for machine `{machine}` in the local mirror copy of \
                     `{mirror_of}` it was read from (--offline) — the destination was not \
                     contacted, so whether its repository holds a snapshot for this machine \
                     is unknown, not a measured absence"
                        ));
                    }
                    return Err(anyhow!(
                        "no snapshot for machine `{machine}` in this repository"
                    ));
                };

                let snapshots_held = host_snaps.len();
                if let Some(result) = dump_cumulative_session(
                    repo,
                    &host_snaps,
                    machine,
                    session_id,
                    self.body_cache.as_ref(),
                    self.shard_policy,
                    view,
                )? {
                    return Ok(result);
                }
                // Reached only when every snapshot of the machine was walked and none
                // held the session — a proof of absence rather than a failure to look.
                // Offline, the walk read every snapshot **the mirror copy** holds, and
                // the destination may hold more (W1053), so the proof the online
                // wording claims is not this read's to make: the session stays
                // unknown, and the exit family that follows is "did not finish".
                if self.is_offline_mirror() {
                    let mirror_of = self.offline_mirror_of();
                    return Err(anyhow!(
                        "session `{}` holds no shards in any of the {snapshots_held} snapshots of \
                 machine `{machine}` the local mirror copy of `{mirror_of}` holds (--offline; \
                 all of them were read) — the destination was not contacted and may hold \
                 newer snapshots, so this is unknown, not a proof the session is absent",
                        crate::id::short_session_id(session_id),
                    ));
                }
                Err(anyhow!(
            "session `{}` holds no shards in any of the {snapshots_held} snapshots of machine \
             `{machine}` (all of them were read)",
            crate::id::short_session_id(session_id),
        ))
            },
        )
    }

    /// Dump the sealed shards of **several** selected sessions in one repository
    /// open, keyed by `(machine, session id)`.
    ///
    /// [`Self::read_session_concat`] answers the same question for one session
    /// and pays one repository open for it. `export` asks about a whole selected
    /// set, and on a remote backend that difference is the whole command: N
    /// opens is N handshakes, so the batch is not just an optimisation. The two
    /// paths share the cumulative per-sequence reader, which keeps their bytes
    /// identical — the property `export`'s tests pin.
    ///
    /// A session in `wanted` that no snapshot of its machine holds is
    /// **absent** from the result, never present with zero bytes; the caller
    /// must treat "asked for, not returned" as a failure, exactly like
    /// [`Self::dump_machine_sessions`].
    ///
    /// Cumulative for the same reason, and by the same rule, as
    /// [`Self::read_session_concat`]: `export` writes what `search` found, and
    /// a search that can find a reclaimed session while the export silently
    /// drops it would be a worse inconsistency than the one this fixes. The
    /// Each requested session is joined across every snapshot for its machine.
    pub fn read_selected_sessions(
        &self,
        mk: &MasterKey,
        wanted: &BTreeSet<(String, String)>,
    ) -> anyhow::Result<BTreeMap<(String, String), (Vec<u8>, Vec<(String, String)>)>> {
        self.read_selected_sessions_with_view(mk, wanted, BodyView::Current)
    }

    /// [`Self::read_selected_sessions`] with the ADR-061 body view chosen —
    /// see [`Self::read_session_concat_with_view`]. The READ-RACE gate sits
    /// over the whole batch (see [`Self::read_session_concat_with_view`]):
    /// one bounded wait and one re-read for a batch whose walk hit a
    /// not-in-index snapshot tree.
    pub fn read_selected_sessions_with_view(
        &self,
        mk: &MasterKey,
        wanted: &BTreeSet<(String, String)>,
        view: BodyView,
    ) -> anyhow::Result<BTreeMap<(String, String), (Vec<u8>, Vec<(String, String)>)>> {
        crate::readback::reread_plain_once_on_index_race(move || {
            self.read_selected_sessions_attempt(mk, wanted, view)
        })
    }

    /// [`Self::read_selected_sessions_with_view`]'s single attempt: one
    /// repository open, the batch walked.
    fn read_selected_sessions_attempt(
        &self,
        mk: &MasterKey,
        wanted: &BTreeSet<(String, String)>,
        view: BodyView,
    ) -> anyhow::Result<BTreeMap<(String, String), (Vec<u8>, Vec<(String, String)>)>> {
        if wanted.is_empty() {
            return Ok(BTreeMap::new());
        }
        let backends = self.backends()?;
        self.read_lazily(
            &backends,
            mk,
            "open repository for export",
            |repo, _miss| {
                let mut out = BTreeMap::new();
                self.require_sound_packs(repo)?;
                let snaps = repo
                    .get_all_snapshots()
                    .context("list snapshots")
                    .map_err(|error| self.explain_short_files(error))?;

                for (machine, host_snaps) in crate::readback::snapshots_by_host_newest_first(snaps)
                {
                    let wanted_here: BTreeSet<&str> = wanted
                        .iter()
                        .filter(|(m, _)| m == &machine)
                        .map(|(_, s)| s.as_str())
                        .collect();
                    if wanted_here.is_empty() {
                        continue;
                    }
                    for session_id in wanted_here {
                        if let Some(result) = dump_cumulative_session(
                            repo,
                            &host_snaps,
                            &machine,
                            session_id,
                            self.body_cache.as_ref(),
                            self.shard_policy,
                            view,
                        )? {
                            out.insert((machine.clone(), session_id.to_string()), result);
                        }
                    }
                }
                Ok(out)
            },
        )
    }
}

/// Read one session cumulatively across a machine's snapshots. Reclaimed
/// snapshots may contain only the newest sealed sequence, so retain the newest
/// copy of each archive-relative shard path while walking every snapshot.
///
/// `view` selects the ADR-061 body projection for snapshot-source sessions
/// (see [`BackupStore::read_session_concat_with_view`]); the raw
/// concat is still what the L3 triple is proved over.
fn dump_cumulative_session<S: rustic_core::IndexedFull>(
    repo: &Repository<S>,
    snapshots: &[SnapshotFile],
    machine: &str,
    session_id: &str,
    body_cache: Option<&std::sync::Arc<crate::body_cache::BodyCache>>,
    policy: DuplicateShardPolicy,
    view: BodyView,
) -> anyhow::Result<Option<(Vec<u8>, Vec<(String, String)>)>> {
    let mut held: BTreeMap<(u64, String), (Option<u64>, String, rustic_core::repofile::Node)> =
        BTreeMap::new();
    let mut sequence_paths = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    let mut observations = Vec::new();
    let mut metadata_found = false;
    for snap in snapshots {
        let snap_id = snap.id.to_hex().as_str().to_string();
        let short = &snap_id[..8.min(snap_id.len())];
        let entries =
            snapshot_session_entries(repo, snap, machine, session_id, short, policy.collapses())?;
        for (path, node) in entries {
            if node.node_type != NodeType::File {
                continue;
            }
            if policy.collapses() && crate::readback::is_provenance_path(&path, machine) {
                if !metadata_found {
                    let mut bytes = Vec::new();
                    repo.dump(&node, &mut bytes)
                        .with_context(|| format!("snapshot {short} provenance metadata"))?;
                    observations = crate::provenance::parse_observations(&bytes)
                        .with_context(|| format!("parse snapshot {short} provenance metadata"))?
                        .into_iter()
                        .filter(|row| row.dimensions.is_valid() && row.session_id == session_id)
                        .collect();
                    metadata_found = true;
                }
                continue;
            }
            let Some((found_machine, found_session, shard)) =
                crate::readback::bucket_shard_path(&path)
            else {
                continue;
            };
            if found_machine != machine || found_session != session_id {
                continue;
            }
            let sequence = parse_shard_seq(&shard);
            let sort_sequence = sequence.unwrap_or(u64::MAX);
            let path_id = path.to_string_lossy().into_owned();
            if let Some(sequence) = sequence {
                if sequence_paths
                    .insert(sequence, path_id.clone())
                    .is_some_and(|previous| previous != path_id)
                {
                    ambiguous.insert(sequence);
                }
            }
            held.entry((sort_sequence, path_id))
                .or_insert((sequence, shard, node));
        }
    }
    if held.is_empty() {
        return Ok(None);
    }
    let _scope = declare_session_scope(
        body_cache,
        held.values().map(|(_, _, node)| node.meta.size).sum(),
    );
    // (raw sequence, ambiguity-nulled sequence, shard name, body): the raw
    // number is the re-seal evidence [`duplicate_shard_indices_sequenced`]
    // decides on; the nulled one is what a provenance observation can safely
    // bind to (an ambiguous number cannot name one shard).
    let mut shards = Vec::with_capacity(held.len());
    for (_, (sequence, name, node)) in held {
        let mut body = Vec::new();
        repo.dump(&node, &mut body)
            .with_context(|| format!("dump shard {name}"))?;
        let nulled = sequence.filter(|sequence| !ambiguous.contains(sequence));
        shards.push((sequence, nulled, name, body));
    }
    let observed_bodies: Vec<_> = shards
        .iter()
        .map(|(_, nulled, _, body)| (*nulled, body.clone()))
        .collect();
    let observed_sequences = crate::provenance::verified_observation_sequences(
        session_id,
        &observations,
        &observed_bodies,
    );
    let raw_pairs: Vec<(Option<u64>, &Vec<u8>)> = shards
        .iter()
        .map(|(raw, _, _, body)| (*raw, body))
        .collect();
    let duplicates: BTreeSet<_> = if policy.collapses() {
        duplicate_shard_indices_sequenced(&raw_pairs)
            .into_iter()
            .collect()
    } else {
        BTreeSet::new()
    };
    let mut concat = Vec::new();
    let mut hashes = Vec::new();
    let mut selected_bodies: Vec<Vec<u8>> = Vec::new();
    for (index, (_raw, sequence, name, body)) in shards.into_iter().enumerate() {
        if duplicates.contains(&index)
            && !sequence.is_some_and(|sequence| observed_sequences.contains(&sequence))
        {
            continue;
        }
        let digest: [u8; 32] = Sha256::digest(&body).into();
        concat.extend_from_slice(&body);
        selected_bodies.push(body);
        hashes.push((name, hex_digest(&digest)));
    }
    // ADR-061 D3: the reader-facing body of a snapshot-source session is the
    // assembled last-version-per-record projection (whole-file and increment
    // records mixed, tombstones applied), while the per-shard identities the
    // caller just collected remain the raw proof. Inbox capture bundles —
    // which live under `opencode.*` ids too — classify as byte-verbatim and
    // pass through untouched (W213). Every other harness keeps the raw
    // concat, which for append-style sources already is the growth log and
    // stays byte-identical. An assembly that cannot be completed is an
    // error, never a short body ("did not finish reading").
    let body = if crate::opencode_records::harness_is_opencode(session_id) {
        crate::opencode_records::project_session_body(session_id, &selected_bodies, view).map_err(
            |error| {
                anyhow::anyhow!(
                    "session `{}` cannot be assembled: {error}",
                    crate::id::short_session_id(session_id)
                )
            },
        )?
    } else {
        concat
    };
    Ok(Some((body, hashes)))
}

/// The files of one snapshot that [`dump_cumulative_session`] can possibly
/// care about: `(path relative to the snapshot root, node)`, in the same form
/// a recursive `ls` of the root yields them.
///
/// W1059. The walk used to list the *whole* snapshot tree and filter, so one
/// small session cost every file of every session of the machine, once per
/// snapshot (field: 982 snapshots, 760-981 s for 1373 bytes). A dir-backup's
/// tree mirrors the stage root's absolute path (`snapshot.paths` minus the
/// leading `/`), under which the writer's layout is fixed:
/// `sessions/<machine>/<session>/[<bucket>/]<shard>` and
/// `meta/<machine>/provenance-v1.jsonl`. This reads exactly those directories
/// (a handful of tree blobs plus the one session's subtree), so the cost is
/// the session's, not the machine's.
///
/// The fast path is taken only when it is *known* to see what the full listing
/// would: every `snapshot.paths` entry resolves to a directory that has a
/// `sessions` child and holds nothing beside the writer's own stage-root
/// names ([`FAST_PATH_STAGE_TOPLEVEL`]). Anything else (a tree not shaped like
/// a stage, a missing path, a stage root with an unrecognized entry) falls
/// back to the full recursive listing, so an odd snapshot is
/// still walked completely rather than guessed at. A tree blob that cannot be
/// read is an error on either path, never an absence: only "this directory has
/// no such child" means the snapshot does not hold the session.
///
/// Narrowing, stated: the full listing matched the *last* `sessions` path
/// component anywhere, so a `sessions` directory nested below some other
/// directory — a second root parked beside the writer's, say — matched too.
/// The writer never produces one, and the fast path does not look for it: a
/// stage root holding any name outside [`FAST_PATH_STAGE_TOPLEVEL`] is
/// refused the shortcut and walked in full, so an unrecognized layout costs
/// time instead of turning a held session into a false absence.
fn snapshot_session_entries<S: rustic_core::IndexedFull>(
    repo: &Repository<S>,
    snap: &SnapshotFile,
    machine: &str,
    session_id: &str,
    short: &str,
    want_provenance: bool,
) -> anyhow::Result<Vec<(PathBuf, rustic_core::repofile::Node)>> {
    let unknown = |what: &str| {
        format!(
            "UNKNOWN: session `{}` cannot be resolved for machine `{machine}`: snapshot {short} {what}",
            crate::id::short_session_id(session_id)
        )
    };
    let root = repo
        .node_from_snapshot_and_path(snap, "")
        .with_context(|| unknown("tree root"))?;
    if let Some(found) = fast_session_entries(
        repo,
        snap,
        &root,
        machine,
        session_id,
        want_provenance,
        &unknown,
    )? {
        return Ok(found);
    }
    repo.ls(&root, &LsOptions::default())
        .and_then(|iter| iter.collect::<rustic_core::RusticResult<Vec<_>>>())
        .with_context(|| unknown("tree walk"))
}

/// The names the writer itself puts at a stage root.
///
/// [`fast_session_entries`] takes its shortcut only through these. The full
/// listing it replaces matched a session's shards by the *last* `sessions`
/// component anywhere in the tree, so a `sessions/<machine>/<session>/`
/// subtree parked somewhere the writer does not put it still counted as held —
/// which is exactly what a backup reader must keep resolving. The fast path
/// reads `sessions/` and `meta/` directly and never looks into anything else,
/// so a stage root holding an unrecognized name is walked in full instead:
/// the one direction this trade must never fail in is a held session reading
/// as absent, and every name here is one the fast path can see past because
/// the writer cannot place a session's shards or provenance under it.
///
/// Every writer-side entry at the stage root names itself through one of its
/// own constants here except `ext-status`, which has no named constant. A new
/// top-level directory the writer starts creating must join this list in the
/// same change or the fast path quietly stops applying to stages that contain
/// it — a cost, never a correctness break, which is the safe direction for
/// this set to be wrong in.
const FAST_PATH_STAGE_TOPLEVEL: &[&str] = &[
    SESSIONS_DIR,
    crate::manifest::META_DIR,
    MACHINE_LOGS_DIR,
    "ext-status",
    crate::import::IMPORT_RAW_DIR,
    crate::raw_export::EXPORT_FILES_DIR,
    crate::inbox::STAGE_LOCK_FILE,
];

/// One directory child by name, read from the directory's own tree blob —
/// the single step W1059's stage descent repeats: `Ok(None)` for a missing
/// child (or an empty directory, the same answer for this purpose),
/// `Err` when the tree blob itself cannot be read.
fn tree_child<S: rustic_core::IndexedFull>(
    repo: &Repository<S>,
    dir: &rustic_core::repofile::Node,
    name: &std::ffi::OsStr,
    unknown: &dyn Fn(&str) -> String,
) -> anyhow::Result<Option<rustic_core::repofile::Node>> {
    let Some(id) = dir.subtree else {
        return Ok(None);
    };
    let tree = repo.get_tree(&id).with_context(|| unknown("tree walk"))?;
    Ok(tree.nodes.into_iter().find(|n| n.name() == name))
}

/// Every `snapshot.paths` entry resolved to its stage-root directory node,
/// with the stage-relative path it was found at — or `None` when the tree does
/// not carry a recorded path as a directory, the odd shape a fast path must
/// answer with "list me in full" rather than a guess (W1059).
fn stage_dir_nodes<S: rustic_core::IndexedFull>(
    repo: &Repository<S>,
    snap: &SnapshotFile,
    root: &rustic_core::repofile::Node,
    unknown: &dyn Fn(&str) -> String,
) -> anyhow::Result<Option<Vec<(PathBuf, rustic_core::repofile::Node)>>> {
    let stage_paths: Vec<PathBuf> = (&snap.paths).into_iter().map(PathBuf::from).collect();
    if stage_paths.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(stage_paths.len());
    for stage_path in stage_paths {
        let rel: PathBuf = stage_path
            .components()
            .filter(|c| matches!(c, std::path::Component::Normal(_)))
            .collect();
        let mut stage = root.clone();
        for comp in rel.components() {
            match tree_child(repo, &stage, comp.as_os_str(), unknown)? {
                Some(next) if next.node_type == NodeType::Dir => stage = next,
                _ => return Ok(None),
            }
        }
        out.push((rel, stage));
    }
    Ok(Some(out))
}

/// The stage root's `sessions/` directory, read the way the writer's own
/// layout justifies a shortcut: the stage tree may hold nothing outside
/// [`FAST_PATH_STAGE_TOPLEVEL`], and `sessions` must be one of its
/// directories. `Ok(None)` is the refusal — the caller lists the snapshot in
/// full — while a tree blob that cannot be read is the `Err` either path
/// treats as the snapshot's answer.
///
/// The unrecognized-entry rule is W1059's, unchanged: one name beside the
/// writer's own is enough to lose the shortcut for the whole snapshot,
/// because the fast path cannot prove it still sees every
/// `sessions/<machine>/<session>/` subtree the full listing would have
/// matched — slower, never a false absence.
fn stage_sessions_dir<S: rustic_core::IndexedFull>(
    repo: &Repository<S>,
    stage: &rustic_core::repofile::Node,
    unknown: &dyn Fn(&str) -> String,
) -> anyhow::Result<Option<rustic_core::repofile::Node>> {
    let Some(stage_tree_id) = stage.subtree else {
        return Ok(None);
    };
    let stage_tree = repo
        .get_tree(&stage_tree_id)
        .with_context(|| unknown("tree walk"))?;
    if stage_tree
        .nodes
        .iter()
        .any(|node| match node.name().to_str() {
            Some(name) => !FAST_PATH_STAGE_TOPLEVEL.contains(&name),
            None => true,
        })
    {
        return Ok(None);
    }
    let sessions_dir = std::ffi::OsStr::new(SESSIONS_DIR);
    let Some(sessions) = stage_tree
        .nodes
        .iter()
        .find(|node| node.name() == sessions_dir)
    else {
        return Ok(None);
    };
    if sessions.node_type != NodeType::Dir {
        return Ok(None);
    }
    Ok(Some(sessions.clone()))
}

/// `Some(entries)` when every stage root resolved and holds `sessions/` under
/// the writer's layout alone; `None` to ask for the full listing.
fn fast_session_entries<S: rustic_core::IndexedFull>(
    repo: &Repository<S>,
    snap: &SnapshotFile,
    root: &rustic_core::repofile::Node,
    machine: &str,
    session_id: &str,
    want_provenance: bool,
    unknown: &dyn Fn(&str) -> String,
) -> anyhow::Result<Option<Vec<(PathBuf, rustic_core::repofile::Node)>>> {
    let Some(stages) = stage_dir_nodes(repo, snap, root, unknown)? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for (rel, stage) in stages {
        let Some(sessions) = stage_sessions_dir(repo, &stage, unknown)? else {
            return Ok(None);
        };
        if let Some(machine_dir) = tree_child(repo, &sessions, machine.as_ref(), unknown)? {
            if let Some(session_dir) = tree_child(repo, &machine_dir, session_id.as_ref(), unknown)?
            {
                if session_dir.node_type == NodeType::Dir {
                    let base = rel.join(SESSIONS_DIR).join(machine).join(session_id);
                    let listed = repo
                        .ls(&session_dir, &LsOptions::default())
                        .and_then(|iter| iter.collect::<rustic_core::RusticResult<Vec<_>>>())
                        .with_context(|| unknown("tree walk"))?;
                    out.extend(listed.into_iter().map(|(p, n)| (base.join(p), n)));
                }
            }
        }
        if want_provenance {
            if let Some(meta) = tree_child(repo, &stage, "meta".as_ref(), unknown)? {
                if let Some(mdir) = tree_child(repo, &meta, machine.as_ref(), unknown)? {
                    if let Some(file) =
                        tree_child(repo, &mdir, "provenance-v1.jsonl".as_ref(), unknown)?
                    {
                        out.push((
                            rel.join("meta").join(machine).join("provenance-v1.jsonl"),
                            file,
                        ));
                    }
                }
            }
        }
    }
    Ok(Some(out))
}

/// The batched shape of [`fast_session_entries`] for a cumulative walk with a
/// wanted set (W1093, PERF-NEXT ②): the entries of one snapshot that walk can
/// possibly care about, resolved as directories instead of a full recursive
/// listing. Same path form as `ls` of the root yields, so the walk's bucketing
/// and ordering are unchanged, and the same refusal: `Ok(None)` when the stage
/// is not the writer's layout, so the caller lists the snapshot in full.
///
/// What it reads per snapshot, and why the set is closed:
///
/// * every wanted session's `sessions/<machine>/<session>/` subtree — the one
///   machine-partition tree is fetched once and its session directories are
///   located inside it, so the cost is the wanted set's, not the machine's
///   (the measurement behind that claim is W1059's: 150 snapshots, 300
///   sessions, one session's read 31-34 s before → 6.6 s after);
/// * the whole `machine-logs/` subtree — a cumulative walk reports machine-log
///   generations whether a session set was given or not, and a generation
///   only an older snapshot holds is retained, so nothing below that
///   directory may be skipped;
/// * `meta/<machine>/provenance-v1.jsonl` when a collapsing policy asks —
///   the single file the full listing would match for a machine under
///   `want_provenance`.
///
/// Everything a full recursive listing contributes to the caller's buckets
/// comes from those directories: a path that buckets as a session shard must
/// end in `sessions/<machine>/<session>/…`, and one that buckets as a
/// machine-log generation must end in `machine-logs/…`. The two narrowings
/// are those of W1059, stated there: a `sessions` root parked outside the
/// writer's layout is not searched for (the stage-root entry screen above
/// refuses the whole snapshot instead, so an unrecognized layout costs time
/// rather than a false absence), and a wanted session held only there would
/// be missed by the fast path — a tree the writer cannot produce.
pub(crate) fn fast_directed_entries<S: rustic_core::IndexedFull>(
    repo: &Repository<S>,
    snap: &SnapshotFile,
    root: &rustic_core::repofile::Node,
    machine: &str,
    wanted: &BTreeSet<&str>,
    want_provenance: bool,
    unknown: &dyn Fn(&str) -> String,
) -> anyhow::Result<Option<Vec<(PathBuf, rustic_core::repofile::Node)>>> {
    let Some(stages) = stage_dir_nodes(repo, snap, root, unknown)? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for (rel, stage) in stages {
        let Some(sessions) = stage_sessions_dir(repo, &stage, unknown)? else {
            return Ok(None);
        };
        // The machine partition's tree is fetched once and shared by every
        // wanted session: per-session lookups then cost a subtree each, not a
        // walk of every session name the partition holds.
        let machine_tree = tree_child(repo, &sessions, machine.as_ref(), unknown)?
            .and_then(|machine_dir| machine_dir.subtree);
        if let Some(tree_id) = machine_tree {
            let tree = repo
                .get_tree(&tree_id)
                .with_context(|| unknown("tree walk"))?;
            for session in wanted {
                let Some(session_dir) = tree
                    .nodes
                    .iter()
                    .find(|node| node.name() == std::ffi::OsStr::new(session))
                else {
                    continue;
                };
                if session_dir.node_type != NodeType::Dir {
                    continue;
                }
                let base = rel.join(SESSIONS_DIR).join(machine).join(session);
                let listed = repo
                    .ls(session_dir, &LsOptions::default())
                    .and_then(|iter| iter.collect::<rustic_core::RusticResult<Vec<_>>>())
                    .with_context(|| unknown("tree walk"))?;
                out.extend(listed.into_iter().map(|(p, n)| (base.join(p), n)));
            }
        }
        // Machine logs accumulate across snapshots and are reported whatever
        // the wanted set is (see `materialize_machine_logs`), so their
        // subtree is listed here too — every machine's, because the walk's
        // bucketing for machine logs is not partitioned by hostname.
        if let Some(machine_logs) = tree_child(
            repo,
            &stage,
            std::ffi::OsStr::new(MACHINE_LOGS_DIR),
            unknown,
        )? {
            if machine_logs.node_type == NodeType::Dir {
                let base = rel.join(MACHINE_LOGS_DIR);
                let listed = repo
                    .ls(&machine_logs, &LsOptions::default())
                    .and_then(|iter| iter.collect::<rustic_core::RusticResult<Vec<_>>>())
                    .with_context(|| unknown("tree walk"))?;
                out.extend(listed.into_iter().map(|(p, n)| (base.join(p), n)));
            }
        }
        if want_provenance {
            if let Some(meta) = tree_child(repo, &stage, "meta".as_ref(), unknown)? {
                if let Some(mdir) = tree_child(repo, &meta, machine.as_ref(), unknown)? {
                    if let Some(file) =
                        tree_child(repo, &mdir, "provenance-v1.jsonl".as_ref(), unknown)?
                    {
                        out.push((
                            rel.join("meta").join(machine).join("provenance-v1.jsonl"),
                            file,
                        ));
                    }
                }
            }
        }
    }
    Ok(Some(out))
}

/// Declare the plaintext size of the session about to be dumped, so ADR-034's
/// "a session larger than a tenth of the quota is never cached" rule can be
/// applied by the cache to its *writes* while leaving reads alone.
///
/// The size is summed from the snapshot's own node metadata before a byte is
/// fetched, so the rule is decided by the archive, not by what arrived. A
/// missing or short size can only cause a store that would have been allowed —
/// never a wrong read — and a shard larger than the whole quota is refused by
/// the cache's own per-entry ceiling.
///
/// The returned guard restores the previous declaration when the dump ends, so
/// a batch that dumps several sessions in one repository open stays correct.
fn declare_session_scope<'a>(
    body_cache: Option<&'a std::sync::Arc<crate::body_cache::BodyCache>>,
    plaintext_bytes: u64,
) -> Option<crate::body_cache::SessionScope<'a>> {
    body_cache.map(|cache| cache.declare_session(plaintext_bytes))
}

/// sha256 of concatenated source shards on disk (the expected value).
pub fn expected_concat_sha(
    stage_root: &Path,
    machine: &str,
    session_id: &str,
) -> anyhow::Result<String> {
    concat_sha_of(stage_root, machine, session_id)
}

/// Concatenated bytes of all sealed shards of a session (seq order).
pub fn concat_shards(
    stage_root: &Path,
    machine: &str,
    session_id: &str,
) -> anyhow::Result<Vec<u8>> {
    concat_shards_in_dir(&session_shard_dir(stage_root, machine, session_id))
}

/// Concatenated bytes of every sealed shard in one shard directory (seq
/// order). The directory is supplied rather than derived, so a shard set that
/// does not live under `sessions/` — a machine log (ADR-053 D4) — is read by
/// exactly the same code as a session.
pub fn concat_shards_in_dir(dir: &Path) -> anyhow::Result<Vec<u8>> {
    let mut entries = sealed_shard_entries(dir)?;
    entries.sort_by_key(|(seq, _)| *seq);
    let mut all = Vec::new();
    for (_, path) in entries {
        let bytes = fs::read(path)?;
        all.extend_from_slice(&bytes);
    }
    Ok(all)
}

fn concat_sha_of(stage_root: &Path, machine: &str, session_id: &str) -> anyhow::Result<String> {
    let all = concat_shards(stage_root, machine, session_id)?;
    Ok(hex_digest(&Sha256::digest(&all)))
}

// -------------------------------------------------------------------- shards

/// `<stage>/sessions/<machine>/<session_id>` — the partitioned directory.
pub fn session_shard_dir(stage_root: &Path, machine: &str, session_id: &str) -> PathBuf {
    stage_root.join(SESSIONS_DIR).join(machine).join(session_id)
}

/// Stage namespace of the per-machine harness logs (ADR-053 D4). A sibling of
/// `sessions/` and `ext-status/`, never inside either: the session tree is
/// walked by session readers and counters, and `ext-status/` is documented as
/// metadata-only while a machine log is body-tier (ADR-053 D5).
pub const MACHINE_LOGS_DIR: &str = "machine-logs";

/// `<stage>/machine-logs/<machine>/<harness>/<log_id>` — the directory that
/// holds one machine log's sealed generations.
///
/// `<harness>` is the registry harness id and `<log_id>` the log's declared id
/// (`claude-code` / `history`), both validated by the scanner before they get
/// here: they are path components, so an id carrying a separator would place
/// the write outside this namespace.
pub fn machine_log_shard_dir(
    stage_root: &Path,
    machine: &str,
    harness: &str,
    log_id: &str,
) -> PathBuf {
    stage_root
        .join(MACHINE_LOGS_DIR)
        .join(machine)
        .join(harness)
        .join(log_id)
}

/// Sealed generations of one machine log, oldest first.
pub fn machine_log_shard_entries(
    stage_root: &Path,
    machine: &str,
    harness: &str,
    log_id: &str,
) -> anyhow::Result<Vec<(u64, PathBuf)>> {
    let mut entries =
        sealed_shard_entries(&machine_log_shard_dir(stage_root, machine, harness, log_id))?;
    entries.sort_by_key(|(seq, _)| *seq);
    Ok(entries)
}

#[derive(Debug, Deserialize)]
struct AuditRecord {
    file_sha256: Option<String>,
}

/// Collect the `file_sha256` values embedded by the ingest writer in sealed
/// stage shards. Other stage writers legitimately have no such field and are
/// ignored by this metadata-only scan.
pub fn stage_file_sha256s(stage_root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let sessions_root = stage_root.join(SESSIONS_DIR);
    let machines = match fs::read_dir(&sessions_root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", sessions_root.display())),
    };
    let mut out = BTreeSet::new();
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
            for (_, shard) in sealed_shard_entries(&session.path())? {
                let raw = fs::read(&shard)
                    .with_context(|| format!("read stage shard for audit ({})", shard.display()))?;
                for line in raw.split(|byte| *byte == b'\n') {
                    let Ok(record) = serde_json::from_slice::<AuditRecord>(line) else {
                        continue;
                    };
                    if let Some(sha) = record.file_sha256 {
                        out.insert(sha);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Reject a stage containing any machine partition other than `expected`.
/// Machine values are represented by full SHA-256 digests in the diagnostic,
/// never by hostnames.
pub fn validate_stage_machines(stage_root: &Path, expected: &str) -> anyhow::Result<()> {
    let mut unexpected = Vec::new();
    // Both machine-keyed namespaces are checked: the session tree and the
    // machine-log tree (ADR-053 D4). A machine log carries what the user typed,
    // so pushing a stage that holds another machine's machine logs would
    // archive that machine's prompts under this snapshot — the same failure
    // this guard already refuses for sessions.
    for root in [SESSIONS_DIR, MACHINE_LOGS_DIR] {
        let machines = match fs::read_dir(stage_root.join(root)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(e).with_context(|| format!("read {}", stage_root.join(root).display()))
            }
        };
        for entry in machines {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != expected {
                unexpected.push(name);
            }
        }
    }
    if unexpected.is_empty() {
        return Ok(());
    }
    let fingerprints: Vec<String> = unexpected
        .iter()
        .map(|name| machine_fingerprint(name))
        .collect();
    anyhow::bail!(
        "stage machine mismatch: expected_machine_sha256={} unexpected_machine_dirs={} unexpected_machine_sha256={}",
        machine_fingerprint(expected),
        unexpected.len(),
        fingerprints.join(",")
    )
}

/// Privacy-safe machine identity used in diagnostics.
pub fn machine_fingerprint(machine: &str) -> String {
    hex_digest(&Sha256::digest(machine.as_bytes()))
}

/// How many times [`sealed_shard_count_with_token`] has run in this process.
/// Test-only: the collect-once-reuse path asserts a quiet run-once pass
/// performs exactly one stage-shard count, and this is the counter that
/// proves it.
#[doc(hidden)]
pub static SEALED_SHARD_COUNT_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Read [`SEALED_SHARD_COUNT_CALLS`]. Test-only.
#[doc(hidden)]
pub fn sealed_shard_count_calls() -> usize {
    SEALED_SHARD_COUNT_CALLS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Reset [`SEALED_SHARD_COUNT_CALLS`]. Test-only.
#[doc(hidden)]
pub fn reset_sealed_shard_count_calls() {
    SEALED_SHARD_COUNT_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
}

/// How many times [`stage_freshness_token`] has walked the whole sessions
/// tree in this process. Test-only: the in-process handoff path asserts the
/// push preflight never repeats that walk, and this is the counter that
/// proves it.
#[doc(hidden)]
pub static STAGE_TOKEN_WALK_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Read [`STAGE_TOKEN_WALK_CALLS`]. Test-only.
#[doc(hidden)]
pub fn stage_token_walk_calls() -> usize {
    STAGE_TOKEN_WALK_CALLS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Reset [`STAGE_TOKEN_WALK_CALLS`]. Test-only.
#[doc(hidden)]
pub fn reset_stage_token_walk_calls() {
    STAGE_TOKEN_WALK_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
}

/// A freshness token for the sealed-shard tree under `stage/sessions/`: the
/// mtime of the sessions root, of every machine directory, and of every
/// session directory, each paired with its path.
///
/// The token stops at session directories: it never stats shard files, so it
/// stays far cheaper than a count. Adding or removing anything under
/// `sessions/` — a whole session directory, or a shard inside an existing
/// one — changes a tracked directory's mtime and breaks the match, so a count
/// bound to the old token is retaken. A shard whose bytes are replaced in
/// place leaves every directory mtime alone and is not caught, which is safe:
/// the number of shards is unchanged and the backup walks the live tree, so
/// the new bytes are archived regardless.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageFreshnessToken {
    sessions_root: Option<std::time::SystemTime>,
    dirs: Vec<(PathBuf, std::time::SystemTime)>,
}

impl StageFreshnessToken {
    /// True when the stage tree still looks exactly as it did when the token
    /// was taken, so a count bound to this token is still valid. A token that
    /// cannot be recomputed (an unreadable directory) never matches, so the
    /// caller fails closed and recounts.
    pub fn still_matches(&self, stage_root: &Path) -> bool {
        stage_freshness_token(stage_root)
            .map(|current| &current == self)
            // reason: a token that cannot be recomputed must read as "the
            // stage changed", never as "still fresh" — the caller then
            // recounts and fails closed when the retake fails, so an
            // unreadable stage can never be mistaken for a verified one.
            .unwrap_or(false)
    }
}

impl StageFreshnessToken {
    /// True when the sessions root itself still has the mtime it had when the
    /// token was taken. This is the single-point recheck of the in-process
    /// handoff: one `stat`, no tree walk. An unreadable root never matches,
    /// so the caller recounts and fails closed.
    fn sessions_root_still_matches(&self, stage_root: &Path) -> bool {
        let root = stage_root.join(SESSIONS_DIR);
        let current = match fs::metadata(&root) {
            Ok(meta) => meta.modified().ok().map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
            // reason: an unreadable root must read as "changed", never as
            // "still fresh"; the recount that follows fails closed.
            Err(_) => None,
        };
        current == Some(self.sessions_root)
    }
}

/// A sealed-shard count bound to the stage tree it was taken from.
#[derive(Debug, Clone)]
pub struct CountedStageShards {
    /// The number of sealed shards counted.
    pub count: usize,
    /// What the stage tree looked like when the count was taken.
    pub freshness: StageFreshnessToken,
}

impl CountedStageShards {
    /// Take a fresh count of the sealed shards under `stage_root`.
    pub fn count(stage_root: &Path) -> anyhow::Result<Self> {
        let (count, freshness) = sealed_shard_count_with_token(stage_root)?;
        Ok(Self { count, freshness })
    }

    /// The count, but only while the stage tree still matches the token it was
    /// taken from. `None` means the caller must recount — the stage gained or
    /// lost a session's shards since the count, so the old number could be
    /// wrong in the dangerous direction.
    pub fn fresh_count(&self, stage_root: &Path) -> Option<usize> {
        if self.freshness.still_matches(stage_root) {
            Some(self.count)
        } else {
            None
        }
    }
}

impl CountedStageShards {
    /// The count handed off inside one `run-once` pass, rechecked at a single
    /// point: the sessions root's mtime. Between the pass's stage audit and
    /// its push preflight nothing in this process writes under `sessions/`,
    /// and the pass is the stage's only writer, so the per-directory walk of
    /// [`Self::fresh_count`] repeats work the audit just did. A changed root
    /// (a machine directory added or removed) or an unreadable one returns
    /// `None` and the caller recounts. Standalone `push` keeps
    /// [`Self::fresh_count`].
    pub fn handed_off_count(&self, stage_root: &Path) -> Option<usize> {
        if self.freshness.sessions_root_still_matches(stage_root) {
            Some(self.count)
        } else {
            None
        }
    }
}

/// Recompute the freshness token for `stage_root` cheaply. This enumerates the
/// sessions root, every machine directory, and every session directory, and
/// stats each one — it never enumerates bucket contents or stats files, so it
/// is far cheaper than a full [`sealed_shard_count_with_token`] walk.
pub fn stage_freshness_token(stage_root: &Path) -> anyhow::Result<StageFreshnessToken> {
    STAGE_TOKEN_WALK_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let sessions_root = stage_root.join(SESSIONS_DIR);
    let sessions_mtime = match fs::metadata(&sessions_root) {
        Ok(meta) => Some(meta.modified()?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("stat {}", sessions_root.display())),
    };
    let mut dirs: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    if sessions_mtime.is_some() {
        for machine in fs::read_dir(&sessions_root)
            .with_context(|| format!("read {}", sessions_root.display()))?
        {
            let machine = machine?;
            if !machine.file_type()?.is_dir() {
                continue;
            }
            dirs.push((machine.path(), fs::metadata(machine.path())?.modified()?));
            for session in fs::read_dir(machine.path())? {
                let session = session?;
                if session.file_type()?.is_dir() {
                    dirs.push((session.path(), fs::metadata(session.path())?.modified()?));
                }
            }
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(StageFreshnessToken {
        sessions_root: sessions_mtime,
        dirs,
    })
}

/// Count sealed shards across every machine/session in a stage, and return a
/// freshness token binding the count to the stage tree it was taken from.
/// Directories without a shard do not make an archive look non-empty, and
/// unrelated files are ignored. This is the push guard that distinguishes a
/// retained stage with no new content from an empty stage that must not create
/// a snapshot.
pub fn sealed_shard_count_with_token(
    stage_root: &Path,
) -> anyhow::Result<(usize, StageFreshnessToken)> {
    SEALED_SHARD_COUNT_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let sessions_root = stage_root.join(SESSIONS_DIR);
    let machines = match fs::read_dir(&sessions_root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((
                0,
                StageFreshnessToken {
                    sessions_root: None,
                    dirs: Vec::new(),
                },
            ))
        }
        Err(e) => return Err(e).with_context(|| format!("read {}", sessions_root.display())),
    };
    let sessions_mtime = fs::metadata(&sessions_root)?.modified()?;
    let mut count = 0;
    let mut dirs: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    for machine in machines {
        let machine = machine?;
        if !machine.file_type()?.is_dir() {
            continue;
        }
        dirs.push((machine.path(), fs::metadata(machine.path())?.modified()?));
        for session in fs::read_dir(machine.path())? {
            let session = session?;
            if session.file_type()?.is_dir() {
                dirs.push((session.path(), fs::metadata(session.path())?.modified()?));
                count += sealed_shard_entries(&session.path())?.len();
            }
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((
        count,
        StageFreshnessToken {
            sessions_root: Some(sessions_mtime),
            dirs,
        },
    ))
}

/// Count sealed shards across every machine/session in a stage. Directories
/// without a shard do not make an archive look non-empty, and unrelated files
/// are ignored. This is the push guard that distinguishes a retained stage
/// with no new content from an empty stage that must not create a snapshot.
pub fn sealed_shard_count(stage_root: &Path) -> anyhow::Result<usize> {
    sealed_shard_count_with_token(stage_root).map(|(count, _)| count)
}

/// Absolute path of shard `seq` using the default bucket cap.
pub fn shard_path(stage_root: &Path, machine: &str, session_id: &str, seq: u64) -> PathBuf {
    shard_path_with_cap(
        stage_root,
        machine,
        session_id,
        seq,
        DEFAULT_SHARD_BUCKET_CAP,
    )
}

/// Absolute path of shard `seq` with an explicit bucket cap.
pub fn shard_path_with_cap(
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    seq: u64,
    bucket_cap: usize,
) -> PathBuf {
    shard_path_in_dir(
        &session_shard_dir(stage_root, machine, session_id),
        seq,
        bucket_cap,
    )
}

/// Absolute path of shard `seq` inside an already-resolved shard directory.
pub fn shard_path_in_dir(dir: &Path, seq: u64, bucket_cap: usize) -> PathBuf {
    dir.join(shard_bucket_name(seq, bucket_cap))
        .join(shard_filename(seq))
}

/// Bucket name for a one-based shard sequence. Sequence 1..=CAP is `000`.
pub fn shard_bucket_name(seq: u64, bucket_cap: usize) -> String {
    let cap = bucket_cap.max(1) as u64;
    format!("{:03}", seq.saturating_sub(1) / cap)
}

/// `000001.jsonl` style file name for a sequence number.
pub fn shard_filename(seq: u64) -> String {
    format!("{seq:06}{SHARD_SUFFIX}")
}

/// Parse a sealed shard file name back into its sequence number.
pub fn parse_shard_seq(name: &str) -> Option<u64> {
    let base = name.strip_suffix(SHARD_SUFFIX)?;
    if base.len() != 6 || !base.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    base.parse().ok()
}

/// Name of the persisted per-(machine, session) shard sequence counter file,
/// stored next to the sealed shards it governs. The name can never collide
/// with a shard: `parse_shard_seq` requires exactly six digits plus `.jsonl`.
pub const SHARD_SEQ_FILE: &str = "shard-seq";

/// The three semantic outcomes of reading the shard sequence counter.
///
/// Mirrors [`KeyFileState`]: `Missing` is the only outcome that permits
/// seeding the counter from the existing shard set; `Unusable` hard-fails so
/// an unreadable or corrupt counter is never silently treated as 0 — that is
/// exactly how a reclaim would otherwise reset the sequence and collide with
/// archived shards.
#[derive(Debug)]
pub enum ShardSeqState {
    /// The counter file is confirmed absent: the path resolves through real
    /// directories to a missing leaf (never a broken path masquerading as
    /// absence).
    Missing,
    /// The counter was read and parsed successfully.
    Loaded(u64),
    /// The counter path exists but cannot be used; the inner class is actionable.
    Unusable(ShardSeqError),
}

#[derive(Debug)]
pub enum ShardSeqError {
    Read(anyhow::Error),
    Parse(anyhow::Error),
}

impl ShardSeqError {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::Read(error) | Self::Parse(error) => error,
        }
    }
}

/// Path of the shard sequence counter for one (machine, session).
pub fn shard_seq_file(stage_root: &Path, machine: &str, session_id: &str) -> PathBuf {
    shard_seq_file_in_dir(&session_shard_dir(stage_root, machine, session_id))
}

/// Path of the shard sequence counter of an already-resolved shard directory.
pub fn shard_seq_file_in_dir(dir: &Path) -> PathBuf {
    dir.join(SHARD_SEQ_FILE)
}

/// File name of the per-session captured-start record (ADR-054 D4): the
/// codebuff chat directory name's own RFC 3339 UTC instant plus its source,
/// written beside the sealed shards so the manifest's regenerated rows carry
/// the recorded value instead of losing it. Same collision safety as
/// `shard-seq`: never a shard shape, so every shard walk ignores it.
pub const CAPTURED_START_FILE: &str = "captured-start";

/// Prefix of the raw sidecar files a session-directory whitelist rule seals
/// beside the transcript under the same session identity (ADR-054 D5/D9).
/// Content-addressed (`extra-<name>.<sha256-12>`), append-only in the stage:
/// a changed sidecar lands as a new file and an unchanged one is not
/// rewritten — the same one-generation-per-observation shape the sealed
/// shards keep. Never a shard shape, so shard counting, manifest
/// concatenation and reclamation's shard walk all ignore them.
pub const EXTRA_FILE_PREFIX: &str = "extra-";

/// True for every sealed sidecar file name (see [`EXTRA_FILE_PREFIX`]).
pub fn is_extra_file(name: &str) -> bool {
    name.starts_with(EXTRA_FILE_PREFIX)
}

/// Write a session's captured-start record beside its sealed shards.
/// Idempotent: an existing identical record is left untouched, and an
/// existing *different* record is overwritten in place — the record is the
/// stamp of a fact already captured, not a history of stamps, and a second
/// pass that recomputes the same fact must not churn the stage.
pub fn write_captured_start(
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    record: &crate::manifest::CapturedStart,
) -> anyhow::Result<()> {
    let dir = session_shard_dir(stage_root, machine, session_id);
    write_captured_start_in_dir(&dir, record)
}

/// [`write_captured_start`] for an already-resolved session directory.
pub fn write_captured_start_in_dir(
    dir: &Path,
    record: &crate::manifest::CapturedStart,
) -> anyhow::Result<()> {
    let path = dir.join(CAPTURED_START_FILE);
    let body = serde_json::to_vec(record).context("serialize captured-start record")?;
    if let Ok(existing) = fs::read(&path) {
        if existing == body {
            return Ok(());
        }
    }
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let tmp = dir.join(format!(".{CAPTURED_START_FILE}.tmp"));
    fs::write(&tmp, &body).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, &path)
        .with_context(|| format!("rename {} -> {}", tmp.display(), path.display()))?;
    Ok(())
}

/// Read a session's captured-start record from its stage directory. Absent
/// or unparseable records observe nothing — an unknown start time, never a
/// fabricated one — so `None` covers both, deliberately.
pub fn read_captured_start_in_dir(
    dir: &Path,
) -> anyhow::Result<Option<crate::manifest::CapturedStart>> {
    let path = dir.join(CAPTURED_START_FILE);
    match fs::read(&path) {
        Ok(body) => serde_json::from_slice(&body).with_context(|| {
            format!("parse captured-start record {} (deleting or leaving it makes the session start unknown, which is honest)", path.display())
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

/// Seal one raw whitelist sidecar file under the same session identity
/// (ADR-054 D5/D9): the bytes land in the session's own stage directory as
/// `extra-<name>.<sha256-12>`, already content-addressed by the caller's
/// digest. Returns `true` when a new file was written and `false` when this
/// content is already sealed — an unchanged sidecar must not rewrite the
/// stage, and a changed one appends a new generation like a shard does.
pub fn write_session_extra_file(
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    name: &str,
    bytes: &[u8],
) -> anyhow::Result<bool> {
    // The sidecar's own name is part of the sealed file's name, so two
    // declared files can never collide. The digest keeps distinct contents
    // distinct, same argument as the shard sequence but keyed on bytes.
    let digest12: String = hex_digest(&Sha256::digest(bytes))
        .chars()
        .take(12)
        .collect();
    let file_name = format!("{EXTRA_FILE_PREFIX}{name}.{digest12}");
    let dir = session_shard_dir(stage_root, machine, session_id);
    let path = dir.join(&file_name);
    if path.is_file() {
        return Ok(false);
    }
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let tmp = dir.join(format!(".{file_name}.tmp"));
    fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, &path)
        .with_context(|| format!("rename {} -> {}", tmp.display(), path.display()))?;
    Ok(true)
}

/// Decide whether a `NotFound` from reading the shard sequence file really
/// means "the counter is not there", or only means "the path could not be
/// resolved". The two are the same error on Windows: `ERROR_PATH_NOT_FOUND`
/// is folded into `io::ErrorKind::NotFound`, so a path component that is a
/// regular file looks exactly like a missing counter. (Mirrors
/// `sqlite_probe::confirm_absence`, which keeps the same promise.)
///
/// Absence is *confirmed*, never inferred: walk up until some ancestor exists
/// and require it to be a directory. An ancestor that exists but is not a
/// directory is a shape error. Ancestors that are themselves absent are fine —
/// a session that was never written has no directory at all, and that is
/// genuine absence, not a failure.
fn confirm_shard_seq_absence(path: &Path) -> Result<(), std::io::Error> {
    let mut ancestor = path.parent();
    while let Some(dir) = ancestor {
        match fs::metadata(dir) {
            Ok(md) if md.is_dir() => return Ok(()),
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotADirectory,
                    format!(
                        "path component {} is not a directory, so the absence of {} is unproven",
                        dir.display(),
                        path.display()
                    ),
                ))
            }
            // This ancestor is absent too; keep walking. The whole subtree
            // simply may not exist.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ancestor = dir.parent(),
            Err(e) => return Err(e),
        }
    }
    // Ran out of ancestors without meeting anything: nothing along the path
    // exists, which is absence, not failure.
    Ok(())
}

/// Read and classify the shard sequence counter without losing the filesystem
/// error kind. `Missing` is produced only by a *confirmed* absence: the
/// `NotFound` must survive [`confirm_shard_seq_absence`], which walks up to
/// the first existing ancestor and requires it to be a directory. Anything
/// else — including a `NotFound` caused by a path component being a regular
/// file, which Windows folds into the same error code — is `Unusable` and must
/// be repaired, not treated as zero.
pub fn load_shard_seq_state(stage_root: &Path, machine: &str, session_id: &str) -> ShardSeqState {
    load_shard_seq_state_in_dir(&shard_seq_file(stage_root, machine, session_id))
}

/// [`load_shard_seq_state`] for an already-resolved counter path. The counter
/// and the shards it numbers always live in one directory, so a shard set
/// outside `sessions/` reads its counter through the same classification.
pub fn load_shard_seq_state_in_dir(path: &Path) -> ShardSeqState {
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Windows maps a path whose component is a regular file to the
            // same `NotFound` as a genuinely absent file. Absence must be
            // confirmed — a broken path is an unknown, never a fresh counter.
            return match confirm_shard_seq_absence(&path) {
                Ok(()) => ShardSeqState::Missing,
                Err(shape) => ShardSeqState::Unusable(ShardSeqError::Read(
                    anyhow::Error::new(shape).context(format!(
                        "cannot read shard sequence file {} (do not delete this file)",
                        path.display()
                    )),
                )),
            };
        }
        Err(error) => {
            return ShardSeqState::Unusable(ShardSeqError::Read(
                anyhow::Error::new(error).context(format!(
                    "cannot read shard sequence file {} (do not delete this file)",
                    path.display()
                )),
            ));
        }
    };
    match raw.trim().parse::<u64>() {
        Ok(seq) => ShardSeqState::Loaded(seq),
        Err(error) => ShardSeqState::Unusable(ShardSeqError::Parse(
            anyhow::Error::new(error).context(format!(
                "cannot parse shard sequence file {} (do not delete this file)",
                path.display()
            )),
        )),
    }
}

/// Highest shard sequence already present in one shard directory (0 when none).
///
/// Seeds the counter on first run so a pre-existing stage migrates seamlessly:
/// an existing stage already has shards, so the counter must never start at 0.
/// The directory is supplied rather than derived, so a machine log's
/// generations (ADR-053 D4) are numbered by exactly the session rule: its own
/// directory, its own counter, and a stage reclaim that removed already
/// archived generations must not reset the next sequence (ADR-020 Phase 2).
pub fn derive_shard_high_water_in_dir(dir: &Path) -> anyhow::Result<u64> {
    Ok(sealed_shard_entries(dir)?
        .into_iter()
        .map(|(seq, _)| seq)
        .max()
        // reason: the `?` above has already turned any read failure into an
        // error, so reaching here means the entry list is provably empty and 0
        // is the honest "no shards yet" high-water mark.
        .unwrap_or(0))
}

/// Persist the shard sequence counter durably: temp file -> fsync -> rename,
/// plus an fsync of the parent directory so the rename survives a power cut.
///
/// The counter is written BEFORE the shard it numbers, so the on-disk
/// high-watermark is never behind the shard set it governs — a stage reclaim
/// that deletes shard files can therefore never reset the next sequence
/// (ADR-020 Phase 2).
fn persist_shard_seq_in_dir(path: &Path, seq: u64) -> anyhow::Result<()> {
    let parent = path.parent().expect("shard seq file has a parent");
    fs::create_dir_all(parent)
        .with_context(|| format!("create shard seq directory {}", parent.display()))?;
    let tmp = parent.join(format!(".{}.tmp", SHARD_SEQ_FILE));
    if tmp.exists() {
        fs::remove_file(&tmp)?;
    }
    let mut f = fs::File::create(&tmp)
        .with_context(|| format!("create shard seq temp file {}", tmp.display()))?;
    f.write_all(seq.to_string().as_bytes())
        .with_context(|| format!("write shard seq temp file {}", tmp.display()))?;
    f.sync_all()
        .with_context(|| format!("fsync shard seq temp file {}", tmp.display()))?;
    drop(f);
    fs::rename(&tmp, &path)
        .with_context(|| format!("move shard seq into place {}", path.display()))?;
    // Without this the rename can still be lost on a power cut, i.e. the
    // counter would reset to the pre-rename value (or vanish) next boot.
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("fsync shard seq directory {}", parent.display()))?;
    Ok(())
}

/// Reserve the next sequence number for a sealed session shard set and persist
/// the advanced high-watermark counter before the caller writes the shard.
///
/// The counter, not the directory listing, is the source of sequence numbers:
/// a stage reclaim that deletes already-archived shard files must not make the
/// next sequence fall back and collide with archived shards (ADR-020 Phase 2).
/// On first run the counter does not exist yet, so the initial high-watermark
/// is derived from the shards already on disk (seamless migration — never 0).
pub fn next_shard_seq(stage_root: &Path, machine: &str, session_id: &str) -> anyhow::Result<u64> {
    next_shard_seq_in_dir(&session_shard_dir(stage_root, machine, session_id))
}

/// [`next_shard_seq`] for an already-resolved shard directory, so a machine
/// log's generations share the session rule exactly.
pub fn next_shard_seq_in_dir(dir: &Path) -> anyhow::Result<u64> {
    let counter = shard_seq_file_in_dir(dir);
    let high_water = match load_shard_seq_state_in_dir(&counter) {
        ShardSeqState::Missing => derive_shard_high_water_in_dir(dir)?,
        ShardSeqState::Loaded(seq) => seq,
        ShardSeqState::Unusable(error) => return Err(error.into_anyhow()),
    };
    let next = high_water + 1;
    persist_shard_seq_in_dir(&counter, next)?;
    Ok(next)
}

/// Append a batch of lines as a new sealed shard. Returns the shard's file
/// name. Callers must never append to a returned shard again (sealing rule).
pub fn write_sealed_shard(
    writer: StageWriter,
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    lines: &[String],
) -> anyhow::Result<String> {
    write_sealed_shard_with_cap(
        writer,
        stage_root,
        machine,
        session_id,
        lines,
        DEFAULT_SHARD_BUCKET_CAP,
    )
}

/// Append a batch of lines as a new sealed shard in the bucket selected by its
/// sequence. Existing shards are never moved when the cap changes.
pub fn write_sealed_shard_with_cap(
    writer: StageWriter,
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    lines: &[String],
    bucket_cap: usize,
) -> anyhow::Result<String> {
    let bytes: Vec<Vec<u8>> = lines.iter().map(|line| line.as_bytes().to_vec()).collect();
    write_sealed_shard_bytes_with_cap(writer, stage_root, machine, session_id, &bytes, bucket_cap)
}

/// Append a batch of arbitrary UTF-8-independent line bytes as one sealed
/// shard. Each item is written followed by exactly one newline. The final
/// shard is installed atomically, so a crash cannot leave a file that the
/// next `push` mistakes for a complete sealed shard.
pub fn write_sealed_shard_bytes_with_cap(
    writer: StageWriter,
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    lines: &[Vec<u8>],
    bucket_cap: usize,
) -> anyhow::Result<String> {
    write_sealed_shard_bytes_with_repeat_policy(
        writer, stage_root, machine, session_id, lines, bucket_cap, false,
    )
}

/// Seal a source capture even when its bytes equal an earlier shard.
/// JSONL collection uses this for validated appended bytes or a fresh source
/// whose provenance cannot establish cross-root event identity. Other paths
/// use the idempotent default writer.
pub fn write_sealed_shard_bytes_allow_exact_repeat_with_cap(
    writer: StageWriter,
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    lines: &[Vec<u8>],
    bucket_cap: usize,
) -> anyhow::Result<String> {
    write_sealed_shard_bytes_with_repeat_policy(
        writer, stage_root, machine, session_id, lines, bucket_cap, true,
    )
}

fn write_sealed_shard_bytes_with_repeat_policy(
    writer: StageWriter,
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    lines: &[Vec<u8>],
    bucket_cap: usize,
    allow_exact_repeat: bool,
) -> anyhow::Result<String> {
    let raw = seal_framed_lines(lines);
    write_sealed_shard_raw_with_policy(
        writer,
        stage_root,
        machine,
        session_id,
        &raw,
        bucket_cap,
        allow_exact_repeat,
    )
}

/// Frame lines the way every sealed shard frames them: each item followed by
/// exactly one newline.
fn seal_framed_lines(lines: &[Vec<u8>]) -> Vec<u8> {
    let mut raw = Vec::new();
    for line in lines {
        raw.extend_from_slice(line);
        raw.push(b'\n');
    }
    raw
}

/// Seal one machine log's newly captured lines under the machine-log namespace
/// (ADR-053 D2/D4).
///
/// The same writer, the same bucket cap and the same per-directory sequence
/// counter as a session shard — the directory is the only difference, which is
/// what "sealed with the existing shard writer" means. `allow_exact_repeat`
/// carries the JSONL meaning it has for sessions: bytes appended after a
/// validated prefix hash may legitimately repeat earlier bytes, and they are
/// still sealed rather than collapsed.
///
/// Deliberately **not** routed through `audit_store::record_collected_shard`:
/// that join projects a session's *messages* into the audit sidecar, and a
/// machine log has no assistant side to project — only what the user typed
/// (ADR-053 D1/D6). Fidelity for these captures is stamped next to the shard
/// by the collector (`machine-log@1`, `source: captured`, `value: raw`), which
/// is ADR-051's capture-time stamp, not a declared default.
pub fn write_sealed_machine_log_shard(
    stage_root: &Path,
    machine: &str,
    harness: &str,
    log_id: &str,
    lines: &[Vec<u8>],
    bucket_cap: usize,
    allow_exact_repeat: bool,
) -> anyhow::Result<String> {
    assert_stage_writer_audited(StageWriter::Collect)?;
    let raw = seal_framed_lines(lines);
    let dir = machine_log_shard_dir(stage_root, machine, harness, log_id);
    let written = crate::shard_writer::write_shard_in_dir(
        &dir,
        bucket_cap,
        crate::shard_writer::ShardSource::Store {
            raw: &raw,
            writer: StageWriter::Collect,
            allow_exact_repeat,
        },
        &[harness, log_id],
        stage_root,
    )?;
    Ok(written.filename())
}

/// Install `raw` verbatim as the next sealed shard — no line framing is added.
///
/// This is what a *restore* needs: a shard copied back from a destination has
/// to land byte-for-byte, or the concatenated sha256 that both the stage and
/// the archive compute independently stops matching and every cursor speaking
/// for that session becomes unverifiable.
pub fn write_sealed_shard_raw_with_cap(
    writer: StageWriter,
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    raw: &[u8],
    bucket_cap: usize,
) -> anyhow::Result<String> {
    write_sealed_shard_raw_with_policy(
        writer, stage_root, machine, session_id, raw, bucket_cap, false,
    )
}

fn write_sealed_shard_raw_with_policy(
    writer: StageWriter,
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    raw: &[u8],
    bucket_cap: usize,
    allow_exact_repeat: bool,
) -> anyhow::Result<String> {
    assert_stage_writer_audited(writer)?;
    let written = crate::shard_writer::write_shard(
        stage_root,
        machine,
        session_id,
        bucket_cap,
        crate::shard_writer::ShardSource::Store {
            raw,
            writer,
            allow_exact_repeat,
        },
    )?;
    let filename = written.filename();
    if writer == StageWriter::Collect {
        if let Some(key) = crate::audit_store::configured_policy(stage_root)? {
            crate::audit_store::record_collected_shard(
                stage_root, machine, session_id, &filename, &key,
            )?;
        }
    }
    Ok(filename)
}

/// Find an already sealed shard with the same SHA-256 in one session.
pub fn find_duplicate_shard(
    stage_root: &Path,
    machine: &str,
    session_id: &str,
    raw: &[u8],
) -> anyhow::Result<Option<String>> {
    find_duplicate_shard_in_dir(&session_shard_dir(stage_root, machine, session_id), raw)
}

/// [`find_duplicate_shard`] inside an already-resolved shard directory. A
/// machine log's captured bytes are deduplicated by the same rule: a capture
/// that repeats an earlier generation byte-for-byte is only idempotent for
/// callers that say so (see `allow_exact_repeat` in the writer).
pub fn find_duplicate_shard_in_dir(dir: &Path, raw: &[u8]) -> anyhow::Result<Option<String>> {
    let mut existing = sealed_shard_entries(dir)?;
    existing.sort_by_key(|(seq, _)| *seq);
    let wanted_hash = Sha256::digest(raw);
    for (seq, path) in existing {
        let existing_bytes = fs::read(&path).with_context(|| {
            format!("read existing shard {} for duplicate check", path.display())
        })?;
        if Sha256::digest(&existing_bytes) == wanted_hash {
            return Ok(Some(shard_filename(seq)));
        }
    }
    Ok(None)
}

/// Environment variable the **index builders** read: set it to a non-empty value
/// other than `0`, `false`, `no` or `off` and an activity or full-text index
/// keeps every sealed shard instead of folding proven re-seal copies.
///
/// The CLI has its own explicit `--no-collapse` flag on `read` and `export`;
/// this variable is the same opt-out for the index paths, which have no flag of
/// their own. It is read per build and changes nothing that is stored.
pub const KEEP_ALL_SHARDS_ENV: &str = "CHAT_STASHER_NO_COLLAPSE";

/// How a reader joins a session's sealed shards into its body.
///
/// The default is [`Self::Collapse`]: copies that a **re-seal** leaves behind
/// are folded to the kept original, and nothing else ever is. The re-seal
/// evidence is the shard's own archived sequence number — a copy is folded
/// only when the kept shard it byte-replays carries the same sequence number
/// (see [`duplicate_shard_indices_sequenced`]), which is what a second
/// machine instance re-collecting after a total local loss produces: the
/// fresh stage re-seals the same sequence files under a different stage root,
/// a whole re-seal included. A shard whose bytes merely repeat an earlier
/// turn stays in the read — a genuine consecutive repeat is new content the
/// collector deliberately admitted, and no reader may drop it on content
/// alone. The stored shards are never touched either way — this decides only
/// what the reader returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DuplicateShardPolicy {
    /// Fold a proven re-seal copy — the kept shard it replays shares its
    /// sequence number ([`duplicate_shard_indices_sequenced`]) — and keep
    /// every other shard.
    #[default]
    Collapse,
    /// Keep every shard, re-seal copies included. The opt-out.
    KeepAll,
}

impl DuplicateShardPolicy {
    /// The policy [`KEEP_ALL_SHARDS_ENV`] asks for in this process.
    pub fn from_env() -> Self {
        Self::from_env_value(std::env::var_os(KEEP_ALL_SHARDS_ENV).as_deref())
    }

    /// The policy a variable's *value* asks for. An unset, empty, `0`, `false`,
    /// `no` or `off` value is [`Self::Collapse`]; anything else is
    /// [`Self::KeepAll`]. Split out from [`Self::from_env`] so a test can decide
    /// a value without mutating the process environment.
    pub fn from_env_value(value: Option<&std::ffi::OsStr>) -> Self {
        let keep = match value {
            None => false,
            Some(value) => {
                let value = value.to_string_lossy();
                let value = value.trim();
                !value.is_empty()
                    && !matches!(
                        value.to_ascii_lowercase().as_str(),
                        "0" | "false" | "no" | "off"
                    )
            }
        };
        if keep {
            Self::KeepAll
        } else {
            Self::Collapse
        }
    }

    /// Whether a reader following this policy folds proven re-seal copies.
    pub fn collapses(self) -> bool {
        matches!(self, Self::Collapse)
    }
}

/// Tail-replay candidates: each later shard (or run of shards) that
/// byte-replays part of the kept sequence, paired with the kept shard it
/// replays shard-by-shard.
///
/// Sequence order is the caller's order. A replay shard must equal its
/// corresponding kept shard, never merely a concatenated byte range: a run
/// matches when it reproduces any trailing part of the kept sequence — the
/// complete sequence included (a whole re-seal) or a trailing partial run (a
/// re-collect after a total local loss re-seals only what it cannot prove
/// held, so a source that was archived as several shards replays its own
/// tail). A repeated shard that does not continue matching the kept
/// sequence's tail is not a candidate: `A,B,A` never matches, and neither does
/// a later shard whose bytes merely extend or repeat bytes earlier in the
/// body, so a prefix or substring cannot turn new content into a replay.
///
/// Matching bytes is only the *candidate* half; see
/// [`duplicate_shard_indices_sequenced`] for the rule a collapse read applies
/// to these candidates and why.
fn tail_replay_partners<T: Eq>(shards: &[T]) -> Vec<(usize, usize)> {
    let mut duplicates = Vec::new();
    let mut preceding = Vec::new();
    let mut index = 0;
    while index < shards.len() {
        // The longest run starting here that reproduces a tail of the kept
        // sequence, shard by shard. The complete sequence is the maximal
        // tail, so a whole-sequence replay matches exactly as before.
        let mut replay = 0;
        let mut replay_tail = preceding.len();
        let bounded = preceding.len().min(shards.len() - index);
        for len in (1..=bounded).rev() {
            let tail = preceding.len() - len;
            if (0..len).all(|offset| shards[index + offset] == shards[preceding[tail + offset]]) {
                replay = len;
                replay_tail = tail;
                break;
            }
        }
        if replay > 0 {
            for offset in 0..replay {
                duplicates.push((index + offset, preceding[replay_tail + offset]));
            }
            index += replay;
            continue;
        }
        preceding.push(index);
        index += 1;
    }
    duplicates
}

/// Indices in later runs that replay the tail of the preceding shard
/// sequence — the pure content detector over shard bodies alone.
///
/// This answers "which later shards byte-replay the kept tail", nothing more.
/// It is not a folding rule and no production reader drops shards on this
/// answer alone anymore (W1065 rework): without the sealed shards' sequence
/// evidence it cannot tell a machine's re-seal from a genuine repeated turn,
/// and a wrong guess eats a user message.
pub fn duplicate_shard_indices<T: Eq>(shards: &[T]) -> Vec<usize> {
    tail_replay_partners(shards)
        .into_iter()
        .map(|(index, _)| index)
        .collect()
}

/// Which tail-replay candidates a [`DuplicateShardPolicy::Collapse`] read may
/// fold out, as indices into the same order the caller passes.
///
/// This is the folding rule (W1065 rework, verdict H1). The re-seal evidence is
/// the shard's own archived sequence number: a candidate is folded only when
/// it carries the **same sequence number** as the kept shard it byte-replays.
/// One stage directory holds one file per sequence number, so two entries for
/// the same number cannot come from one stage — they are two *instances* of
/// the machine, two stage roots, and the second collector re-sealed the
/// sequence file the first instance had already sealed: the total-local-loss
/// re-collect shape. A whole re-seal replays the complete sequence number for
/// number and folds the same way.
///
/// A candidate whose sequence number differs from the shard it replays is a
/// **genuine consecutive repeat**: validated incremental collection
/// (`base_offset > 0`) deliberately lets a real turn whose bytes equal an
/// earlier turn into the archive (`allow_exact_repeat`), and those shards take
/// the *next* sequence number. Folding one would silently drop a user
/// message from every reader, so it stays.
///
/// A missing or ambiguous sequence (`None`) carries no evidence, and no
/// evidence keeps the shard: when the archive cannot prove a re-seal, the
/// duplicate stays in the read rather than risk user content. The vault stays
/// honest in the other direction too — a proven re-seal that a
/// provenance observation binds as distinct content is still rescued by the
/// observation gate that sits over this rule (see
/// [`crate::provenance::verified_observation_sequences`]).
pub fn duplicate_shard_indices_sequenced<T: Eq>(shards: &[(Option<u64>, T)]) -> Vec<usize> {
    let bodies: Vec<&T> = shards.iter().map(|(_, body)| body).collect();
    tail_replay_partners(&bodies)
        .into_iter()
        .filter(|(index, partner)| {
            matches!((shards[*index].0, shards[*partner].0), (Some(dup), Some(kept)) if dup == kept)
        })
        .map(|(index, _)| index)
        .collect()
}

/// Apply a [`DuplicateShardPolicy`] to a session's sealed shards: drop the
/// copies a re-seal leaves behind under [`DuplicateShardPolicy::Collapse`] —
/// and only those, per [`duplicate_shard_indices_sequenced`] — or return
/// every shard unchanged under [`DuplicateShardPolicy::KeepAll`].
///
/// `sequences` carries each shard's parsed sequence number in the same order
/// as `shards`; it is the re-seal evidence the collapse rule needs, so a
/// caller that has no sequence numbers (and therefore no evidence) folds
/// nothing under the collapse policy either.
pub fn select_shard_bodies_sequenced(
    shards: Vec<Vec<u8>>,
    sequences: &[Option<u64>],
    policy: DuplicateShardPolicy,
) -> Vec<Vec<u8>> {
    if !policy.collapses() {
        return shards;
    }
    assert_eq!(
        shards.len(),
        sequences.len(),
        "shard bodies and sequence numbers must stay aligned"
    );
    let paired: Vec<(Option<u64>, Vec<u8>)> = sequences.iter().copied().zip(shards).collect();
    let duplicates: BTreeSet<_> = duplicate_shard_indices_sequenced(&paired)
        .into_iter()
        .collect();
    paired
        .into_iter()
        .enumerate()
        .filter_map(|(index, (_, body))| (!duplicates.contains(&index)).then_some(body))
        .collect()
}

/// The contiguous runs in a list of folded shard indices, each as
/// `(first_index, shard_count)` in sequence order.
///
/// The indices come from a fold decision a reader already made (the
/// session reports carry theirs), so grouping them lets the repair
/// inventory name each run rather than a flat count, without re-deriving the
/// fold a second time. An empty list names no run.
pub fn grouped_shard_runs(indices: &[usize]) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for index in indices {
        match runs.last_mut() {
            Some((start, len)) if *start + *len == *index => *len += 1,
            _ => runs.push((*index, 1)),
        }
    }
    runs
}

/// Find sealed shards in both layouts: legacy files directly under the
/// session directory and new files one directory below it. The result carries
/// the parsed global sequence so callers can sort across buckets.
pub fn sealed_shard_entries(session_dir: &Path) -> anyhow::Result<Vec<(u64, PathBuf)>> {
    let mut out = Vec::new();
    let rd = match fs::read_dir(session_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => {
            return Err(e)
                .with_context(|| format!("read session shard dir {}", session_dir.display()))
        }
    };
    for entry in rd {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_file() {
            if let Some(seq) = parse_shard_seq(&entry.file_name().to_string_lossy()) {
                out.push((seq, path));
            }
        } else if file_type.is_dir() {
            for child in fs::read_dir(&path)? {
                let child = child?;
                if !child.file_type()?.is_file() {
                    continue;
                }
                if let Some(seq) = parse_shard_seq(&child.file_name().to_string_lossy()) {
                    out.push((seq, child.path()));
                }
            }
        }
    }
    Ok(out)
}

// ----------------------------------------------------------- rustic's cache

/// Where `rustic_core` keeps this machine's local metadata cache.
///
/// Opens honour the per-config cache knobs ([`StoreConfig::cache_dir`],
/// [`StoreConfig::no_cache`]); when neither is set they behave exactly like the
/// `RepositoryOptions::default()` this list used to document — cache enabled,
/// falling back to `dirs::cache_dir()/rustic` (rustic_core-0.12.0
/// `src/backend/cache.rs:261`, `src/repository.rs:549`). `dirs` spells that
/// directory differently per platform, and on Windows it is not under `$HOME`
/// at all (dirs-6.0.0 `src/win.rs:10` → `known_folder_local_app_data()`).
///
/// The cache holds metadata only — snapshots, index, and *tree* packs
/// (rustic_core-0.12.0 `src/backend.rs:82`, `src/blob.rs:54`) — so anything
/// that needs to observe a repository whose metadata has changed underneath it
/// has to find this directory, and must not guess at it from `$HOME`.
///
/// A list, not one path: the Windows spelling cannot be exercised from the
/// other two platforms, so an extra candidate is cheap insurance — callers
/// match on content, and a candidate that does not exist costs nothing.
pub fn rustic_cache_roots() -> Vec<PathBuf> {
    crate::scanner::user_cache_dirs()
        .into_iter()
        .map(|base| base.join("rustic"))
        .collect()
}

// ------------------------------------------------------------------- keys

/// Serialise a `MasterKey` (it is `serde.Deserialize`d from the same json by
/// `parse_key`). The masterkey is the repository's only key — losing it means
/// the repo is unreadable forever (verified in spike A6).
pub fn serialize_key(mk: &MasterKey) -> anyhow::Result<String> {
    Ok(serde_json::to_string_pretty(mk)?)
}

pub fn parse_key(raw: &str) -> anyhow::Result<MasterKey> {
    Ok(serde_json::from_str(raw)?)
}

/// The three semantic outcomes of opening the key path.
///
/// This is deliberately not folded into anyhow::Result: adding context to a
/// plain error makes it unsafe for the repo-init caller to distinguish
/// NotFound from an existing file that could not be read or parsed. Missing
/// is the only outcome that permits key creation; Unusable keeps read and
/// parse failures separate so the user gets the right repair instruction.
#[derive(Debug)]
pub enum KeyFileState {
    /// The key path does not exist (io::ErrorKind::NotFound).
    Missing,
    /// The key was read and parsed successfully.
    Loaded(MasterKey),
    /// The path exists but cannot be used; the inner class is actionable.
    Unusable(KeyFileError),
}

#[derive(Debug)]
pub enum KeyFileError {
    Read(anyhow::Error),
    Parse(anyhow::Error),
}

impl KeyFileError {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::Read(error) | Self::Parse(error) => error,
        }
    }
}

/// Write the masterkey to `cfg.key_file`, owner-readable only where the
/// platform can express that, and **do not return `Ok` until it is on the
/// disk**.
///
/// The mode is set *when the file is created*, not afterwards: a `write` then
/// `set_permissions` pair leaves a window in which the only key to the whole
/// archive is world-readable, and that window is exactly what an unprivileged
/// process on a shared machine would wait for. On platforms without unix modes
/// the file inherits whatever the filesystem gives it, and
/// `docs-dev/threat-model.md` says so rather than implying protection we do not
/// provide.
///
/// Durability is part of the contract, not a bonus: this function's `Ok` is
/// what the CLI turns into the words "masterkey created+persisted", and the
/// caller then writes an archive that *only this key can ever open*. A plain
/// `write` that is still in the page cache would make those words a lie after a
/// power cut — the archive would survive and the key would not. So the key goes
/// down the same route as a sealed shard (`seal_shard`): temp file -> fsync ->
/// rename, plus an fsync of the directory so the rename itself is durable.
pub fn persist_key_file(cfg: &StoreConfig, mk: &MasterKey) -> anyhow::Result<()> {
    let parent = cfg
        .key_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = cfg
        .key_file
        .file_name()
        .with_context(|| {
            format!(
                "masterkey path has no file name: {}",
                cfg.key_file.display()
            )
        })?
        .to_owned();
    fs::create_dir_all(&parent)
        .with_context(|| format!("create masterkey directory {}", parent.display()))?;
    // The directory listing alone reveals nothing secret, but a 0700 parent
    // keeps the key out of reach even if a later write forgets its own mode.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        #[allow(
            clippy::let_underscore_must_use,
            reason = "This existing Unix hardening call is intentionally best-effort; key serialization and the write remain fallible below."
        )]
        let _ = fs::set_permissions(&parent, fs::Permissions::from_mode(0o700));
    }
    let body = serialize_key(mk)?;
    let tmp = parent.join(format!(".{}.tmp", name.to_string_lossy()));

    {
        #[cfg(unix)]
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut f = options
            .open(&tmp)
            .with_context(|| format!("create masterkey file {}", tmp.display()))?;
        // A leftover temp file keeps its old mode when reopened, so tighten it
        // before any key material is written into it.
        #[cfg(unix)]
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        f.write_all(body.as_bytes())
            .with_context(|| format!("write masterkey file {}", tmp.display()))?;
        f.sync_all()
            .with_context(|| format!("fsync masterkey file {}", tmp.display()))?;
    }

    fs::rename(&tmp, &cfg.key_file)
        .with_context(|| format!("move masterkey into place {}", cfg.key_file.display()))?;

    // Without this the rename can still be lost on a power cut, i.e. the key
    // file would simply not exist next boot. Failing here is deliberate: an
    // unproven key is not a persisted key.
    #[cfg(unix)]
    fs::File::open(&parent)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("fsync masterkey directory {}", parent.display()))?;

    Ok(())
}

/// Load the masterkey from `cfg.key_file` (error when missing).
pub fn load_key_file(cfg: &StoreConfig) -> anyhow::Result<MasterKey> {
    match load_key_file_state(cfg) {
        KeyFileState::Missing => Err(anyhow!(
            "cannot read masterkey file {} (lost key?)",
            cfg.key_file.display()
        )),
        KeyFileState::Loaded(mk) => Ok(mk),
        KeyFileState::Unusable(error) => Err(error.into_anyhow()),
    }
}

/// Read and classify the masterkey without losing the filesystem error kind.
pub fn load_key_file_state(cfg: &StoreConfig) -> KeyFileState {
    let raw = match fs::read_to_string(&cfg.key_file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return KeyFileState::Missing;
        }
        Err(error) => {
            return KeyFileState::Unusable(KeyFileError::Read(anyhow::Error::new(error).context(
                format!("cannot read masterkey file {}", cfg.key_file.display()),
            )));
        }
    };
    match parse_key(&raw) {
        Ok(mk) => KeyFileState::Loaded(mk),
        Err(error) => KeyFileState::Unusable(KeyFileError::Parse(error.context(format!(
            "cannot parse masterkey file {}",
            cfg.key_file.display()
        )))),
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// A second `impl` block, kept at the end of the file on purpose: several
// documents cite this file by line range (`docs-dev/privacy.md`,
// `docs-dev/threat-model.md`, `README.md`, `docs-dev/install.md`), so code added
// anywhere above the last cited line re-numbers anchors that have not changed
// — the same reason `Cargo.toml` appends dependencies instead of inserting
// them. Nothing here needs to sit beside its siblings.
impl StoreConfig {
    /// The option map handed to a remote backend: the connections cap plus the
    /// destination's own options, values untouched, plus a default filesystem
    /// atomic staging directory when the destination does not supply one.
    ///
    /// Split out of `Store::backends` so a test can assert what reaches the
    /// backend without opening anything. The credential switches are why that
    /// matters: `disable_config_load` and `disable_ec2_metadata` are the
    /// backend's own booleans (opendal-service-s3 0.57.0 `src/backend.rs` lines
    /// 856-861), this tool holds options as the strings a TOML file holds, and
    /// the backend reads them through a deserialiser that accepts `"true"` and
    /// `"on"` (`opendal-core-0.57.0 src/raw/serde_util.rs` lines 121-127). A
    /// value rewritten here — trimmed, lower-cased, or dropped for looking
    /// redundant — would leave a credential source switched on, and nothing
    /// downstream would say so.
    pub fn backend_options(&self) -> BTreeMap<String, String> {
        let mut options = BTreeMap::new();
        options.insert("connections".to_string(), self.connections.to_string());
        options.extend(self.options.iter().map(|(k, v)| (k.clone(), v.clone())));
        self.with_atomic_fs_writes(options)
    }
}

/// Whether the repository `cfg` points to exists and contains at least one snapshot.
///
/// Returns `false` on any error, missing repo, or empty snapshot list.
pub fn destination_has_snapshots(cfg: &StoreConfig) -> bool {
    let store = BackupStore::for_metadata_query(cfg.clone());
    let Ok(backends) = store.backends() else {
        return false;
    };
    let Ok(repo_exists) = store.repo_exists(&backends) else {
        return false;
    };
    if !repo_exists {
        return false;
    }
    match backends.repository().list(FileType::Snapshot) {
        Ok(list) => !list.is_empty(),
        Err(_) => false,
    }
}

/// The first half of the shared-read gate: does the string name a location
/// `rustic_backend`'s own `location_to_type_and_path` would route to its
/// local backend?
///
/// Kept as its own function because "which backend would open this string"
/// and "which disk would be read" are different questions (the second half
/// of the gate answers the second), and because this half must keep
/// mirroring `rustic_backend`'s classification exactly, so the predicate
/// and the backend a resolved config eventually opens cannot disagree about
/// the *backend*: no scheme at all (a plain or relative path), the explicit
/// `local:` prefix, and on Windows the one-letter drive and colon-bearing
/// backslash shapes that backend itself routes local. Everything else —
/// every `opendal:` service, `rest:`, and any other scheme-shaped string —
/// answers `false`.
fn repository_routes_local_backend(cfg: &StoreConfig) -> bool {
    let Some((scheme, path)) = cfg.repo_root.split_once(':') else {
        // No scheme at all: a plain (absolute or relative) path.
        return true;
    };
    if scheme == "local" {
        return true;
    }
    if cfg!(windows) {
        // `rustic_backend`'s own Windows local rules: a one-letter drive with
        // no `/` (its `C:\repo` and `C:Projects\` shapes), and a
        // colon-bearing backslash form (its `\\?\C:\Test\repo` shape — a
        // colon-less UNC never reaches here, being the no-scheme arm).
        if scheme.len() == 1 && !cfg.repo_root.contains('/') {
            return true;
        }
        if scheme.contains('\\') || path.contains('\\') {
            return true;
        }
    }
    false
}

/// The conventional roots each OS itself mounts *other* filesystems at —
/// the places Finder and the desktop environments attach external disks
/// and network shares, and therefore the places a stale SMB/NFS handle
/// turns a plain `stat` into a hang no caller can bound. The shipped
/// multi-machine example (`docs/destinations.md`) lives exactly there:
/// `/Volumes/<your-disk>/chat-stasher/repo`, on storage "they all mount".
///
/// A convention, deliberately: the gate must itself perform **no I/O**,
/// because it is evaluated for precisely the stale paths it exists to
/// refuse. Storage mounted outside these roots stays checkable today —
/// a hand-run `mount_smbfs` into a home directory, macOS's
/// `~/Library/CloudStorage`, and on Windows a drive letter mapped to a
/// share (which a drive letter cannot be told apart from) — and that
/// residual is stated here rather than closed by a stat that would hang.
fn mounted_storage_roots() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["/Volumes/"]
    } else if cfg!(unix) {
        &["/mnt/", "/media/", "/run/media/"]
    } else {
        // Windows mounts shares as drive letters; only the UNC shapes are
        // its provably-network paths, and `proof_reads_mounted_storage`
        // rejects those on its own.
        &[]
    }
}

/// The second half of the shared-read gate: does the *path* a
/// local-backend-shaped string names sit under one of the OS's
/// mounted-storage roots (or, on Windows, is it a `\\`-rooted network
/// reference)? `true` means the proof must not touch it whatever its
/// speed on a good day.
fn proof_reads_mounted_storage(path: &str) -> bool {
    if cfg!(windows) {
        // A `\\`-rooted path here — the no-scheme arm, or the tail of a
        // `local:` — is `\\server\share` or its `\\?\UNC\server\share`
        // spelling: a network reference by construction, whatever the
        // backend does with it.
        return path.starts_with("\\\\");
    }
    mounted_storage_roots()
        .iter()
        .any(|root| path == root.trim_end_matches('/') || path.starts_with(root))
}

/// Whether `cfg` names a repository a shared read path may check from this
/// machine's own filesystem — the gate for W1034's upgrade-window proof
/// (its callers: `status` including the menu-bar poll, `doctor`, and
/// `reclaim-stage`'s degraded listing).
///
/// "Local" must be *positively recognised*, never inferred from "not a
/// known backend string": [`repository_routes_local_backend`] mirrors
/// `rustic_backend`'s own `location_to_type_and_path` local rules, and
/// everything it does not recognise answers `false`, because a backend's
/// `list()` opens a connection with no timeout and the callers of this
/// gate are read paths whose contract reads local files and dials no
/// destination.
///
/// A local-backend string still does not name a *disk* — "no scheme" says
/// which backend would open the path, not which filesystem the path lands
/// on. `docs/destinations.md` ships exactly that shape as its
/// mounted-storage example (`/Volumes/<your-disk>/chat-stasher/repo`), and
/// a stale SMB/NFS handle on such a mount turns the proof's `stat` and
/// snapshot walk into the same hang the backend-shaped half refuses. So a
/// recognised local path must also sit outside the OS's conventional
/// mount roots: there the check is skipped, because the record-based
/// never-pushed wording is true without the read, and the roads and the
/// fix it prints are the same repair (a never-initialised destination
/// gains nothing from the check — a repository without its `config` file
/// ends it before any walk — and a skipped or unreadable repository keeps
/// that record-based wording: the suppression direction, never a claimed
/// window out of a read that did not happen).
///
/// `opendal:fs` — opendal's own filesystem service — is excluded with the
/// rest: its backend build creates a staging directory under the repository
/// root (`StoreConfig::with_atomic_fs_writes`), a write a read-only path must
/// not perform, so a repository reached that way keeps the record-based
/// never-pushed wording instead of a proved upgrade window.
pub fn repository_is_local(cfg: &StoreConfig) -> bool {
    if !repository_routes_local_backend(cfg) {
        return false;
    }
    match cfg.repo_root.split_once(':') {
        // No scheme at all: a plain path, judged by the mount-root bound
        // exactly as written.
        None => !proof_reads_mounted_storage(&cfg.repo_root),
        // The explicit `local:` scheme carries the same paths the
        // no-scheme arm does — so it carries the same bound.
        Some((scheme, tail)) if scheme == "local" => !proof_reads_mounted_storage(tail),
        // The Windows drive / volume shapes: a drive letter does not name
        // the transport (`Z:` may be a mapped share), so these keep the
        // check and the residual stays the one stated on
        // [`mounted_storage_roots`].
        Some(_) => true,
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn ri2_characterize_store_shard_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let raw = b"{\"synthetic\":1}\r\n\xffunterminated";
        let name = write_sealed_shard_raw_with_cap(
            StageWriter::Collect,
            dir.path(),
            "synthetic-machine",
            "synthetic-session",
            raw,
            1,
        )
        .unwrap();
        assert_eq!(name, "000001.jsonl");
        let path = shard_path_with_cap(dir.path(), "synthetic-machine", "synthetic-session", 1, 1);
        assert!(fs::read(path).unwrap() == raw);
        assert_eq!(
            write_sealed_shard_raw_with_cap(
                StageWriter::Collect,
                dir.path(),
                "synthetic-machine",
                "synthetic-session",
                raw,
                1
            )
            .unwrap(),
            name
        );
        assert_eq!(
            write_sealed_shard_raw_with_cap(
                StageWriter::Restore,
                dir.path(),
                "synthetic-machine",
                "synthetic-session",
                raw,
                1
            )
            .unwrap(),
            "000002.jsonl"
        );
        assert!(
            fs::read(shard_path_with_cap(
                dir.path(),
                "synthetic-machine",
                "synthetic-session",
                2,
                1
            ))
            .unwrap()
                == raw
        );
        let lines = vec![b"synthetic".to_vec(), vec![], vec![0xff]];
        write_sealed_shard_bytes_with_cap(
            StageWriter::Collect,
            dir.path(),
            "synthetic-machine",
            "synthetic-lines",
            &lines,
            1,
        )
        .unwrap();
        assert!(
            fs::read(shard_path_with_cap(
                dir.path(),
                "synthetic-machine",
                "synthetic-lines",
                1,
                1
            ))
            .unwrap()
                == b"synthetic\n\n\xff\n"
        );
    }
    use super::*;
    use std::fs;

    #[test]
    fn connections_are_clamped_to_ceiling() {
        let cfg = StoreConfig {
            repo_root: "/tmp/x".into(),
            key_file: PathBuf::from("/tmp/x.key"),
            options: BTreeMap::new(),
            connections: 0,
            cache_dir: None,
            no_cache: false,
        }
        .with_capped_connections(None);
        assert_eq!(cfg.connections, DEFAULT_CONNECTIONS);
        let cfg2 = StoreConfig {
            repo_root: "/tmp/x".into(),
            key_file: PathBuf::from("/tmp/x.key"),
            options: BTreeMap::new(),
            connections: 0,
            cache_dir: None,
            no_cache: false,
        }
        .with_capped_connections(Some(3));
        assert_eq!(cfg2.connections, 3);
        let cfg3 = StoreConfig {
            repo_root: "/tmp/x".into(),
            key_file: PathBuf::from("/tmp/x.key"),
            options: BTreeMap::new(),
            connections: 0,
            cache_dir: None,
            no_cache: false,
        }
        .with_capped_connections(Some(100));
        // Over-large values clamp to the hard backend ceiling, NOT to the
        // (deliberately lower) measured default — the two are separate knobs.
        assert_eq!(cfg3.connections, MAX_CONNECTIONS);
        // Both sides are constants, so the guard is a compile-time check:
        // a const block keeps it failing at build time instead of at test
        // time (clippy::assertions_on_constants).
        const {
            assert!(
                DEFAULT_CONNECTIONS < MAX_CONNECTIONS,
                "default must stay below the ceiling: raising concurrency buys no \
                 measured speed (D2) but does open masters that must be reaped"
            );
        };
        let cfg4 = StoreConfig {
            repo_root: "/tmp/x".into(),
            key_file: PathBuf::from("/tmp/x.key"),
            options: BTreeMap::new(),
            connections: 0,
            cache_dir: None,
            no_cache: false,
        }
        .with_capped_connections(Some(0));
        assert_eq!(cfg4.connections, 1);
    }

    /// ADR-020 Phase 5: the cache knobs must actually reach rustic's
    /// `RepositoryOptions`. Pure and injectable — no repository, no remote.
    #[test]
    fn repository_options_forwards_cache_switches() {
        // Default (fields unset): exactly rustic's own default — cache on,
        // standard per-machine cache dir. Callers that never set the new
        // fields must get byte-for-byte what `RepositoryOptions::default()`
        // used to produce.
        let cfg = StoreConfig {
            repo_root: "/tmp/x".into(),
            key_file: PathBuf::from("/tmp/x.key"),
            options: BTreeMap::new(),
            connections: 1,
            cache_dir: None,
            no_cache: false,
        };
        let opts = cfg.repository_options();
        assert!(!opts.no_cache, "default must keep the cache enabled");
        assert!(
            opts.cache_dir.is_none(),
            "default must keep rustic's standard per-machine cache dir"
        );

        // no_cache=true turns the cache off; a custom dir is deliberately not
        // forwarded (rustic declares the two conflicts_with).
        let cfg = StoreConfig {
            no_cache: true,
            cache_dir: Some(PathBuf::from("/tmp/cache")),
            ..cfg.clone()
        };
        let opts = cfg.repository_options();
        assert!(opts.no_cache, "no_cache must reach RepositoryOptions");
        assert!(
            opts.cache_dir.is_none(),
            "a custom dir under no_cache is contradictory and must not be forwarded"
        );

        // cache_dir set: cache stays on but is redirected.
        let cfg = StoreConfig {
            no_cache: false,
            cache_dir: Some(PathBuf::from("/tmp/cache")),
            ..cfg
        };
        let opts = cfg.repository_options();
        assert!(!opts.no_cache);
        assert_eq!(
            opts.cache_dir.as_deref(),
            Some(Path::new("/tmp/cache")),
            "cache_dir must reach RepositoryOptions"
        );
    }

    /// The credential switches must reach the backend exactly as written.
    ///
    /// This covers this tool's half of the claim and only that half: it says
    /// `disable_ec2_metadata = "true"` in a config file becomes the string
    /// `true` under that key in the map the backend is built from. Whether the
    /// backend then honours it is the pinned crate's behaviour, cited in
    /// `docs-dev/install.md` §4.5 against that crate, not asserted here — opendal
    /// is not a direct dependency of this crate, so a test that called into its
    /// config deserialiser would add an edge to the build graph. Pure and
    /// injectable — no backend is built, so this opens nothing.
    #[test]
    fn backend_options_forward_credential_switches_verbatim() {
        let mut options = BTreeMap::new();
        options.insert("disable_config_load".to_string(), "true".to_string());
        options.insert("disable_ec2_metadata".to_string(), "true".to_string());
        // Values a normalising layer would be tempted to touch: a bool spelled
        // the other way the backend's deserialiser accepts, and a key in the
        // case a TOML writer might have chosen.
        options.insert("SKIP_SIGNATURE".to_string(), "off".to_string());
        let cfg = StoreConfig {
            repo_root: "opendal:s3".into(),
            key_file: PathBuf::from("/tmp/x.key"),
            options,
            connections: 4,
            cache_dir: None,
            no_cache: false,
        };

        let forwarded = cfg.backend_options();
        assert_eq!(
            forwarded.get("disable_config_load").map(String::as_str),
            Some("true"),
            "a credential switch must reach the backend unrewritten"
        );
        assert_eq!(
            forwarded.get("disable_ec2_metadata").map(String::as_str),
            Some("true"),
            "the metadata switch is a separate option and must be forwarded too"
        );
        assert_eq!(
            forwarded.get("SKIP_SIGNATURE").map(String::as_str),
            Some("off"),
            "keys and values are the backend's, not ours to normalise"
        );
        assert_eq!(
            forwarded.get("connections").map(String::as_str),
            Some("4"),
            "the connections cap rides in the same map"
        );
    }

    #[test]
    fn shard_names_roundtrip() {
        assert_eq!(shard_filename(1), "000001.jsonl");
        assert_eq!(shard_filename(42), "000042.jsonl");
        assert_eq!(parse_shard_seq("000001.jsonl"), Some(1));
        assert_eq!(parse_shard_seq("000042.jsonl"), Some(42));
        assert_eq!(parse_shard_seq("000000.jsonl"), Some(0));
        assert_eq!(parse_shard_seq("000001.json"), None);
        assert_eq!(parse_shard_seq("000001.txt"), None);
        assert_eq!(parse_shard_seq("0000000.jsonl"), None); // wrong width
    }

    /// W1034rev3 Medium 2 / W1034f2: the gate that decides whether a shared
    /// read path (`reconcile` / `reclaim-stage`'s degraded listing) may check
    /// a repository's snapshots. Local must be *positively recognised* — every
    /// backend string, known or not, rejects the check rather than risking a
    /// network dial with no timeout — and the recognition must be
    /// `rustic_backend`'s own `location_to_type_and_path` local rules, so the
    /// predicate and the backend a resolved config eventually opens cannot
    /// disagree about what "local" means. The classification half is its own
    /// function since W1034f2, because the composed gate adds a second
    /// property on top of it: a local-backend string must also name a disk
    /// the machine did not mount (the next test pins that half).
    #[test]
    fn repository_is_local_classifies_every_backend_shape() {
        for repo in ["/srv/backup-repo", "relative/repo"] {
            let cfg = StoreConfig {
                repo_root: repo.into(),
                ..StoreConfig::default()
            };
            assert!(
                repository_routes_local_backend(&cfg),
                "a plain path ({repo}) is the local backend's own shape"
            );
            assert!(
                repository_is_local(&cfg),
                "a plain path ({repo}) outside every mount root keeps the check"
            );
        }
        let explicit = StoreConfig {
            repo_root: "local:/srv/backup-repo".into(),
            ..StoreConfig::default()
        };
        assert!(
            repository_routes_local_backend(&explicit),
            "the explicit `local:` scheme is the local backend's own name"
        );
        assert!(
            repository_is_local(&explicit),
            "the explicit `local:` scheme outside every mount root keeps the check"
        );
        for backend in [
            "opendal:sftp",
            "opendal:s3",
            "opendal:fs",
            "opendal:fs:/srv/repo",
            "rest:https://backup.example/",
            "sftp:user@box:/srv/repo",
            "opendal:",
            "b2:bucket",
        ] {
            let cfg = StoreConfig {
                repo_root: backend.into(),
                ..StoreConfig::default()
            };
            assert!(
                !repository_routes_local_backend(&cfg),
                "a backend string ({backend}) is not the local backend's shape"
            );
            assert!(
                !repository_is_local(&cfg),
                "a backend string ({backend}) never gets the shared-read check"
            );
        }
        // The Windows shapes `location_to_type_and_path` itself routes to the
        // local backend split by their punctuation: a colon-less UNC path is
        // the no-scheme arm, while the colon-bearing drive and `\\?\C:\…`
        // forms are local only where rustic_backend's Windows rules apply —
        // on this platform the drive-letter case is a scheme parse error in
        // rustic_backend (`C` is no backend), so the classification's
        // expected value is the platform fact, asserted on both sides. The
        // composed gate keeps those shapes where no mount-root text applies
        // but refuses the UNC *network* reference on the platform that can
        // open one without a backend string hanging off it.
        for unc in [
            r"\\.\Volume{b75e2c83-0000-0000-0000-602f00000000}\Test\repo",
            r"\\Server2\Share\Test\repo",
        ] {
            let cfg = StoreConfig {
                repo_root: unc.into(),
                ..StoreConfig::default()
            };
            assert!(
                repository_routes_local_backend(&cfg),
                "a colon-less backslash-rooted path ({unc}) is the no-scheme arm, \
                 local-backend-shaped on every platform"
            );
            assert_eq!(
                repository_is_local(&cfg),
                !cfg!(windows),
                "the composed gate refuses a `\\`-rooted network reference on \
                 Windows; elsewhere such a string is only a local filename"
            );
        }
        for windows_local in [r"C:\srv\repo", r"\\?\C:\Test\repo"] {
            let cfg = StoreConfig {
                repo_root: windows_local.into(),
                ..StoreConfig::default()
            };
            assert_eq!(
                repository_routes_local_backend(&cfg),
                cfg!(windows),
                "the colon-bearing Windows shape {windows_local} follows \
                 rustic_backend's own local rules"
            );
            assert_eq!(
                repository_is_local(&cfg),
                cfg!(windows),
                "the colon-bearing Windows shape {windows_local} keeps the \
                 same verdict as its classification: no mount-root text applies"
            );
        }
    }

    /// W1034f2 Medium 1 (the rev4 review's first finding): a local-backend
    /// *string* is not a bounded *read*. A colon-less `repo` was classified
    /// local even when it names mounted storage — `/Volumes/<your-disk>/
    /// chat-stasher/repo` is the shipped multi-machine example
    /// (`docs/destinations.md`), and a stale SMB/NFS handle there turns the
    /// proof's `stat` into a hang with no timeout, from `status`, the
    /// menu-bar poll and `doctor` alike. The composed gate now refuses the
    /// OSes' conventional mount roots — this test was run red against the
    /// one-layer gate on every platform before the second half was added.
    #[test]
    fn repository_is_local_never_proofs_a_mounted_storage_path() {
        let cfg_for = |repo: &str| StoreConfig {
            repo_root: repo.into(),
            ..StoreConfig::default()
        };
        if cfg!(target_os = "macos") {
            for repo in [
                "/Volumes/Backup/chat-stasher/repo",
                "local:/Volumes/Backup/chat-stasher/repo",
                "/Volumes",
            ] {
                assert!(
                    !repository_is_local(&cfg_for(repo)),
                    "the macOS mount root ({repo}) is never consulted for the window"
                );
            }
            assert!(
                repository_is_local(&cfg_for("/Users/archivist/chat-stasher/repo")),
                "a path on the boot volume keeps the check"
            );
        }
        if cfg!(unix) && !cfg!(target_os = "macos") {
            for repo in [
                "/mnt/backup/chat-stasher/repo",
                "/media/archivist/usb/chat-stasher/repo",
                "/run/media/archivist/usb/chat-stasher/repo",
                "local:/mnt/backup/chat-stasher/repo",
            ] {
                assert!(
                    !repository_is_local(&cfg_for(repo)),
                    "the conventional mount root ({repo}) is never consulted for the window"
                );
            }
            assert!(
                repository_is_local(&cfg_for("/home/archivist/chat-stasher/repo")),
                "a path on the boot volume keeps the check"
            );
        }
        if cfg!(windows) {
            for repo in [r"\\Fileserver\Share\chat-stasher\repo"] {
                assert!(
                    !repository_is_local(&cfg_for(repo)),
                    "a colon-less UNC network reference ({repo}) is never consulted for the window"
                );
            }
            assert!(
                repository_is_local(&cfg_for(r"C:\Users\archivist\chat-stasher\repo")),
                "an ordinary drive-letter path keeps the check — the residual \
                 `mounted_storage_roots` states (a drive letter does not name the transport)"
            );
        }
    }

    #[test]
    fn duplicate_shard_detection_requires_a_shard_by_shard_tail_replay() {
        let a = b"alpha\n".to_vec();
        let b = b"beta\n".to_vec();
        let ab = [a.as_slice(), b.as_slice()].concat();
        // A complete replay is the maximal tail replay and still collapses.
        assert_eq!(
            duplicate_shard_indices(&[a.clone(), b.clone(), a.clone(), b.clone()]),
            vec![2, 3]
        );
        // A repeated shard that does not continue the kept tail is new
        // content: matches against an earlier, non-tail position stay.
        assert!(duplicate_shard_indices(&[a.clone(), b.clone(), a.clone()]).is_empty());
        // Byte ranges are never compared: a shard that concatenates earlier
        // shards but equals none of them is genuinely new content.
        assert!(duplicate_shard_indices(&[a.clone(), b.clone(), ab]).is_empty());
        // The PASEO-1d finding shape: a re-collect after total local loss
        // re-seals only part of a session's sources (here the history shard
        // `b`, while the row's `a` is held). The re-sealed shard equals the
        // kept tail, so the detector flags it (the fold rule additionally
        // requires the sequence evidence — see the sequenced pins below).
        assert_eq!(
            duplicate_shard_indices(&[a.clone(), b.clone(), b.clone()]),
            vec![2]
        );
        // More than one re-collect cycle re-seals that tail again, and each
        // cycle is a candidate, not just the first.
        assert_eq!(
            duplicate_shard_indices(&[a.clone(), b.clone(), b.clone(), b.clone()]),
            vec![2, 3]
        );
        // A longer trailing run: the session's last two shards re-sealed.
        let c = b"gamma\n".to_vec();
        assert_eq!(
            duplicate_shard_indices(&[a.clone(), b.clone(), c.clone(), b.clone(), c.clone()]),
            vec![3, 4]
        );
        // A repeat against a non-tail window is still kept, even when a later
        // tail replay would have matched: A,B,C,B,A,B,C keeps its trailing B,C
        // because the kept sequence's tail is B,A.
        assert!(duplicate_shard_indices(&[
            a.clone(),
            b.clone(),
            c.clone(),
            b.clone(),
            a.clone(),
            b.clone(),
            c.clone(),
        ],)
        .is_empty());
    }

    /// The negative the PASEO-1d ruling pins (W1065): a re-seal that GREW is
    /// genuine new content. Its bytes differ from the tail's, so no prefix,
    /// substring or tail reasoning may swallow it — not even reading it as a
    /// replay of the bytes it starts with.
    #[test]
    fn a_reseal_that_grew_is_new_content_and_stays() {
        let row = b"row\n".to_vec();
        let history = b"history\n".to_vec();
        let grown = [history.as_slice(), b"new turn\n"].concat();
        assert!(duplicate_shard_indices(&[row, history, grown]).is_empty());
    }

    /// The W1065 rework fold rule, pinned at the function level: byte
    /// equality finds the candidates, the ARCHIVED SEQUENCE NUMBER decides
    /// which candidates a Collapse read may fold.
    ///
    /// Same number on copy and kept partner = a second machine instance
    /// re-sealed the file its predecessor already held — fold. Different
    /// numbers = a validated consecutive repeat (`base_offset > 0`, exact
    /// repeat allowed) — keep. Missing numbers = no evidence — keep, because
    /// a read that cannot prove a re-seal keeps the user's duplicate rather
    /// than risk dropping a real turn.
    #[test]
    fn the_fold_needs_same_sequence_evidence_a_repeat_at_a_new_number_stays() {
        let a = b"alpha\n".to_vec();
        let b = b"beta\n".to_vec();
        let sequenced =
            |shards: Vec<(Option<u64>, Vec<u8>)>| duplicate_shard_indices_sequenced(&shards);
        // Same sequence number (the second instance re-sealed shard 2):
        // the PASEO-1d finding shape, and it folds.
        assert_eq!(
            sequenced(vec![
                (Some(1), a.clone()),
                (Some(2), b.clone()),
                (Some(2), b.clone()),
            ]),
            vec![2]
        );
        // Next sequence number (a genuine consecutive repeat): stays.
        assert!(sequenced(vec![
            (Some(1), a.clone()),
            (Some(2), b.clone()),
            (Some(3), b.clone()),
        ])
        .is_empty());
        // A byte range that concatenates earlier shards is never a candidate,
        // with or without sequence numbers.
        let ab = [a.as_slice(), b.as_slice()].concat();
        assert!(sequenced(vec![
            (Some(1), a.clone()),
            (Some(2), b.clone()),
            (Some(3), ab.clone()),
        ])
        .is_empty());
        // A repeat at an earlier, non-tail position is never a candidate.
        assert!(sequenced(vec![
            (Some(1), a.clone()),
            (Some(2), b.clone()),
            (Some(3), a.clone()),
        ])
        .is_empty());
        // An ambiguous re-seal whose number cannot be claimed still keeps
        // the copy: no evidence, no fold, no lost user content.
        assert!(sequenced(vec![
            (None, a.clone()),
            (Some(2), b.clone()),
            (None, b.clone()),
        ])
        .is_empty());
        // Two re-collect cycles at the same numbers: both folds.
        assert_eq!(
            sequenced(vec![
                (Some(1), a.clone()),
                (Some(2), b.clone()),
                (Some(2), b.clone()),
                (Some(2), b.clone()),
            ]),
            vec![2, 3]
        );
    }

    #[test]
    fn keep_all_policy_returns_every_shard_and_collapse_folds_the_proven_reseal() {
        let a = b"alpha\n".to_vec();
        let b = b"beta\n".to_vec();
        // A second instance's whole re-seal: the sequence numbers repeat too.
        let resealed = vec![a.clone(), b.clone(), a.clone(), b.clone()];
        let resealed_sequence = [Some(1), Some(2), Some(1), Some(2)];

        assert_eq!(
            select_shard_bodies_sequenced(
                resealed.clone(),
                &resealed_sequence,
                DuplicateShardPolicy::Collapse
            ),
            vec![a.clone(), b.clone()],
            "the default keeps the first instance and folds the proven re-seal"
        );
        assert_eq!(
            select_shard_bodies_sequenced(
                resealed.clone(),
                &resealed_sequence,
                DuplicateShardPolicy::KeepAll
            ),
            resealed,
            "the opt-out returns every stored shard unchanged"
        );

        assert_eq!(
            grouped_shard_runs(&[2, 3]),
            vec![(2, 2)],
            "the fold positions group into one run starting at index 2"
        );
        assert!(
            grouped_shard_runs(&[]).is_empty(),
            "an opt-out read folds nothing, so it names no run"
        );

        // A single-shard session sealed twice by the second instance.
        let doubled = vec![a.clone(), a.clone()];
        let doubled_sequence = [Some(1), Some(1)];
        assert_eq!(
            grouped_shard_runs(&duplicate_shard_indices_sequenced(&[
                (doubled_sequence[0], doubled[0].clone()),
                (doubled_sequence[1], doubled[1].clone()),
            ])),
            vec![(1, 1)]
        );
        assert_eq!(
            select_shard_bodies_sequenced(
                doubled.clone(),
                &doubled_sequence,
                DuplicateShardPolicy::Collapse
            ),
            vec![a.clone()]
        );
        assert_eq!(
            select_shard_bodies_sequenced(
                doubled,
                &doubled_sequence,
                DuplicateShardPolicy::KeepAll
            )
            .len(),
            2
        );

        // The verdict's [A, B, B] under its natural sequences: a validated
        // consecutive repeat takes the NEXT number, folds nothing.
        let repeated = vec![a.clone(), b.clone(), b.clone()];
        let repeated_sequence = [Some(1), Some(2), Some(3)];
        assert!(duplicate_shard_indices_sequenced(&[
            (repeated_sequence[0], repeated[0].clone()),
            (repeated_sequence[1], repeated[1].clone()),
            (repeated_sequence[2], repeated[2].clone()),
        ])
        .is_empty());
        assert_eq!(
            select_shard_bodies_sequenced(
                repeated,
                &repeated_sequence,
                DuplicateShardPolicy::Collapse
            )
            .len(),
            3,
            "a genuine consecutive repeat stays in every collapse read"
        );
    }

    #[test]
    fn keep_all_env_value_is_truthy_only_when_explicitly_on() {
        assert_eq!(
            DuplicateShardPolicy::from_env_value(None),
            DuplicateShardPolicy::Collapse
        );
        for on in ["1", "true", "yes", "on", "keep-all", "TRUE"] {
            assert_eq!(
                DuplicateShardPolicy::from_env_value(Some(std::ffi::OsStr::new(on))),
                DuplicateShardPolicy::KeepAll,
                "`{on}` must turn the opt-out on"
            );
        }
        for off in ["", "  ", "0", "false", "no", "off", "FALSE"] {
            assert_eq!(
                DuplicateShardPolicy::from_env_value(Some(std::ffi::OsStr::new(off))),
                DuplicateShardPolicy::Collapse,
                "`{off}` must leave the default collapse in place"
            );
        }
    }

    #[test]
    fn shard_path_lays_out_partition() {
        let stage = Path::new("/tmp/stage");
        assert_eq!(
            shard_path(stage, "mbp-2", "sess-1", 7),
            PathBuf::from("/tmp/stage/sessions/mbp-2/sess-1/000/000007.jsonl")
        );
    }

    #[test]
    fn every_registered_stage_writer_has_a_reconciliation_hook() {
        assert_eq!(STAGE_WRITER_REGISTRY.len(), 5);
        for registration in STAGE_WRITER_REGISTRY {
            assert!(
                registration
                    .reconciliation_hook
                    .is_some_and(|hook| !hook.is_empty()),
                "stage writer {} is missing its reconciliation hook",
                registration.writer.name()
            );
            assert_stage_writer_audited(registration.writer).unwrap();
        }
    }

    #[test]
    fn writing_an_identical_shard_for_the_same_session_is_a_noop() {
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path().join("stage");
        let first = write_sealed_shard_raw_with_cap(
            StageWriter::Collect,
            &stage,
            "machine-one",
            "session-one",
            b"same body\n",
            20,
        )
        .unwrap();
        let replay = write_sealed_shard_raw_with_cap(
            StageWriter::Collect,
            &stage,
            "machine-one",
            "session-one",
            b"same body\n",
            20,
        )
        .unwrap();

        assert_eq!(
            replay, first,
            "an identical replay names the existing shard"
        );
        let shards =
            sealed_shard_entries(&session_shard_dir(&stage, "machine-one", "session-one")).unwrap();
        assert_eq!(shards.len(), 1, "the writer must not append a duplicate");
        assert_eq!(fs::read(&shards[0].1).unwrap(), b"same body\n");
    }

    /// W292: `push_only_if_changed` is the push-level half of the no-op check
    /// `dest-init` needs — `push_only_if_changed` the *config knob* decides
    /// whether a push is attempted, and this decides whether an attempted one
    /// has anything to write. The control is the first assertion: a plain push
    /// has no such check, which is what makes the second push's absent snapshot
    /// a property of this call and not of the repository.
    #[test]
    fn push_only_if_changed_leaves_an_identical_tree_unpublished() {
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path().join("stage");
        let machine = "w292-fixture".to_string();
        write_sealed_shard(
            StageWriter::Collect,
            &stage,
            &machine,
            "session-one",
            &["synthetic".to_string()],
        )
        .unwrap();
        let store_for = |name: &str| {
            BackupStore::new(
                StoreConfig {
                    repo_root: dir.path().join(name).to_string_lossy().into_owned(),
                    key_file: dir.path().join(format!("{name}-key.json")),
                    connections: 1,
                    options: BTreeMap::new(),
                    // W289: the cache stays on, only its location moves.
                    cache_dir: Some(dir.path().join("rustic-cache")),
                    no_cache: false,
                },
                machine.clone(),
            )
        };
        let mk = MasterKey::new();

        // Control: two plain pushes of one unchanged stage, two snapshots —
        // this call is a request to record the stage as it stands.
        let plain = store_for("plain-repo");
        assert!(plain.push(&stage, &mk).unwrap().snapshot_written);
        let second_plain = plain.push(&stage, &mk).unwrap();
        assert!(second_plain.snapshot_written, "{second_plain:?}");
        assert_eq!(second_plain.snapshots_in_repo, 2, "{second_plain:?}");

        // The same stage, through the check: the first seeds the destination,
        // the second is compared against what it holds and left unpublished.
        let checked = store_for("checked-repo");
        let seeded = checked.push_only_if_changed(&stage, &mk).unwrap();
        assert!(
            seeded.snapshot_written,
            "a fresh destination must be seeded"
        );
        let repeated = checked.push_only_if_changed(&stage, &mk).unwrap();
        assert!(
            !repeated.snapshot_written,
            "an unchanged stage must not be published a second time: {repeated:?}"
        );
        assert_eq!(repeated.files_new, 0, "nothing was uploaded: {repeated:?}");
        assert_eq!(repeated.data_added, 0, "no data was added: {repeated:?}");
        assert_eq!(
            repeated.snapshots_in_repo, seeded.snapshots_in_repo,
            "the destination's snapshot count must not move: {repeated:?}"
        );

        // ...and a stage that changed is published again.
        write_sealed_shard(
            StageWriter::Collect,
            &stage,
            &machine,
            "session-two",
            &["synthetic".to_string()],
        )
        .unwrap();
        let after_change = checked.push_only_if_changed(&stage, &mk).unwrap();
        assert!(
            after_change.snapshot_written,
            "new content must still be published: {after_change:?}"
        );
        assert_eq!(
            after_change.snapshots_in_repo,
            seeded.snapshots_in_repo + 1,
            "{after_change:?}"
        );
    }

    #[test]
    fn push_rejects_a_stage_partition_owned_by_another_machine_before_backup() {
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path().join("stage");
        write_sealed_shard(
            StageWriter::Collect,
            &stage,
            "machine-a",
            "session-a",
            &["synthetic".to_string()],
        )
        .unwrap();
        let repo = dir.path().join("repo");
        let cfg = StoreConfig {
            repo_root: repo.to_string_lossy().into_owned(),
            key_file: dir.path().join("key.json"),
            connections: 1,
            options: BTreeMap::new(),
            cache_dir: None,
            no_cache: false,
        };
        let store = BackupStore::new(cfg, "machine-b".to_string());
        let err = store.push(&stage, &MasterKey::new()).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("stage machine mismatch"));
        assert!(message.contains("unexpected_machine_dirs=1"));
        assert!(
            !repo.exists(),
            "machine validation must run before repository initialisation"
        );
        #[allow(
            clippy::let_underscore_must_use,
            reason = "Test-directory cleanup is intentionally best-effort after the assertions have completed."
        )]
        let _ = fs::remove_dir_all(repo);
    }

    /// The masterkey is the only thing standing between another process running
    /// as you and the whole archive, so it must not land with the umask's
    /// default mode. The control assertion matters as much as the subject: a
    /// plain `fs::write` in the same directory is checked first, so a test that
    /// passes because the filesystem hands out 0600 anyway would be caught.
    ///
    /// Unix-only: the whole mechanism is the POSIX mode bit — including the
    /// control, which needs a filesystem that visibly hands out a loose default
    /// mode so the test can tell a fix apart from the default. Windows has no
    /// mode bits (its `std::fs::Permissions` carries an ACL read/write pair,
    /// not owner/group/other), so neither the subject nor the control can be
    /// expressed. The owner-only restriction on Windows is enforced through
    /// `persist_identity`'s ACL-equivalent path elsewhere and is not asserted
    /// here; the file's *writable only by the owner* property is covered on
    /// Windows by the sibling roundtrip test
    /// `normal_path_still_creates_a_key_that_the_next_run_loads` (b66), which
    /// proves the key lands and loads on every platform.
    #[cfg(unix)]
    #[test]
    fn masterkey_file_is_owner_only_and_a_plain_write_is_not() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("cs-keyperm-{}", std::process::id()));
        #[allow(
            clippy::let_underscore_must_use,
            reason = "Test setup cleanup is intentionally best-effort before recreating the temporary directory."
        )]
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Control: prove the instrument can see a *loose* mode here.
        let loose = dir.join("control.txt");
        fs::write(&loose, b"x").unwrap();
        let loose_mode = fs::metadata(&loose).unwrap().permissions().mode() & 0o777;
        assert_ne!(
            loose_mode, 0o600,
            "control file came out 0600 on its own; this test could not tell a fix from the default"
        );

        let cfg = StoreConfig {
            repo_root: dir.join("repo").display().to_string(),
            key_file: dir.join("masterkey.json"),
            connections: 1,
            options: BTreeMap::new(),
            cache_dir: None,
            no_cache: false,
        };
        persist_key_file(&cfg, &MasterKey::new()).unwrap();
        let mode = fs::metadata(&cfg.key_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "masterkey file mode was {mode:o}, expected 600"
        );

        // Rewriting an existing key file must not relax it either.
        persist_key_file(&cfg, &MasterKey::new()).unwrap();
        let again = fs::metadata(&cfg.key_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(again, 0o600, "rewrite left mode {again:o}, expected 600");

        #[allow(
            clippy::let_underscore_must_use,
            reason = "Test-directory cleanup is intentionally best-effort after the permission assertions."
        )]
        let _ = fs::remove_dir_all(&dir);
    }
}

impl StoreConfig {
    /// Fill in the `opendal:fs` staging directory. Index and snapshot files
    /// still depend on it: ADR-063's tmp/verify/rename covers packs only, so
    /// keeping this default is what stops a torn index or snapshot from
    /// sitting under its final name (ruling 3 as amended 2026-11-01). Packs
    /// go through the wrapper's own writer, built from the root alone; a value
    /// the user set themselves is never overwritten.
    fn with_atomic_fs_writes(
        &self,
        mut options: BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        // OpenDAL fs otherwise exposes the final object before its bytes are written.
        // Stage under the repository root so publication uses a same-filesystem rename.
        // Building the operator creates this directory, even for read-only opens:
        // the root must be writable unless staging already exists. Crash debris stays
        // there until a push's by-name sweep removes what is over seven days old.
        if self.repo_root == "opendal:fs" {
            if let Some(root) = options.get("root") {
                let staging = Path::new(root).join(".chat-stasher-tmp");
                options
                    .entry("atomic_write_dir".into())
                    .or_insert_with(|| staging.display().to_string());
            }
        }
        options
    }

    /// Whether index and snapshot files are published atomically as well as
    /// packs (W1068): the SFTP family only. The local-directory family already
    /// writes them atomically (rustic's local `-tmp-` rename; `opendal:fs`
    /// staging), and S3/R2 are atomic at the object.
    pub(crate) fn publishes_metadata_atomically(&self) -> bool {
        self.repo_root == "opendal:sftp"
    }

    /// The `(scheme, options)` an [`crate::atomic_pack`] writer opens for this
    /// destination, or `None` for a family ADR-063 leaves alone (S3/R2 are
    /// atomic at the object, D2; `rest:` is not covered).
    pub(crate) fn pack_publication_target(&self) -> Option<(String, BTreeMap<String, String>)> {
        let fs_root = |root: &str| {
            let absolute = std::path::absolute(root).ok()?;
            let mut options = BTreeMap::new();
            options.insert("root".to_string(), absolute.to_str()?.to_string());
            Some(("fs".to_string(), options))
        };
        if repository_routes_local_backend(self) {
            let root = self
                .repo_root
                .strip_prefix("local:")
                .unwrap_or(&self.repo_root);
            return fs_root(root);
        }
        match self.repo_root.as_str() {
            "opendal:fs" => fs_root(self.options.get("root")?),
            "opendal:sftp" => Some(("sftp".to_string(), self.backend_options())),
            _ => None,
        }
    }
}

impl BackupStore {
    /// W1068: after a failed push step, name any index or snapshot file too
    /// short to be complete (one read-only listing; never on a healthy path).
    pub(crate) fn explain_short_files(&self, error: anyhow::Error) -> anyhow::Error {
        match self.backends() {
            Ok(backends) => crate::orphans::explain_short_files(&backends, error),
            Err(_) => error,
        }
    }

    /// Delete tmp debris older than seven days on this push connection
    /// (ADR-063 D3). Best effort: a sweep that cannot run is worded and never
    /// fails the push, because the debris it would have removed is inert.
    fn sweep_tmp_debris(&self) {
        match crate::atomic_pack::sweep_for_config(&self.cfg) {
            Ok(Some(report)) => {
                if report.removed > 0 {
                    eprintln!(
                        "[push] tmp debris : removed {} leftover file(s) ({} B) older than 7 days",
                        report.removed, report.removed_bytes
                    );
                }
                if report.failed > 0 || report.unlisted > 0 {
                    eprintln!(
                        "[push] tmp debris : the sweep could not finish ({} delete(s) failed, {} \
                         director(ies) not listed); nothing was lost and the next push tries again",
                        report.failed, report.unlisted
                    );
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!(
                "[push] tmp debris : the sweep could not run ({error:#}); the next push tries again"
            ),
        }
    }
}

#[cfg(test)]
mod atomic_fs_tests {
    use super::*;

    #[test]
    fn opendal_fs_keeps_its_staging_default_for_index_and_snapshot_files() {
        // ADR-063 ruling 3, amended: packs go through the wrapper, but index
        // and snapshot files still need the staged write, so the default
        // stays and a user-set value still wins.
        let mut cfg = StoreConfig {
            repo_root: "opendal:fs".into(),
            options: BTreeMap::from([("root".into(), "synthetic-repo".into())]),
            ..StoreConfig::default()
        };
        assert_eq!(
            cfg.backend_options().get("atomic_write_dir"),
            Some(
                &Path::new("synthetic-repo")
                    .join(".chat-stasher-tmp")
                    .display()
                    .to_string()
            )
        );
        cfg.options
            .insert("atomic_write_dir".into(), "fixture-custom-tmp".into());
        assert_eq!(
            cfg.backend_options()
                .get("atomic_write_dir")
                .map(String::as_str),
            Some("fixture-custom-tmp")
        );
        cfg.repo_root = "opendal:s3".into();
        cfg.options.remove("atomic_write_dir");
        assert!(!cfg.backend_options().contains_key("atomic_write_dir"));
    }

    #[test]
    fn only_the_sftp_and_local_directory_families_publish_through_the_wrapper() {
        let cfg = |root: &str, options: &[(&str, &str)]| StoreConfig {
            repo_root: root.into(),
            options: options
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            ..StoreConfig::default()
        };
        let scheme = |c: &StoreConfig| c.pack_publication_target().map(|(s, _)| s);
        assert_eq!(scheme(&cfg("/abs/repo", &[])), Some("fs".to_string()));
        assert_eq!(scheme(&cfg("local:/abs/repo", &[])), Some("fs".to_string()));
        assert_eq!(
            scheme(&cfg("opendal:fs", &[("root", "/abs/repo")])),
            Some("fs".to_string())
        );
        assert_eq!(scheme(&cfg("opendal:sftp", &[])), Some("sftp".to_string()));
        // D2: S3/R2 are atomic at the object; rest: is not covered.
        assert_eq!(scheme(&cfg("opendal:s3", &[])), None);
        assert_eq!(scheme(&cfg("rest:https://example.invalid/", &[])), None);
        // opendal:fs without a root has nowhere to publish: not covered.
        assert_eq!(scheme(&cfg("opendal:fs", &[])), None);
    }
}

/// One wanted session directory: its name, the path it was found at and its
/// node.
pub(crate) type SessionDir = (String, PathBuf, rustic_core::repofile::Node);

/// The directories of the `wanted` sessions of one machine partition in one
/// snapshot, found by tree lookups alone: nothing below a session and nothing
/// of any other session is listed. `Ok(None)` when the stage is not the
/// writer's layout, as in [`fast_directed_entries`].
pub(crate) fn wanted_session_dirs<S: rustic_core::IndexedFull>(
    repo: &Repository<S>,
    snap: &SnapshotFile,
    root: &rustic_core::repofile::Node,
    machine: &str,
    wanted: &BTreeSet<&str>,
) -> anyhow::Result<Option<Vec<SessionDir>>> {
    let unknown = |what: &str| what.to_string();
    let Some(stages) = stage_dir_nodes(repo, snap, root, &unknown)? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for (rel, stage) in stages {
        let Some(sessions) = stage_sessions_dir(repo, &stage, &unknown)? else {
            return Ok(None);
        };
        let Some(id) = tree_child(repo, &sessions, machine.as_ref(), &unknown)?
            .and_then(|machine_dir| machine_dir.subtree)
        else {
            continue;
        };
        let tree = repo.get_tree(&id).context("tree walk")?;
        for node in tree.nodes {
            let Some(name) = node.name().to_str().map(str::to_string) else {
                continue;
            };
            if node.node_type == NodeType::Dir && wanted.contains(name.as_str()) {
                let base = rel.join(SESSIONS_DIR).join(machine).join(&name);
                out.push((name, base, node));
            }
        }
    }
    Ok(Some(out))
}
