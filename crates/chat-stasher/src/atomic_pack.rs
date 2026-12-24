//! Atomic pack publication and the by-name sweep of its debris (ADR-063,
//! ISSUE-006 step C; extended to index and snapshot files on SFTP by W1068).
//!
//! A push can be cut at any moment. On the SFTP backend a pack is written to
//! its *final* path, so a cut mid-pack left a torn file wearing a real name
//! that no reader could ever adopt and no append-only repository could ever
//! delete. This module is the fix, and it lives in the wrapper layer
//! (`Store::backends()`), never in rustic: for pack uploads on the SFTP and
//! local-directory families the candidate is
//!
//! 1. written under a tmp name `<id>.tmp-<unix seconds>-<16 hex>` next to the
//!    final name (D1, ruling 4 — the random part comes from the OS),
//! 2. read back **from the backend, bypassing every cache**, and hashed: the
//!    SHA-256 must equal the id the pack is stored under (ruling 1 — no
//!    cheaper mode exists),
//! 3. renamed to the final name. Rename is the act of publication: rustic and
//!    every reader only ever see final names.
//!
//! SFTP v3's rename fails when the target exists (M2), so an existing final
//! name is settled by hash first: byte-identical ⇒ delete only our own tmp and
//! count the publish a success; different ⇒ touch nothing, stop the push.
//!
//! Debris is cleaned **by name** ([`sweep`]): a tmp name can never be part of
//! the published namespace, so deleting one needs no reachability argument. It
//! runs only on a push connection (ruling 2), looks at both the timestamp in
//! the name and the backend mtime and deletes only when *both* are older than
//! seven days (ruling 5; either unreadable ⇒ keep), and also covers the two
//! older spellings (ruling 3): rustic's local `<id>-tmp-` and the
//! `.chat-stasher-tmp` staging directory of the `opendal:fs` default.
//! Read-only commands call [`survey`], which only counts.
//!
//! W1068: the same publication covers the **index and snapshot files** of an
//! SFTP destination ([`FileKind`]). Their id is also the SHA-256 of the stored
//! bytes (rustic's `hash_write_full`), so the read-back check is the same; the
//! tmp sits beside the final name in `index/` or `snapshots/` (rustic's listers
//! parse each name as an id and ignore a tmp name, like in `data/`). The
//! local-directory family is left as it was for those two types: rustic's local
//! backend already writes `<id>-tmp-` and renames, and `opendal:fs` stages in
//! `atomic_write_dir`; both are atomic at the final name.
//!
//! Where the tmp sits (D1a / M1): `data/<xx>/`, next to the final name. That
//! placement is gated by the lister fixture in
//! `tests/w1055_atomic_pack_test.rs`: rustic's listers parse each file name as
//! an id and ignore what is not one; if that fixture ever fails, the tmp moves
//! to a same-filesystem directory outside `data/` and this paragraph says so.

use anyhow::{anyhow, Context};
use bytes::Bytes;
use rustic_core::{ErrorKind, FileType, Id, ReadBackend, RusticError, RusticResult, WriteBackend};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{mpsc, Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Seven days: how old tmp debris must be, by name *and* by backend mtime,
/// before a push connection deletes it (ruling 5).
pub const SWEEP_AGE_SECS: u64 = 7 * 24 * 3600;

/// The `opendal:fs` staging directory older chat-stasher versions defaulted
/// `atomic_write_dir` to (ruling 3: inventoried and aged by name).
pub const LEGACY_STAGING_DIR: &str = ".chat-stasher-tmp";

/// The directories a tmp spelling can sit in.
const SURVEY_DIRS: [&str; 6] = [
    "data/",
    "index/",
    "snapshots/",
    "keys/",
    "locks/",
    ".chat-stasher-tmp/",
];

/// The one runtime the blocking operators run on. A pack write is rare and
/// large, so one small pool is plenty; it is built on first use only.
static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        // A process that cannot start two threads cannot push at all.
        .expect("atomic-pack runtime")
});

/// One file the backend lists: path relative to the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub bytes: u64,
    /// Backend mtime in unix seconds; `None` when the backend did not say.
    pub mtime: Option<u64>,
}

/// The five operations publication and sweeping need, over a repository root.
/// One implementation drives real storage ([`OperatorIo`]); tests drive the
/// same logic through fault-injecting ones.
pub trait PackIo: Send + Sync {
    fn write(&self, path: &str, bytes: Bytes) -> anyhow::Result<()>;
    fn read(&self, path: &str) -> anyhow::Result<Bytes>;
    fn exists(&self, path: &str) -> anyhow::Result<bool>;
    fn rename(&self, from: &str, to: &str) -> anyhow::Result<()>;
    fn delete(&self, path: &str) -> anyhow::Result<()>;
    /// Every file under `dir` (recursive). A missing directory is empty.
    fn list_files(&self, dir: &str) -> anyhow::Result<Vec<FileEntry>>;
}

/// rustic's default for the `retry` option (`rustic_backend` opendal.rs).
const DEFAULT_RETRY: usize = 5;

/// What an error chain says went wrong, as one of a fixed set of phrases. The
/// chain is only searched: none of its text (which can name the host, the
/// account or a path) is ever copied out.
fn connection_cause(error: &opendal::Error) -> &'static str {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(next) = source {
        text.push(' ');
        text.push_str(&next.to_string());
        source = next.source();
    }
    let text = text.to_ascii_lowercase();
    let says = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    // Most specific first: a refused sign-in also ends in a closed connection.
    if says(&["connection request: timeout"]) {
        "opening a connection took too long"
    } else if says(&["too many", "maxstartups", "maxsessions"]) {
        "the destination refused one more connection"
    } else if says(&["permission denied (", "authentication fail"]) {
        "the destination rejected the sign-in"
    } else if says(&["host key verification"]) {
        "the destination's host key was not accepted"
    } else if says(&[
        "could not resolve",
        "name or service not known",
        "nodename nor servname",
    ]) {
        "the destination's name could not be resolved"
    } else if says(&["connection refused"]) {
        "the connection was refused"
    } else if says(&["network is unreachable", "no route to host"]) {
        "the network was unreachable"
    } else if says(&["timed out", "timeout"]) {
        "the destination did not answer in time"
    } else if says(&[
        "broken pipe",
        "connection reset",
        "connection closed",
        "closed by remote",
        "unexpected end of file",
        "unexpected eof",
        "early eof",
        "background task",
        "cancel",
    ]) {
        "the connection was dropped"
    } else {
        "the connection to the destination failed or was interrupted"
    }
}

/// Words for an opendal failure that say what happened to a person, instead of
/// the bare `Unexpected` kind. No path, host or account is ever included.
fn failure_words(stage: &str, error: &opendal::Error) -> anyhow::Error {
    use opendal::ErrorKind as K;
    let cause = match error.kind() {
        K::NotFound => "a directory or file the destination should hold was missing",
        K::PermissionDenied => "the destination refused permission",
        K::RateLimited => "the destination asked us to slow down",
        K::ConfigInvalid => "the destination settings are not valid",
        _ => connection_cause(error),
    };
    let transient = if error.is_temporary() {
        " (it looks transient)"
    } else {
        ""
    };
    anyhow!("{stage} failed: {cause}{transient}")
}

fn backend_call<T>(
    stage: &str,
    call: impl FnOnce() -> Result<T, opendal::Error>,
) -> anyhow::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(failure_words(stage, &error)),
        Err(_) => Err(anyhow!(
            "{stage} failed: destination backend panicked while completing the operation"
        )),
    }
}

/// Opens a new, unlayered operator: its own connections, shared with nobody.
type OperatorFactory = Arc<dyn Fn() -> anyhow::Result<opendal::Operator> + Send + Sync>;

/// How a recursive listing is walked and retried. Each directory is listed on
/// its own, so a dropped connection costs one directory and not the walk.
#[derive(Debug, Clone, Copy)]
struct ListPolicy {
    /// Attempts per directory, the first included.
    attempts: usize,
    /// Pause before the second attempt; doubled for each one after it.
    backoff: Duration,
    /// How long one attempt may take before its connection is given up.
    timeout: Duration,
    /// Directories listed at once, each on its own connection.
    workers: usize,
}

/// The longest pause between two attempts at one directory.
const MAX_LIST_BACKOFF: Duration = Duration::from_secs(16);

/// Long enough for tens of thousands of entries over a slow link; only there
/// so that a connection that stops answering cannot hang a command for ever.
const LIST_TIMEOUT: Duration = Duration::from_secs(300);

/// The most connections listing opens, whatever `connections` says: the
/// account's connection limit is shared by every machine that archives to it.
const MAX_LIST_WORKERS: usize = 2;

/// [`PackIo`] over an opendal operator (`fs` for the local-directory family,
/// `sftp` for the remote one).
pub struct OperatorIo {
    op: opendal::blocking::Operator,
    /// Listing uses its own operators, never `op`: see [`OperatorIo::walk`].
    factory: OperatorFactory,
    listing: ListPolicy,
    /// Listing operators that last answered, kept so that the next walk does
    /// not open connections of its own.
    idle: Mutex<Vec<opendal::Operator>>,
}

impl OperatorIo {
    /// Build an operator for `scheme` from the same options rustic gets.
    pub fn open(scheme: &str, options: BTreeMap<String, String>) -> anyhow::Result<Self> {
        // The same `retry` option rustic's own backend reads (`false`/`off`
        // = none, absent/`default` = 5, or a number), so the writer survives
        // the transient errors the main connection already survived (W1055
        // review M2).
        let retries = match options.get("retry").map(String::as_str) {
            Some("false" | "off") => 0,
            None | Some("default") => DEFAULT_RETRY,
            Some(number) => number.parse::<usize>().map_err(|_| {
                anyhow!("the `retry` option must be `false`, `default` or a whole number")
            })?,
        };
        let workers = options
            .get("connections")
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(MAX_LIST_WORKERS)
            .clamp(1, MAX_LIST_WORKERS);
        let scheme = scheme.to_string();
        Self::from_factory(
            Arc::new(move || {
                opendal::Operator::via_iter(&scheme, options.clone())
                    .map_err(|_| anyhow!("could not open the destination for an atomic write"))
            }),
            retries,
            ListPolicy {
                attempts: retries.saturating_add(1),
                backoff: Duration::from_secs(1),
                timeout: LIST_TIMEOUT,
                workers,
            },
        )
    }

    /// Build from a source of operators with no layers of their own.
    fn from_factory(
        factory: OperatorFactory,
        retries: usize,
        listing: ListPolicy,
    ) -> anyhow::Result<Self> {
        let _guard = RUNTIME.enter();
        let operator = factory()?.layer(
            opendal::layers::RetryLayer::new()
                .with_max_times(retries)
                .with_jitter(),
        );
        let op = opendal::blocking::Operator::new(operator)
            .map_err(|_| anyhow!("could not start the atomic writer"))?;
        Ok(Self {
            op,
            factory,
            listing,
            idle: Mutex::new(Vec::new()),
        })
    }
}

fn unix_secs(ts: opendal::raw::Timestamp) -> Option<u64> {
    SystemTime::from(ts)
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

fn not_found(error: &opendal::Error) -> bool {
    error.kind() == opendal::ErrorKind::NotFound
}

/// Why one attempt at one directory failed.
struct ListFault {
    cause: &'static str,
    /// Whether another connection could get a different answer.
    retry: bool,
}

/// One attempt at one directory on `op`, bounded by `timeout`.
fn list_once(
    op: &opendal::Operator,
    dir: &str,
    timeout: Duration,
) -> Result<Vec<opendal::Entry>, ListFault> {
    let (send, receive) = mpsc::sync_channel(1);
    let (op, path) = (op.clone(), dir.to_string());
    let task = RUNTIME.spawn(async move {
        send.send(op.list(&path).await).ok();
    });
    match receive.recv_timeout(timeout) {
        Ok(Ok(entries)) => Ok(entries),
        // Gone between being named by its parent and being listed, or never
        // there: the server's answer, not a failure to get one.
        Ok(Err(e)) if not_found(&e) => Ok(Vec::new()),
        Ok(Err(e)) => {
            use opendal::ErrorKind as K;
            Err(match e.kind() {
                K::PermissionDenied => ListFault {
                    cause: "the destination refused permission",
                    retry: false,
                },
                K::ConfigInvalid | K::Unsupported => ListFault {
                    cause: "the destination settings are not valid",
                    retry: false,
                },
                K::RateLimited => ListFault {
                    cause: "the destination asked us to slow down",
                    retry: true,
                },
                _ => ListFault {
                    cause: connection_cause(&e),
                    retry: true,
                },
            })
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            task.abort();
            Err(ListFault {
                cause: "the destination did not answer in time",
                retry: true,
            })
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(ListFault {
            cause: "the destination backend panicked while completing the operation",
            retry: true,
        }),
    }
}

/// What the workers of one walk share.
#[derive(Default)]
struct Walk {
    queue: Vec<String>,
    /// Directories taken from the queue and not yet finished.
    busy: usize,
    listed: usize,
    entries: Vec<opendal::Entry>,
    failed: Option<String>,
}

/// A poisoned lock means a worker panicked; [`Busy`] and [`OperatorIo::walk`]
/// mark the walk failed, so the state is never read as a result afterwards.
fn locked(walk: &Mutex<Walk>) -> std::sync::MutexGuard<'_, Walk> {
    walk.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Why a walk whose worker panicked did not finish.
const WORKER_PANICKED: &str = "the destination backend panicked while completing the operation";

/// One directory taken from the queue. Dropping it gives the directory up and
/// wakes the other workers, also while a panic unwinds: a worker waiting for a
/// count that never falls would hang the command.
struct Busy<'a> {
    walk: &'a Mutex<Walk>,
    changed: &'a Condvar,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut state = locked(self.walk);
        state.busy -= 1;
        if std::thread::panicking() {
            state.failed.get_or_insert_with(|| WORKER_PANICKED.into());
        }
        drop(state);
        self.changed.notify_all();
    }
}

impl OperatorIo {
    /// Every file entry under `root`, or an error: never a part of the tree.
    ///
    /// opendal's recursive listing is not used. For a service without native
    /// recursion (SFTP) its retry layer resumes a failed walk *after* the
    /// directory that failed, so one dropped connection returned a list with a
    /// directory missing, as success. Here each directory is listed whole, on
    /// an operator without that layer, and retried whole on a new connection.
    fn walk(&self, root: &str) -> anyhow::Result<Vec<opendal::Entry>> {
        let walk = Mutex::new(Walk {
            queue: vec![root.to_string()],
            ..Walk::default()
        });
        let changed = Condvar::new();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..self.listing.workers.max(1))
                .map(|_| scope.spawn(|| self.walk_worker(&walk, &changed)))
                .collect();
            // Joined here so that a panic is this listing's error: one the
            // scope collects by itself is raised again in the caller.
            for worker in workers {
                if worker.join().is_err() {
                    locked(&walk)
                        .failed
                        .get_or_insert_with(|| WORKER_PANICKED.into());
                }
            }
        });
        let walk = walk
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match walk.failed {
            None => Ok(walk.entries),
            Some(why) => Err(anyhow!(
                "listing the destination failed: {why}; {} other directories had listed",
                walk.listed
            )),
        }
    }

    fn walk_worker(&self, walk: &Mutex<Walk>, changed: &Condvar) {
        // This worker's connection, kept from one directory to the next and,
        // through `idle`, from one walk to the next. Only taken once there is
        // a directory to list.
        let mut op = None;
        loop {
            let dir = {
                let mut state = locked(walk);
                loop {
                    if state.failed.is_some() {
                        return self.keep(op);
                    }
                    if let Some(dir) = state.queue.pop() {
                        state.busy += 1;
                        break dir;
                    }
                    if state.busy == 0 {
                        return self.keep(op);
                    }
                    state = changed
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            };
            // Declared before the state is locked again, so dropped after it.
            let _busy = Busy { walk, changed };
            if op.is_none() {
                op = self.idle().pop();
            }
            let outcome = self.list_with_retry(&mut op, &dir);
            let mut state = locked(walk);
            match outcome {
                Ok(entries) => {
                    state.listed += 1;
                    for entry in entries {
                        // Some services list the directory inside itself.
                        if entry.path().trim_start_matches('/') == dir {
                            continue;
                        }
                        if entry.metadata().is_dir() {
                            state.queue.push(entry.path().to_string());
                        } else {
                            state.entries.push(entry);
                        }
                    }
                }
                Err(why) => {
                    state.failed.get_or_insert(why);
                }
            }
        }
    }

    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<opendal::Operator>> {
        self.idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn keep(&self, op: Option<opendal::Operator>) {
        self.idle().extend(op);
    }

    fn list_with_retry(
        &self,
        op: &mut Option<opendal::Operator>,
        dir: &str,
    ) -> Result<Vec<opendal::Entry>, String> {
        let attempts = self.listing.attempts.max(1);
        let mut pause = self.listing.backoff;
        let mut attempt = 1;
        loop {
            let fault = match op.take().map_or_else(|| (self.factory)(), Ok) {
                Ok(open) => match list_once(&open, dir, self.listing.timeout) {
                    Ok(entries) => {
                        *op = Some(open);
                        return Ok(entries);
                    }
                    // `open` is dropped here: the next attempt, if any, gets a
                    // connection of its own.
                    Err(fault) => fault,
                },
                Err(_) => ListFault {
                    cause: "a connection to the destination could not be opened",
                    retry: true,
                },
            };
            if !fault.retry || attempt >= attempts {
                return Err(format!(
                    "one directory did not list after {attempt} attempts: {}",
                    fault.cause
                ));
            }
            std::thread::sleep(pause);
            pause = pause.saturating_mul(2).min(MAX_LIST_BACKOFF);
            attempt += 1;
        }
    }
}

impl PackIo for OperatorIo {
    fn write(&self, path: &str, bytes: Bytes) -> anyhow::Result<()> {
        backend_call("writing the temporary file", || self.op.write(path, bytes)).map(|_| ())
    }

    fn read(&self, path: &str) -> anyhow::Result<Bytes> {
        backend_call("reading the temporary file back", || self.op.read(path))
            .map(|buffer| buffer.to_bytes())
    }

    fn exists(&self, path: &str) -> anyhow::Result<bool> {
        backend_call("checking whether the file already exists", || {
            self.op.exists(path)
        })
    }

    fn rename(&self, from: &str, to: &str) -> anyhow::Result<()> {
        backend_call("renaming the temporary file into place", || {
            self.op.rename(from, to)
        })
        .map(|_| ())
    }

    fn delete(&self, path: &str) -> anyhow::Result<()> {
        backend_call("deleting a file", || self.op.delete(path)).map(|_| ())
    }

    fn list_files(&self, dir: &str) -> anyhow::Result<Vec<FileEntry>> {
        let entries = self.walk(dir)?;
        let mut out = Vec::new();
        for entry in entries {
            let meta = entry.metadata();
            if !meta.is_file() {
                continue;
            }
            let path = entry.path().trim_start_matches('/').to_string();
            // Some services omit mtime from a listing; ask once per file that
            // turns out to be a tmp candidate is the caller's business, so a
            // plain stat here would cost a round trip per pack. Only names
            // that look like tmp debris get one (see `classify`).
            let mut mtime = meta.last_modified().and_then(unix_secs);
            let mut bytes = meta.content_length();
            if mtime.is_none() && classify(&path).is_some() {
                if let Ok(stat) = self.op.stat(&path) {
                    mtime = stat.last_modified().and_then(unix_secs);
                    bytes = stat.content_length();
                }
            }
            out.push(FileEntry { path, bytes, mtime });
        }
        // Several connections answer in no particular order.
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }
}

// ---------------------------------------------------------------- names ----

/// Which spelling of tmp debris a path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TmpKind {
    /// `<id>.tmp-<unix>-<16 hex>`: this module's own (ADR-063 D1).
    Current,
    /// `<id>-tmp-`: rustic's local backend, killed between write and rename.
    LegacyLocal,
    /// A file inside the old `.chat-stasher-tmp` staging directory.
    LegacyStaging,
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The tmp name for `id_hex` started at `now` with random suffix `random`.
#[must_use]
pub fn tmp_name(id_hex: &str, now: u64, random: [u8; 8]) -> String {
    let mut suffix = String::with_capacity(16);
    for byte in random {
        suffix.push_str(&format!("{byte:02x}"));
    }
    format!("{id_hex}.tmp-{now}-{suffix}")
}

/// Parse a current-format tmp file name into `(id hex, unix seconds)`.
#[must_use]
pub fn parse_tmp_name(name: &str) -> Option<(&str, u64)> {
    let (id, rest) = name.split_once(".tmp-")?;
    let (secs, random) = rest.split_once('-')?;
    if !is_hex(id, 64) || !is_hex(random, 16) || secs.is_empty() {
        return None;
    }
    if !secs.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((id, secs.parse().ok()?))
}

/// Classify a repository-relative path as tmp debris, with the timestamp its
/// name carries (current format only). `None` is any other file: **never**
/// touched by this module.
#[must_use]
pub fn classify(path: &str) -> Option<(TmpKind, Option<u64>)> {
    if path.starts_with(LEGACY_STAGING_DIR) && path[LEGACY_STAGING_DIR.len()..].starts_with('/') {
        return Some((TmpKind::LegacyStaging, None));
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    if let Some((_, secs)) = parse_tmp_name(name) {
        return Some((TmpKind::Current, Some(secs)));
    }
    if let Some(id) = name.strip_suffix("-tmp-") {
        if is_hex(id, 64) {
            return Some((TmpKind::LegacyLocal, None));
        }
    }
    None
}

// ----------------------------------------------------------- publication ----

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Which repository file type a publication is for. The id of every one of
/// them is the SHA-256 of its stored bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Pack,
    /// `index/<id>` (W1068).
    Index,
    /// `snapshots/<id>` (W1068).
    Snapshot,
}

impl FileKind {
    /// The directory the file (and its tmp) sits in.
    fn dir(self, id_hex: &str) -> String {
        match self {
            Self::Pack => format!("data/{}", &id_hex[..2]),
            Self::Index => "index".to_string(),
            Self::Snapshot => "snapshots".to_string(),
        }
    }

    /// Words for messages: `a pack`, `an index file`, `a snapshot file`.
    fn noun(self) -> &'static str {
        match self {
            Self::Pack => "a pack",
            Self::Index => "an index file",
            Self::Snapshot => "a snapshot file",
        }
    }

    /// The kind a rustic file type is published as, or `None` for a type this
    /// module never touches. Index and snapshot files only when `metadata`
    /// (the SFTP family) is on.
    #[must_use]
    pub fn from_type(tpe: FileType, metadata: bool) -> Option<Self> {
        match tpe {
            FileType::Pack => Some(Self::Pack),
            FileType::Index if metadata => Some(Self::Index),
            FileType::Snapshot if metadata => Some(Self::Snapshot),
            _ => None,
        }
    }
}

/// The final path of a file.
fn final_path(kind: FileKind, id_hex: &str) -> String {
    format!("{}/{}", kind.dir(id_hex), id_hex)
}

/// What a successful publication did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    /// Verified, then renamed into place.
    Renamed,
    /// The final name already held byte-identical content (M2): only our own
    /// tmp was removed.
    AlreadyPresent,
}

/// Why a publication stopped.
#[derive(Debug)]
pub enum PublishError {
    /// An operation failed. Nothing was published under the final name.
    Io(anyhow::Error),
    /// The read-back did not hash to the id. The tmp was removed.
    VerifyMismatch,
    /// The final name exists with different bytes (M2). Nothing was touched;
    /// our verified tmp stays for a human to compare.
    Collision,
}

impl PublishError {
    fn describe(&self, kind: FileKind) -> String {
        let noun = kind.noun();
        match self {
            Self::Io(error) => format!("{error:#}"),
            Self::VerifyMismatch => format!(
                "{noun} read back from the destination did not hash to its id, so it was not \
                 published"
            ),
            Self::Collision => format!(
                "atomic publication stopped: a file already holds the name of {noun} with \
                 different bytes; it was not touched. Someone has written a formal name wrong; \
                 a person needs to look"
            ),
        }
    }
}

/// Publish one pack: tmp, verify, rename (ADR-063 D1). `now` and `random`
/// are parameters so tests can name the tmp.
///
/// Whatever the failure, nothing is ever written under the final name except
/// by the final rename, which only follows a passed verification.
pub fn publish(
    io: &dyn PackIo,
    id_hex: &str,
    bytes: Bytes,
    now: u64,
    random: [u8; 8],
) -> Result<Published, PublishError> {
    publish_file(io, FileKind::Pack, id_hex, bytes, now, random)
}

/// [`publish`] for any [`FileKind`] (W1068).
pub fn publish_file(
    io: &dyn PackIo,
    kind: FileKind,
    id_hex: &str,
    bytes: Bytes,
    now: u64,
    random: [u8; 8],
) -> Result<Published, PublishError> {
    publish_to(
        io,
        kind,
        id_hex,
        bytes,
        &tmp_path(kind, id_hex, now, random),
    )
}

/// The repository-relative path of a file's tmp.
fn tmp_path(kind: FileKind, id_hex: &str, now: u64, random: [u8; 8]) -> String {
    format!("{}/{}", kind.dir(id_hex), tmp_name(id_hex, now, random))
}

fn publish_to(
    io: &dyn PackIo,
    kind: FileKind,
    id_hex: &str,
    bytes: Bytes,
    tmp: &str,
) -> Result<Published, PublishError> {
    let final_path = final_path(kind, id_hex);
    let tmp = tmp.to_string();

    if let Err(error) = io.write(&tmp, bytes) {
        // Best effort only: a failed write may have left part of the tmp,
        // which is exactly what the 7-day sweep exists for.
        drop(io.delete(&tmp));
        return Err(PublishError::Io(error));
    }
    // Ruling 1: read back from the backend itself and hash to the id.
    let read_back = match io.read(&tmp) {
        Ok(read_back) => read_back,
        Err(error) => return Err(PublishError::Io(error)),
    };
    if sha256_hex(&read_back) != id_hex {
        drop(io.delete(&tmp));
        return Err(PublishError::VerifyMismatch);
    }
    drop(read_back);

    let target_exists = io.exists(&final_path).map_err(PublishError::Io)?;
    if !target_exists {
        match io.rename(&tmp, &final_path) {
            Ok(()) => return Ok(Published::Renamed),
            Err(error) => {
                // SFTP v3 refuses a rename over an existing name: a writer
                // that raced us may have just published the same id.
                // An existence check that itself fails is an unknown, not a
                // "no": the rename's own error is what gets reported.
                if !matches!(io.exists(&final_path), Ok(true)) {
                    return Err(PublishError::Io(error));
                }
            }
        }
    }
    settle_collision(io, &final_path, id_hex, &tmp)
}

/// M2: the final name exists. Equal hash ⇒ remove our tmp, success;
/// different ⇒ stop and touch nothing.
fn settle_collision(
    io: &dyn PackIo,
    final_path: &str,
    id_hex: &str,
    tmp: &str,
) -> Result<Published, PublishError> {
    let existing = io.read(final_path).map_err(PublishError::Io)?;
    if sha256_hex(&existing) == id_hex {
        io.delete(tmp).map_err(PublishError::Io)?;
        Ok(Published::AlreadyPresent)
    } else {
        Err(PublishError::Collision)
    }
}

fn os_random() -> anyhow::Result<[u8; 8]> {
    let mut random = [0_u8; 8];
    getrandom::fill(&mut random).map_err(|_| anyhow!("the operating system gave no randomness"))?;
    Ok(random)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// -------------------------------------------------------------- backend ----

type IoFactory = Box<dyn Fn() -> anyhow::Result<Arc<dyn PackIo>> + Send + Sync>;

/// Wraps rustic's backend so a *pack* write becomes [`publish`]. Everything
/// else, and every read, is delegated untouched.
pub struct AtomicPackBackend {
    inner: Arc<dyn WriteBackend>,
    factory: IoFactory,
    io: Mutex<Option<Arc<dyn PackIo>>>,
    policy: RetryPolicy,
    /// Whether index and snapshot files are published like packs (the SFTP
    /// family only, W1068).
    metadata: bool,
    /// Whether listings are served from the writer's own IO instead of the
    /// inner backend (every `opendal:` destination, W1079):
    /// `rustic_backend`'s opendal lister drops a listing error and returns
    /// whatever it had collected as a complete answer. Callers read "not
    /// listed" as "not there", and rustic's cache deletes what is not listed.
    authoritative_listing: bool,
    /// Whether this destination needs tmp-then-rename publication at all; an
    /// object store wrapped only for its listing does not (D2).
    publishes: bool,
    /// Tmp files this process created, failed to remove after a failed
    /// attempt (the destination was unreachable even on a fresh connection),
    /// and will try to remove again on the next attempt that gets through.
    pending: Mutex<Vec<String>>,
}

/// How a failed pack upload is retried (W1055 review M2): each retry is a
/// whole new attempt (new tmp name) on a fresh connection, after the failed
/// attempt's tmp was removed.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// Total attempts, the first included.
    pub attempts: usize,
    /// Pause before each further attempt.
    pub backoff: std::time::Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 2,
            backoff: std::time::Duration::from_secs(2),
        }
    }
}

impl std::fmt::Debug for AtomicPackBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AtomicPackBackend")
    }
}

impl AtomicPackBackend {
    /// Wrap `inner`, building the writer lazily from `factory` on the first
    /// pack write: a push that writes no pack, and every read command, never
    /// opens a second connection.
    pub fn around(inner: Arc<dyn WriteBackend>, factory: IoFactory) -> Arc<dyn WriteBackend> {
        Self::around_with_policy(inner, factory, RetryPolicy::default())
    }

    /// [`Self::around`] with an explicit retry policy.
    pub fn around_with_policy(
        inner: Arc<dyn WriteBackend>,
        factory: IoFactory,
        policy: RetryPolicy,
    ) -> Arc<dyn WriteBackend> {
        Self::around_covering(inner, factory, policy, false)
    }

    /// [`Self::around_with_policy`] that also publishes index and snapshot
    /// files atomically when `metadata` is set (W1068).
    pub fn around_covering(
        inner: Arc<dyn WriteBackend>,
        factory: IoFactory,
        policy: RetryPolicy,
        metadata: bool,
    ) -> Arc<dyn WriteBackend> {
        Self::build(inner, factory, policy, metadata, false, true)
    }

    /// [`Self::around_covering`] that also answers every listing from the
    /// writer's own IO, so a listing that fails part-way is an error and never
    /// a shorter list (W1079). Reads still go to `inner`.
    pub fn around_listing(
        inner: Arc<dyn WriteBackend>,
        factory: IoFactory,
        policy: RetryPolicy,
        metadata: bool,
    ) -> Arc<dyn WriteBackend> {
        Self::build(inner, factory, policy, metadata, true, true)
    }

    fn build(
        inner: Arc<dyn WriteBackend>,
        factory: IoFactory,
        policy: RetryPolicy,
        metadata: bool,
        authoritative_listing: bool,
        publishes: bool,
    ) -> Arc<dyn WriteBackend> {
        Arc::new(Self {
            inner,
            factory,
            io: Mutex::new(None),
            policy,
            metadata,
            authoritative_listing,
            publishes,
            pending: Mutex::new(Vec::new()),
        })
    }

    /// Wrap `inner` for `cfg`'s destination, or hand it back when there is
    /// nothing to add: `rest:`, whose lister reports its own failures.
    /// Publication covers the SFTP and local-directory families only (S3/R2
    /// are atomic already: D2); the strict listing covers every `opendal:`
    /// destination.
    pub fn wrap(
        inner: Arc<dyn WriteBackend>,
        cfg: &crate::store::StoreConfig,
    ) -> Arc<dyn WriteBackend> {
        let publication = cfg.pack_publication_target();
        let publishes = publication.is_some();
        let listing = cfg
            .repo_root
            .strip_prefix("opendal:")
            .map(|scheme| (scheme.to_string(), cfg.backend_options()));
        let authoritative_listing = listing.is_some();
        let Some((scheme, options)) = publication.or(listing) else {
            return inner;
        };
        Self::build(
            inner,
            Box::new(move || {
                let io: Arc<dyn PackIo> = Arc::new(OperatorIo::open(&scheme, options.clone())?);
                Ok(io)
            }),
            RetryPolicy::default(),
            cfg.publishes_metadata_atomically(),
            authoritative_listing,
            publishes,
        )
    }

    fn io(&self) -> anyhow::Result<Arc<dyn PackIo>> {
        let mut slot = self
            .io
            .lock()
            .map_err(|_| anyhow!("the atomic writer lock was poisoned"))?;
        if let Some(io) = slot.as_ref() {
            return Ok(Arc::clone(io));
        }
        let io = (self.factory)()?;
        *slot = Some(Arc::clone(&io));
        Ok(io)
    }

    /// Drop the cached connection and open a fresh one, remembering it.
    fn fresh_io(&self) -> anyhow::Result<Arc<dyn PackIo>> {
        let mut slot = self
            .io
            .lock()
            .map_err(|_| anyhow!("the atomic writer lock was poisoned"))?;
        *slot = None;
        let io = (self.factory)()?;
        *slot = Some(Arc::clone(&io));
        Ok(io)
    }

    /// Best-effort removal of `tmp` (and anything an earlier failure could
    /// not remove) on a fresh connection. Returns how many files remain.
    fn clean_up(&self, tmp: &str) -> usize {
        // A poisoned lock still holds the list; losing it would forget files.
        let mut wanted: Vec<String> = std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        wanted.push(tmp.to_string());
        let mut left = Vec::new();
        match self.fresh_io() {
            Ok(io) => {
                for path in wanted {
                    if io.delete(&path).is_err() {
                        left.push(path);
                    }
                }
            }
            Err(_) => left = wanted,
        }
        let count = left.len();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(left);
        count
    }

    fn publish_with_retry(
        &self,
        kind: FileKind,
        id_hex: &str,
        bytes: &Bytes,
    ) -> Result<(), String> {
        let attempts = self.policy.attempts.max(1);
        let mut io = self.io().map_err(|e| unreachable_words(kind, &e))?;
        let mut last = String::new();
        let mut left = 0;
        for attempt in 1..=attempts {
            let random = os_random().map_err(|e| format!("{e:#}"))?;
            let tmp = tmp_path(kind, id_hex, unix_now(), random);
            match publish_to(&*io, kind, id_hex, bytes.clone(), &tmp) {
                Ok(_) => {
                    // A connection that works again can also finish earlier
                    // cleanup.
                    if self.pending.lock().is_ok_and(|p| !p.is_empty()) {
                        self.clean_up(&tmp);
                    }
                    return Ok(());
                }
                Err(PublishError::Collision) => return Err(PublishError::Collision.describe(kind)),
                Err(failure) => {
                    last = failure.describe(kind);
                    left = self.clean_up(&tmp);
                    if attempt < attempts {
                        std::thread::sleep(self.policy.backoff);
                        match self.io() {
                            Ok(fresh) => io = fresh,
                            Err(e) => {
                                last = unreachable_words(kind, &e);
                                break;
                            }
                        }
                    }
                }
            }
        }
        let cleanup = if left == 0 {
            "the temporary files the failed attempt(s) left were removed".to_string()
        } else {
            format!(
                "{left} temporary file(s) could not be removed right now because the destination \
                 was unreachable; a later push removes them (after 7 days at the latest)"
            )
        };
        Err(format!(
            "uploading {} to the destination failed after {attempts} attempt(s): {last}. \
             Nothing was published under a final name, and {cleanup}. The next push tries again",
            kind.noun()
        ))
    }
}

fn unreachable_words(kind: FileKind, error: &anyhow::Error) -> String {
    format!(
        "the destination could not be reached for the upload of {} ({error:#})",
        kind.noun()
    )
}

fn backend_error(text: String) -> Box<RusticError> {
    RusticError::new(ErrorKind::Backend, text)
}

impl AtomicPackBackend {
    /// Every file of `tpe`, from the writer's own IO. Any listing failure is an
    /// error: a list that stops part-way is never returned as a complete one,
    /// because every caller reads "not listed" as "not there" (W1079). Names
    /// that are not ids (tmp debris, strays) are skipped, as the inner lister
    /// does.
    fn list_authoritatively(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        let dir = format!("{}/", tpe.dirname());
        let io = self
            .io()
            .map_err(|e| backend_error(format!("could not list {dir}: {e}")))?;
        let files = io.list_files(&dir).map_err(|e| {
            backend_error(format!(
                "listing {dir} did not finish, so what it holds is unknown: {e}"
            ))
        })?;
        let mut out = Vec::with_capacity(files.len());
        for file in files {
            let name = file.path.rsplit('/').next().unwrap_or(&file.path);
            let Some(id) = Id::parse_some(name, tpe) else {
                continue;
            };
            let size = u32::try_from(file.bytes).map_err(|_| {
                backend_error(format!(
                    "a file in {dir} is larger than the repository format allows"
                ))
            })?;
            out.push((id, size));
        }
        Ok(out)
    }
}

impl ReadBackend for AtomicPackBackend {
    fn location(&self) -> String {
        self.inner.location()
    }

    fn list_with_size(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        if !self.authoritative_listing || tpe == FileType::Config {
            return self.inner.list_with_size(tpe);
        }
        self.list_authoritatively(tpe)
    }

    fn read_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes> {
        self.inner.read_full(tpe, id)
    }

    fn read_partial(
        &self,
        tpe: FileType,
        id: &Id,
        cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<Bytes> {
        self.inner.read_partial(tpe, id, cacheable, offset, length)
    }

    fn warmup_path(&self, tpe: FileType, id: &Id) -> String {
        self.inner.warmup_path(tpe, id)
    }

    fn needs_warm_up(&self) -> bool {
        self.inner.needs_warm_up()
    }

    fn warm_up(&self, tpe: FileType, id: &Id) -> RusticResult<()> {
        self.inner.warm_up(tpe, id)
    }
}

impl WriteBackend for AtomicPackBackend {
    fn create(&self) -> RusticResult<()> {
        self.inner.create()
    }

    fn write_bytes(&self, tpe: FileType, id: &Id, cacheable: bool, buf: Bytes) -> RusticResult<()> {
        let kind = FileKind::from_type(tpe, self.metadata).filter(|_| self.publishes);
        let Some(kind) = kind else {
            return self.inner.write_bytes(tpe, id, cacheable, buf);
        };
        self.publish_with_retry(kind, &id.to_hex(), &buf)
            .map_err(backend_error)
    }

    fn remove(&self, tpe: FileType, id: &Id, cacheable: bool) -> RusticResult<()> {
        self.inner.remove(tpe, id, cacheable)
    }
}

// ----------------------------------------------------------------- sweep ----

/// One tmp-debris file and what is known about its age.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmpEntry {
    pub kind: TmpKind,
    pub path: String,
    pub bytes: u64,
    /// The unix seconds in the name (current format only).
    pub name_secs: Option<u64>,
    pub mtime: Option<u64>,
}

/// Whether the by-name sweep may delete an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Age {
    /// Older than seven days by every clock the spelling carries.
    Due,
    /// Younger than seven days by at least one clock.
    Young,
    /// A clock the spelling needs could not be read: never deleted (ruling 5).
    Unknown,
}

impl TmpEntry {
    /// Ruling 5: the current format needs the name's timestamp **and** the
    /// backend mtime, both older than seven days. The two older spellings
    /// carry no timestamp, so the backend mtime is their only clock.
    #[must_use]
    pub fn age(&self, now: u64) -> Age {
        let old = |secs: u64| now.saturating_sub(secs) > SWEEP_AGE_SECS;
        match (self.kind, self.name_secs, self.mtime) {
            (TmpKind::Current, Some(name), Some(mtime)) => {
                if old(name) && old(mtime) {
                    Age::Due
                } else {
                    Age::Young
                }
            }
            (TmpKind::Current, _, _) => Age::Unknown,
            (_, _, Some(mtime)) => {
                if old(mtime) {
                    Age::Due
                } else {
                    Age::Young
                }
            }
            (_, _, None) => Age::Unknown,
        }
    }
}

/// The read-only inventory of tmp debris: what doctor and `prune-orphans`
/// report (ruling 6) and what [`sweep`] acts on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TmpSurvey {
    pub entries: Vec<TmpEntry>,
    /// Directories that could not be listed: the survey is incomplete there,
    /// which is an unknown and never a zero.
    pub unlisted: usize,
}

impl TmpSurvey {
    #[must_use]
    pub fn files(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.bytes).sum()
    }

    /// Entries a push connection would delete now.
    #[must_use]
    pub fn due(&self, now: u64) -> usize {
        self.entries
            .iter()
            .filter(|e| e.age(now) == Age::Due)
            .count()
    }

    /// Whether there is anything a surface owes the reader. A healthy
    /// repository is silent; an unlisted directory is not silence.
    #[must_use]
    pub fn has_anything_to_say(&self) -> bool {
        !self.entries.is_empty() || self.unlisted > 0
    }
}

/// List the tmp debris under `io`'s root. Read-only.
pub fn survey(io: &dyn PackIo) -> TmpSurvey {
    let mut out = TmpSurvey::default();
    for dir in SURVEY_DIRS {
        match io.list_files(dir) {
            Ok(files) => {
                for file in files {
                    if let Some((kind, name_secs)) = classify(&file.path) {
                        out.entries.push(TmpEntry {
                            kind,
                            path: file.path,
                            bytes: file.bytes,
                            name_secs,
                            mtime: file.mtime,
                        });
                    }
                }
            }
            Err(_) => out.unlisted += 1,
        }
    }
    out.entries.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// What one sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub removed: usize,
    pub removed_bytes: u64,
    pub kept_young: usize,
    pub kept_unknown_age: usize,
    pub failed: usize,
    pub unlisted: usize,
}

/// Delete tmp debris that is due. **Push connections only** (ruling 2): this
/// is called from the push path and nowhere else. A failure to delete one
/// file never stops the others and never fails the push.
pub fn sweep(io: &dyn PackIo, now: u64) -> SweepReport {
    let found = survey(io);
    let mut report = SweepReport {
        unlisted: found.unlisted,
        ..SweepReport::default()
    };
    for entry in &found.entries {
        match entry.age(now) {
            Age::Due => match io.delete(&entry.path) {
                Ok(()) => {
                    report.removed += 1;
                    report.removed_bytes += entry.bytes;
                }
                Err(_) => report.failed += 1,
            },
            Age::Young => report.kept_young += 1,
            Age::Unknown => report.kept_unknown_age += 1,
        }
    }
    report
}

/// The covered destination's [`PackIo`], or `None` for a family this module
/// leaves alone (S3/R2, rest).
pub fn io_for_config(cfg: &crate::store::StoreConfig) -> anyhow::Result<Option<Arc<dyn PackIo>>> {
    let Some((scheme, options)) = cfg.pack_publication_target() else {
        return Ok(None);
    };
    let io: Arc<dyn PackIo> =
        Arc::new(OperatorIo::open(&scheme, options).context("open the destination")?);
    Ok(Some(io))
}

/// Run the sweep for a push on `cfg`'s destination. `None`: the destination
/// is not a covered family. Errors opening the destination are returned for
/// the caller to word; they must not fail the push.
pub fn sweep_for_config(cfg: &crate::store::StoreConfig) -> anyhow::Result<Option<SweepReport>> {
    Ok(io_for_config(cfg)?.map(|io| sweep(&*io, unix_now())))
}

/// The read-only survey for `cfg`'s destination (doctor, `prune-orphans`).
pub fn survey_for_config(cfg: &crate::store::StoreConfig) -> anyhow::Result<Option<TmpSurvey>> {
    Ok(io_for_config(cfg)?.map(|io| survey(&*io)))
}

/// Current unix seconds, for surfaces that need to ask [`TmpSurvey::due`].
#[must_use]
pub fn now_secs() -> u64 {
    unix_now()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "ab00000000000000000000000000000000000000000000000000000000000001";

    /// L1: an unexpected panic from an SFTP-backed OpenDAL call becomes an
    /// error so the atomic writer can retry on a fresh operator.
    #[test]
    fn backend_call_contains_panics_as_errors() {
        let error = backend_call::<()>("checking destination metadata", || {
            panic!("synthetic injected backend panic")
        })
        .expect_err("backend panics must be returned to the caller");

        assert!(error.to_string().contains("backend panicked"));
    }

    #[test]
    fn a_tmp_name_round_trips_and_nothing_else_parses() {
        let name = tmp_name(ID, 1_700_000_000, [0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4]);
        assert_eq!(name, format!("{ID}.tmp-1700000000-deadbeef01020304"));
        assert_eq!(parse_tmp_name(&name), Some((ID, 1_700_000_000)));
        // Not tmp names: the id alone, a short random part, a non-id prefix.
        assert_eq!(parse_tmp_name(ID), None);
        assert_eq!(parse_tmp_name(&format!("{ID}.tmp-17-dead")), None);
        assert_eq!(parse_tmp_name("zz.tmp-17-deadbeef01020304"), None);
        assert_eq!(parse_tmp_name(&format!("{ID}.tmp--deadbeef01020304")), None);
    }

    #[test]
    fn only_the_three_spellings_classify_and_a_real_pack_never_does() {
        assert_eq!(classify(&format!("data/ab/{ID}")), None);
        assert_eq!(classify("config"), None);
        assert_eq!(classify("index/notes.txt"), None);
        assert_eq!(
            classify(&format!("data/ab/{ID}.tmp-5-0011223344556677")),
            Some((TmpKind::Current, Some(5)))
        );
        assert_eq!(
            classify(&format!("index/ab/{ID}-tmp-")),
            Some((TmpKind::LegacyLocal, None))
        );
        assert_eq!(
            classify(".chat-stasher-tmp/anything"),
            Some((TmpKind::LegacyStaging, None))
        );
        // A neighbour directory that merely starts with the staging name.
        assert_eq!(classify(".chat-stasher-tmp-other/x"), None);
    }

    fn entry(kind: TmpKind, name_secs: Option<u64>, mtime: Option<u64>) -> TmpEntry {
        TmpEntry {
            kind,
            path: "p".into(),
            bytes: 1,
            name_secs,
            mtime,
        }
    }

    #[test]
    fn age_needs_both_clocks_for_the_current_format_and_unreadable_never_deletes() {
        let now = 10_000_000;
        let old = now - SWEEP_AGE_SECS - 1;
        let edge = now - SWEEP_AGE_SECS;
        let young = now - 60;
        let current = |n, m| entry(TmpKind::Current, n, m).age(now);
        assert_eq!(current(Some(old), Some(old)), Age::Due);
        // Exactly seven days is not yet older than seven days.
        assert_eq!(current(Some(edge), Some(edge)), Age::Young);
        // The conservative clock wins in both directions.
        assert_eq!(current(Some(old), Some(young)), Age::Young);
        assert_eq!(current(Some(young), Some(old)), Age::Young);
        // Either clock unreadable: keep, and say so.
        assert_eq!(current(Some(old), None), Age::Unknown);
        assert_eq!(current(None, Some(old)), Age::Unknown);
        // A name stamped in the future (skewed clock) is young, not due.
        assert_eq!(current(Some(now + 9_999), Some(old)), Age::Young);
        // The older spellings carry no stamp: the backend mtime alone.
        assert_eq!(
            entry(TmpKind::LegacyLocal, None, Some(old)).age(now),
            Age::Due
        );
        assert_eq!(
            entry(TmpKind::LegacyStaging, None, Some(young)).age(now),
            Age::Young
        );
        assert_eq!(
            entry(TmpKind::LegacyLocal, None, None).age(now),
            Age::Unknown
        );
    }

    #[test]
    fn a_bare_opendal_kind_never_reaches_the_user() {
        let error = opendal::Error::new(opendal::ErrorKind::Unexpected, "secret-host path");
        let words = failure_words("writing the temporary file", &error).to_string();
        assert!(
            words.starts_with("writing the temporary file failed: "),
            "{words}"
        );
        assert!(words.contains("failed or was interrupted"), "{words}");
        assert!(
            !words.contains("Unexpected") && !words.contains("secret-host"),
            "{words}"
        );
        let denied = opendal::Error::new(opendal::ErrorKind::PermissionDenied, "x");
        assert!(failure_words("renaming", &denied)
            .to_string()
            .contains("refused permission"));
    }

    /// A storage service shaped like the SFTP one (no recursive listing, so
    /// opendal walks directory by directory) that fails on request.
    mod flaky {
        use opendal::raw::{oio, Access, AccessorInfo, OpList, RpList};
        use opendal::{Capability, EntryMode, Error, ErrorKind, Metadata};
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        #[derive(Debug, Default)]
        pub struct Faults {
            /// Listings of this directory still to fail when they are opened.
            pub open: BTreeMap<String, usize>,
            /// Listings of this directory still to fail after one entry.
            pub mid: BTreeMap<String, usize>,
        }

        #[derive(Debug, Clone)]
        pub struct Service {
            pub tree: Arc<BTreeMap<String, Vec<String>>>,
            pub faults: Arc<Mutex<Faults>>,
        }

        /// What a dropped SSH connection looks like, with a host name in it
        /// that must never reach the user.
        fn dropped() -> Error {
            Error::new(ErrorKind::Unexpected, "sftp error")
                .set_source(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "Connection to secret-host closed: Broken pipe",
                ))
                .set_temporary()
        }

        fn take(map: &mut BTreeMap<String, usize>, path: &str) -> bool {
            match map.get_mut(path) {
                Some(left) if *left > 0 => {
                    *left -= 1;
                    true
                }
                _ => false,
            }
        }

        pub struct Lister {
            entries: std::vec::IntoIter<String>,
            fail_after: Option<usize>,
        }

        impl oio::List for Lister {
            async fn next(&mut self) -> opendal::Result<Option<oio::Entry>> {
                match self.fail_after.as_mut() {
                    Some(0) => return Err(dropped()),
                    Some(left) => *left -= 1,
                    None => {}
                }
                Ok(self.entries.next().map(|path| {
                    let meta = if path.ends_with('/') {
                        Metadata::new(EntryMode::DIR)
                    } else {
                        Metadata::new(EntryMode::FILE).with_content_length(7)
                    };
                    oio::Entry::new(&path, meta)
                }))
            }
        }

        impl Access for Service {
            type Reader = ();
            type Writer = ();
            type Lister = Lister;
            type Deleter = ();
            type Copier = ();

            fn info(&self) -> Arc<AccessorInfo> {
                let info = AccessorInfo::default();
                info.set_scheme("flaky").set_native_capability(Capability {
                    list: true,
                    ..Default::default()
                });
                Arc::new(info)
            }

            async fn list(&self, path: &str, _: OpList) -> opendal::Result<(RpList, Lister)> {
                let mut faults = self.faults.lock().unwrap();
                if take(&mut faults.open, path) {
                    return Err(dropped());
                }
                let fail_after = take(&mut faults.mid, path).then_some(1);
                let entries = self.tree.get(path).cloned().unwrap_or_default();
                Ok((
                    RpList::default(),
                    Lister {
                        entries: entries.into_iter(),
                        fail_after,
                    },
                ))
            }
        }
    }

    const SHARDS: [&str; 4] = ["aa", "bb", "cc", "dd"];

    fn flaky_over(service: flaky::Service, retries: usize) -> OperatorIo {
        OperatorIo::from_factory(
            Arc::new(move || Ok(opendal::OperatorBuilder::new(service.clone()).finish())),
            retries,
            ListPolicy {
                attempts: retries + 1,
                backoff: Duration::from_millis(1),
                timeout: Duration::from_secs(5),
                workers: 3,
            },
        )
        .expect("flaky operator")
    }

    /// `data/<xx>/` with two files in each of four directories.
    fn flaky_io(faults: flaky::Faults, retries: usize) -> OperatorIo {
        let mut tree = BTreeMap::new();
        tree.insert(
            "data/".to_string(),
            SHARDS.iter().map(|s| format!("data/{s}/")).collect(),
        );
        for shard in SHARDS {
            tree.insert(
                format!("data/{shard}/"),
                (1..=2)
                    .map(|n| format!("data/{shard}/{shard}{n}"))
                    .collect(),
            );
        }
        let service = flaky::Service {
            tree: Arc::new(tree),
            faults: Arc::new(Mutex::new(faults)),
        };
        flaky_over(service, retries)
    }

    fn every_file() -> Vec<String> {
        SHARDS
            .iter()
            .flat_map(|s| (1..=2).map(move |n| format!("data/{s}/{s}{n}")))
            .collect()
    }

    fn sorted_paths(files: Vec<FileEntry>) -> Vec<String> {
        let mut paths: Vec<String> = files.into_iter().map(|f| f.path).collect();
        paths.sort();
        paths
    }

    /// L1: a connection dropped while a subdirectory is being opened costs a
    /// retry of that directory, never the directory's files.
    #[test]
    fn a_drop_opening_a_subdirectory_loses_no_files() {
        let mut faults = flaky::Faults::default();
        faults.open.insert("data/bb/".to_string(), 1);
        let files = flaky_io(faults, 2)
            .list_files("data/")
            .expect("one drop is survivable");
        assert_eq!(sorted_paths(files), every_file());
    }

    /// L1: a drop part-way through a directory neither loses nor repeats files.
    #[test]
    fn a_drop_inside_a_directory_loses_and_repeats_nothing() {
        let mut faults = flaky::Faults::default();
        faults.mid.insert("data/cc/".to_string(), 1);
        faults.mid.insert("data/".to_string(), 1);
        let files = flaky_io(faults, 2)
            .list_files("data/")
            .expect("one drop is survivable");
        assert_eq!(sorted_paths(files), every_file());
    }

    /// L1: a second walk reuses the first one's connection instead of opening
    /// another against the account's limit.
    #[test]
    fn a_second_walk_opens_no_new_connection() {
        let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut io = flaky_io(flaky::Faults::default(), 0);
        io.listing.workers = 1;
        let (inner, count) = (io.factory.clone(), opened.clone());
        io.factory = Arc::new(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            inner()
        });
        io.list_files("data/").expect("first walk");
        io.list_files("data/").expect("second walk");
        assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// L1: rustic deletes every cached file a listing does not name
    /// (`vendor/rustic_core/src/backend/cache.rs`, `list_with_size`), so one
    /// drop while `index/` is listed must not cost the local cache. A file
    /// that a complete listing really does not name is still dropped.
    #[test]
    fn a_drop_while_listing_index_leaves_the_local_cache_alone() {
        use rustic_backend::BackendOptions;
        use rustic_core::repofile::{IndexId, MasterKey};
        use rustic_core::{
            ConfigOptions, Credentials, KeyOptions, Repository, RepositoryBackends,
            RepositoryOptions,
        };

        let repo_dir = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        let held: Vec<String> = ["1a", "2b"].iter().map(|p| p.repeat(32)).collect();
        let gone = "3c".repeat(32);

        let mut tree = BTreeMap::new();
        tree.insert(
            "index/".to_string(),
            held.iter().map(|id| format!("index/{id}")).collect(),
        );
        let faults = Arc::new(Mutex::new(flaky::Faults::default()));
        let service = flaky::Service {
            tree: Arc::new(tree),
            faults: faults.clone(),
        };
        let factory: IoFactory = Box::new(move || {
            let service = service.clone();
            let io: Arc<dyn PackIo> = Arc::new(flaky_over(service, 2));
            Ok(io)
        });
        let local = BackendOptions::default()
            .repository(repo_dir.path().to_str().unwrap())
            .to_backends()
            .unwrap()
            .repository();
        let backends = RepositoryBackends::new(
            AtomicPackBackend::around_listing(local, factory, RetryPolicy::default(), false),
            None,
        );
        let options = RepositoryOptions::default().cache_dir(cache_dir.path().to_path_buf());
        let repo = Repository::new(&options, &backends)
            .unwrap()
            .init(
                &Credentials::Masterkey(MasterKey::new()),
                &KeyOptions::default(),
                &ConfigOptions::default(),
            )
            .unwrap();

        let cache = cache_dir.path().join(repo.config().id.to_hex().as_str());
        let cached = |id: &str| cache.join("index").join(&id[..2]).join(id);
        for id in held.iter().chain([&gone]) {
            std::fs::create_dir_all(cached(id).parent().unwrap()).unwrap();
            std::fs::write(cached(id), [0_u8; 7]).unwrap();
        }

        faults.lock().unwrap().open.insert("index/".to_string(), 1);
        let listed = repo
            .list::<IndexId>()
            .expect("one drop is survivable")
            .count();

        for id in &held {
            assert!(
                cached(id).exists(),
                "a cached file the repository holds was deleted"
            );
        }
        assert!(!cached(&gone).exists(), "a file really gone stays cached");
        assert_eq!(listed, held.len());
    }

    /// An inner backend whose listing is what rustic's opendal lister gives
    /// after it drops errors: a short answer that looks complete.
    #[derive(Debug)]
    struct ShortLister;

    impl ReadBackend for ShortLister {
        fn location(&self) -> String {
            "short".to_string()
        }
        fn list_with_size(&self, _: FileType) -> RusticResult<Vec<(Id, u32)>> {
            Ok(Vec::new())
        }
        fn read_full(&self, _: FileType, _: &Id) -> RusticResult<Bytes> {
            Err(backend_error("unused".to_string()))
        }
        fn read_partial(
            &self,
            _: FileType,
            _: &Id,
            _: bool,
            _: u32,
            _: u32,
        ) -> RusticResult<Bytes> {
            Err(backend_error("unused".to_string()))
        }
        fn warmup_path(&self, _: FileType, _: &Id) -> String {
            String::new()
        }
    }

    impl WriteBackend for ShortLister {
        fn create(&self) -> RusticResult<()> {
            Ok(())
        }
        fn write_bytes(&self, _: FileType, _: &Id, _: bool, _: Bytes) -> RusticResult<()> {
            Ok(())
        }
        fn remove(&self, _: FileType, _: &Id, _: bool) -> RusticResult<()> {
            Ok(())
        }
    }

    fn opendal_config(scheme: &str, options: &[(&str, &str)]) -> crate::store::StoreConfig {
        crate::store::StoreConfig {
            repo_root: format!("opendal:{scheme}"),
            key_file: "unused".into(),
            options: options
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            connections: 1,
            cache_dir: None,
            no_cache: true,
        }
    }

    /// L1: no `opendal:` destination is listed by rustic's own lister, which
    /// answers with whatever it had collected when a listing failed.
    #[test]
    fn every_opendal_destination_is_listed_by_the_strict_lister() {
        let id = "4d".repeat(32);
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("index")).unwrap();
        std::fs::write(root.path().join("index").join(&id), b"x").unwrap();
        let fs = opendal_config("fs", &[("root", root.path().to_str().unwrap())]);
        let listed = AtomicPackBackend::wrap(Arc::new(ShortLister), &fs)
            .list_with_size(FileType::Index)
            .unwrap();
        assert_eq!(listed, vec![(id.parse::<Id>().unwrap(), 1)]);

        // An object store that cannot be reached is an error, not "empty".
        let s3 = opendal_config(
            "s3",
            &[
                ("bucket", "b"),
                ("endpoint", "http://127.0.0.1:1"),
                ("region", "auto"),
                ("access_key_id", "none"),
                ("secret_access_key", "none"),
                ("disable_config_load", "true"),
                ("retry", "false"),
            ],
        );
        let error = AtomicPackBackend::wrap(Arc::new(ShortLister), &s3)
            .list_with_size(FileType::Index)
            .expect_err("unreachable is not empty")
            .to_string();
        assert!(error.contains("what it holds is unknown"), "{error}");
        assert!(!error.contains("127.0.0.1"), "{error}");
    }

    /// L1: a worker that panics ends the listing with an error. The others are
    /// not left waiting for the directory it held, which would hang the command
    /// (and every hourly push after it).
    #[test]
    fn a_panicking_worker_is_an_error_not_a_hang() {
        let mut io = flaky_io(flaky::Faults::default(), 0);
        assert!(io.listing.workers > 1, "a second worker has to be waiting");
        io.factory = Arc::new(|| panic!("synthetic factory panic"));
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            send.send(io.list_files("data/").map_err(|e| format!("{e:#}")))
                .ok();
        });
        let error = receive
            .recv_timeout(Duration::from_secs(20))
            .expect("the listing neither returned nor failed: it hangs or panicked")
            .expect_err("a listing with a panicked worker is not complete");
        assert!(error.contains("panicked"), "{error}");
    }

    /// L1: a directory that never lists makes the whole listing an error, with
    /// a cause and without the host; a shorter list is never returned.
    #[test]
    fn a_directory_that_never_lists_is_an_error_not_a_shorter_list() {
        let mut faults = flaky::Faults::default();
        faults.open.insert("data/cc/".to_string(), usize::MAX);
        let error = flaky_io(faults, 1)
            .list_files("data/")
            .expect_err("a partial list must not be returned");
        let words = format!("{error:#}");
        assert!(words.contains("the connection was dropped"), "{words}");
        assert!(words.contains("2 attempts"), "{words}");
        assert!(!words.contains("secret-host"), "{words}");
    }
}
