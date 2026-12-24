//! The read behind the reclaim proof (ADR-060, ADR-067 D3): what one
//! destination holds of the sessions a stage is about to delete, from the
//! newest snapshot of each host.
//!
//! It costs the wanted sessions, not the archive: only the hosts and session
//! directories named are walked, only their shards are dumped, and the digest
//! is folded blob by blob, so no session is held whole. Sessions are read by as
//! many workers as the destination has connections, each with one request in
//! flight.
//!
//! What cannot be read is never "not held": it is a warning, and a read with a
//! warning proves nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use rustic_core::repofile::{MasterKey, Node, NodeType, SnapshotFile};
use rustic_core::{BlobType, IndexedFullStatus, LsOptions, Repository};
use sha2::{Digest, Sha256};

use crate::readback::{
    bucket_shard_path, index_race_in, newest_snapshot_per_host, reread_once_on_index_race,
    store_seq_of,
};
use crate::store::BackupStore;

/// How often a long read says how far it is.
const PROGRESS_EVERY: Duration = Duration::from_secs(60);

/// What a destination holds of one wanted session: the triple and the shard
/// sequence numbers the proof compares, and the snapshot they were read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldSession {
    pub machine: String,
    pub session_id: String,
    pub shard_count: usize,
    pub concat_bytes: u64,
    pub sha256: String,
    pub shard_sequences: Vec<Option<u64>>,
    pub snapshot_id: String,
}

#[derive(Debug, Default)]
pub struct WantedRead {
    /// Every wanted session found, in (machine, session) order.
    pub sessions: Vec<HeldSession>,
    /// What could not be read. Non-empty: the read did not finish.
    pub warnings: Vec<String>,
}

/// Where one session's shards are in a snapshot.
enum Source {
    /// Its directory, still to be listed, and the path it was found at.
    Dir(PathBuf, Node),
    /// A shard file a full listing already found, with its name.
    File(String, Node),
}

struct Job {
    machine: String,
    session_id: String,
    snapshot_id: String,
    sources: Vec<Source>,
}

impl BackupStore {
    /// Read the wanted `(machine, session)` pairs from the newest snapshot of
    /// the host of that name. Nothing of any other host or session is read, so
    /// nothing wrong there counts.
    ///
    /// # Errors
    ///
    /// The repository could not be opened or its snapshots listed.
    pub fn read_latest_wanted(
        &self,
        mk: &MasterKey,
        wanted: &BTreeSet<(String, String)>,
        label: &str,
    ) -> anyhow::Result<WantedRead> {
        reread_once_on_index_race(|| {
            self.read_latest_wanted_attempt(mk, wanted, label, PROGRESS_EVERY, &|line| {
                eprintln!("{line}")
            })
        })
    }

    pub(crate) fn read_latest_wanted_attempt(
        &self,
        mk: &MasterKey,
        wanted: &BTreeSet<(String, String)>,
        label: &str,
        every: Duration,
        say: &dyn Fn(String),
    ) -> anyhow::Result<(WantedRead, bool)> {
        let backends = self.backends()?;
        let workers = self.cfg.connections.max(1);
        self.read_lazily(
            &backends,
            mk,
            "open repository for the reclaim proof",
            |repo, miss| {
                self.require_sound_packs(repo)?;
                let snaps = repo
                    .get_all_snapshots()
                    .context("list snapshots")
                    .map_err(|error| crate::orphans::explain_short_files(&backends, error))?;
                let mut newest = newest_snapshot_per_host(snaps);
                newest.sort_by(|a, b| a.hostname.cmp(&b.hostname));

                let started = Instant::now();
                let progress = Progress {
                    bytes: AtomicU64::new(0),
                    done: AtomicUsize::new(0),
                };
                let mut out = WantedRead::default();
                let mut raced = false;
                let mut jobs: Vec<Job> = Vec::new();
                // A partition is pushed by the host of its name and no other
                // (`push` refuses a stage holding a second one).
                for snap in &newest {
                    let sessions: BTreeSet<&str> = wanted
                        .iter()
                        .filter(|(machine, _)| machine == &snap.hostname)
                        .map(|(_, session)| session.as_str())
                        .collect();
                    if sessions.is_empty() {
                        continue;
                    }
                    match locate(repo, snap, &snap.hostname, &sessions) {
                        Ok(found) => jobs.extend(found),
                        Err(e) => {
                            raced |= index_race_in(&e);
                            out.warnings.push(format!(
                                "host `{}` snapshot {}: cannot read the tree: {e:#}",
                                snap.hostname,
                                snap.id.to_hex().as_str()
                            ));
                        }
                    }
                }
                if out.warnings.is_empty() {
                    let total = jobs.len();
                    let read = read_jobs(repo, &jobs, workers, &progress, every, &mut || {
                        say(format!(
                            "[reclaim-proof] {label}: {}/{total} session(s), {} bytes read, {} s",
                            progress.done.load(Ordering::Relaxed),
                            progress.bytes.load(Ordering::Relaxed),
                            started.elapsed().as_secs()
                        ));
                    });
                    for (job, result) in read {
                        match result {
                            Ok(Some(held)) => out.sessions.push(held),
                            Ok(None) => {}
                            Err(e) => {
                                raced |= index_race_in(&e);
                                out.warnings.push(format!(
                                    "session `{}` of `{}` in snapshot {}: cannot read: {e:#}",
                                    jobs[job].session_id, jobs[job].machine, jobs[job].snapshot_id
                                ));
                            }
                        }
                    }
                }
                out.sessions
                    .sort_by(|a, b| (&a.machine, &a.session_id).cmp(&(&b.machine, &b.session_id)));
                if raced {
                    miss.note();
                }
                Ok((out, raced))
            },
        )
    }
}

/// The wanted sessions of one partition that one snapshot holds. Only
/// the writer's layout is walked directory by directory; any other is listed in
/// full.
fn locate(
    repo: &Repository<IndexedFullStatus>,
    snap: &SnapshotFile,
    machine: &str,
    wanted: &BTreeSet<&str>,
) -> anyhow::Result<Vec<Job>> {
    let root = repo
        .node_from_snapshot_and_path(snap, "")
        .context("read tree root")?;
    let snapshot_id = snap.id.to_hex().as_str().to_string();
    let mut jobs: BTreeMap<String, Vec<Source>> = BTreeMap::new();
    match crate::store::wanted_session_dirs(repo, snap, &root, machine, wanted)? {
        Some(dirs) => {
            for (session, path, node) in dirs {
                jobs.entry(session)
                    .or_default()
                    .push(Source::Dir(path, node));
            }
        }
        None => {
            for item in repo
                .ls(&root, &LsOptions::default())
                .context("ls snapshot root")?
            {
                let (path, node) = item.context("collect snapshot entries")?;
                if node.node_type != NodeType::File {
                    continue;
                }
                let Some((partition, session, shard)) = bucket_shard_path(&path) else {
                    continue;
                };
                if partition == machine && wanted.contains(session.as_str()) {
                    jobs.entry(session)
                        .or_default()
                        .push(Source::File(shard, node));
                }
            }
        }
    }
    Ok(jobs
        .into_iter()
        .map(|(session_id, sources)| Job {
            machine: machine.to_string(),
            session_id,
            snapshot_id: snapshot_id.clone(),
            sources,
        })
        .collect())
}

struct Progress {
    bytes: AtomicU64,
    done: AtomicUsize,
}

type JobResult = (usize, anyhow::Result<Option<HeldSession>>);

/// Read every job with `workers` threads, calling `tick` every `every` while
/// they work. The first failure stops the rest: the read proves nothing then.
fn read_jobs(
    repo: &Repository<IndexedFullStatus>,
    jobs: &[Job],
    workers: usize,
    progress: &Progress,
    every: Duration,
    tick: &mut dyn FnMut(),
) -> Vec<JobResult> {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let (send, receive) = mpsc::channel::<JobResult>();
    let mut out = Vec::with_capacity(jobs.len());
    std::thread::scope(|scope| {
        for _ in 0..workers.min(jobs.len()) {
            let send = send.clone();
            let (next, stop) = (&next, &stop);
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(index) else { break };
                    let result = read_session(repo, job, progress, stop);
                    if result.is_err() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if send.send((index, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(send);
        let mut due = Instant::now() + every;
        loop {
            match receive.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(result) => out.push(result),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if Instant::now() >= due {
                tick();
                due = Instant::now() + every;
            }
        }
    });
    out
}

/// One session's shards in global sequence order, folded into one digest a blob
/// at a time. `None`: the directory holds no shard.
fn read_session(
    repo: &Repository<IndexedFullStatus>,
    job: &Job,
    progress: &Progress,
    stop: &AtomicBool,
) -> anyhow::Result<Option<HeldSession>> {
    let mut shards: Vec<(String, Node)> = Vec::new();
    for source in &job.sources {
        match source {
            Source::File(name, node) => shards.push((name.clone(), node.clone())),
            Source::Dir(base, dir) => {
                for item in repo.ls(dir, &LsOptions::default()).context("tree walk")? {
                    let (path, node) = item.context("tree walk")?;
                    if node.node_type != NodeType::File {
                        continue;
                    }
                    if let Some((_, _, shard)) = bucket_shard_path(&base.join(path)) {
                        shards.push((shard, node));
                    }
                }
            }
        }
    }
    if shards.is_empty() {
        progress.done.fetch_add(1, Ordering::Relaxed);
        return Ok(None);
    }
    // The six-digit sequence is global across buckets.
    shards.sort_by_key(|(name, _)| store_seq_of(name));
    let mut digest = Sha256::new();
    let mut concat_bytes = 0_u64;
    for (name, node) in &shards {
        for id in node.content.iter().flatten() {
            // Another session failed: this one proves nothing any more.
            if stop.load(Ordering::Relaxed) {
                anyhow::bail!("stopped after another session could not be read");
            }
            let blob = repo
                .get_blob_cached(&rustic_core::BlobId::from(**id), BlobType::Data)
                .with_context(|| format!("dump shard {name}"))?;
            digest.update(&blob);
            concat_bytes += blob.len() as u64;
            progress
                .bytes
                .fetch_add(blob.len() as u64, Ordering::Relaxed);
        }
    }
    progress.done.fetch_add(1, Ordering::Relaxed);
    Ok(Some(HeldSession {
        machine: job.machine.clone(),
        session_id: job.session_id.clone(),
        shard_count: shards.len(),
        concat_bytes,
        sha256: digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        shard_sequences: shards
            .iter()
            .map(|(name, _)| crate::store::parse_shard_seq(name))
            .collect(),
        snapshot_id: job.snapshot_id.clone(),
    }))
}

#[cfg(test)]
#[path = "proofread_tests.rs"]
pub(crate) mod tests;
