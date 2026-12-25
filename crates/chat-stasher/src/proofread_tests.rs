//! The proof's read against the whole-archive read it replaces, over local
//! repositories with synthetic lines; a wrapper on the backend adds a
//! round trip per request and counts them.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use rustic_core::repofile::MasterKey;
use rustic_core::{FileType, Id, ReadBackend, RepositoryBackends, RusticResult, WriteBackend};

use super::*;
use crate::store::{self, BackupStore, StageWriter, StoreConfig};

/// A slow link: every request waits, and the reads of packs are counted.
#[derive(Debug, Default)]
pub(crate) struct Link {
    delay: Duration,
    pack_reads: AtomicUsize,
    in_flight: AtomicUsize,
    most_in_flight: AtomicUsize,
}

impl Link {
    fn request<T>(&self, kind: FileType, f: impl FnOnce() -> T) -> T {
        // Only packs are what the proof reads. Snapshots and the index are read
        // while opening, on the thread pool the whole process shares, and
        // another test may have sized that one.
        let pack = kind == FileType::Pack;
        if pack {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_in_flight.fetch_max(now, Ordering::SeqCst);
            self.pack_reads.fetch_add(1, Ordering::SeqCst);
        }
        std::thread::sleep(self.delay);
        let out = f();
        if pack {
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
        }
        out
    }
}

thread_local! {
    static LINK: RefCell<Option<Arc<Link>>> = const { RefCell::new(None) };
}

/// The seam [`BackupStore::backends`] asks in a test build.
pub(crate) fn slow(backends: RepositoryBackends) -> RepositoryBackends {
    match LINK.with(|link| link.borrow().clone()) {
        Some(link) => RepositoryBackends::new(
            Arc::new(Slow {
                inner: backends.repository(),
                link,
            }),
            backends.repo_hot(),
        ),
        None => backends,
    }
}

#[derive(Debug)]
struct Slow {
    inner: Arc<dyn WriteBackend>,
    link: Arc<Link>,
}

impl ReadBackend for Slow {
    fn location(&self) -> String {
        self.inner.location()
    }
    fn list_with_size(&self, kind: FileType) -> RusticResult<Vec<(Id, u32)>> {
        self.inner.list_with_size(kind)
    }
    fn read_full(&self, kind: FileType, id: &Id) -> RusticResult<Bytes> {
        self.link.request(kind, || self.inner.read_full(kind, id))
    }
    fn read_partial(
        &self,
        kind: FileType,
        id: &Id,
        cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<Bytes> {
        self.link.request(kind, || {
            self.inner.read_partial(kind, id, cacheable, offset, length)
        })
    }
    fn warmup_path(&self, kind: FileType, id: &Id) -> String {
        self.inner.warmup_path(kind, id)
    }
}

impl WriteBackend for Slow {
    fn create(&self) -> RusticResult<()> {
        self.inner.create()
    }
    fn write_bytes(
        &self,
        kind: FileType,
        id: &Id,
        cacheable: bool,
        buf: Bytes,
    ) -> RusticResult<()> {
        self.inner.write_bytes(kind, id, cacheable, buf)
    }
    fn remove(&self, kind: FileType, id: &Id, cacheable: bool) -> RusticResult<()> {
        self.inner.remove(kind, id, cacheable)
    }
}

fn cfg(dir: &Path, connections: usize) -> StoreConfig {
    StoreConfig {
        repo_root: dir.join("repo").to_string_lossy().into_owned(),
        key_file: dir.join("repo.key"),
        connections,
        options: BTreeMap::new(),
        cache_dir: None,
        no_cache: true,
    }
}

fn seal(stage: &Path, machine: &str, session: &str, text: &str) {
    store::write_sealed_shard(
        StageWriter::Collect,
        stage,
        machine,
        session,
        &[format!("{{\"line\":\"{text}\"}}")],
    )
    .unwrap();
}

fn push(cfg: &StoreConfig, stage: &Path, host: &str) {
    let mk = match store::load_key_file(cfg) {
        Ok(mk) => mk,
        Err(_) => {
            let mk = MasterKey::new();
            store::persist_key_file(cfg, &mk).unwrap();
            mk
        }
    };
    BackupStore::new(cfg.clone(), host.to_string())
        .push(stage, &mk)
        .unwrap();
}

/// Two machines. `a` has sessions of one to four shards (one of them large
/// enough for several blobs); `b` has sessions nobody will want.
fn fixture(dir: &Path) -> StoreConfig {
    let cfg = cfg(dir, 4);
    let (a, b) = (dir.join("stage-a"), dir.join("stage-b"));
    for n in 0..12 {
        for shard in 0..=(n % 4) {
            seal(&a, "a", &format!("s{n:02}"), &format!("a-{n}-{shard}"));
        }
    }
    let big: String = (0..300_000u32)
        .map(|i| format!("{:08x}", i.wrapping_mul(2_654_435_761)))
        .collect();
    seal(&a, "a", "s-big", &big);
    seal(&a, "a", "s-big", "after the big one");
    for n in 0..40 {
        seal(&b, "b", &format!("other{n:02}"), &format!("b-{n}"));
    }
    push(&cfg, &a, "a");
    push(&cfg, &b, "b");
    cfg
}

fn wanted_of_a() -> BTreeSet<(String, String)> {
    let mut wanted: BTreeSet<(String, String)> = (0..12)
        .map(|n| ("a".to_string(), format!("s{n:02}")))
        .collect();
    wanted.insert(("a".to_string(), "s-big".to_string()));
    wanted
}

fn key(cfg: &StoreConfig) -> MasterKey {
    store::load_key_file(cfg).unwrap()
}

fn read(cfg: &StoreConfig, wanted: &BTreeSet<(String, String)>) -> WantedRead {
    BackupStore::for_metadata_query(cfg.clone())
        .read_latest_wanted(&key(cfg), wanted, "test")
        .unwrap()
}

/// The same triple, sequences and snapshot as the whole-archive read gives.
#[test]
fn the_wanted_read_agrees_with_the_whole_archive_read() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = fixture(dir.path());
    let whole = BackupStore::for_metadata_query(cfg.clone())
        .read_latest_per_machine(&key(&cfg))
        .unwrap();
    assert!(whole.complete());
    let mut wanted = wanted_of_a();
    wanted.insert(("b".to_string(), "other07".to_string()));
    let expected: Vec<HeldSession> = {
        let mut rows: Vec<HeldSession> = whole
            .machines
            .iter()
            .flat_map(|merge| merge.sessions.iter().map(move |s| (merge, s)))
            .filter(|(_, s)| wanted.contains(&(s.machine.clone(), s.session_id.clone())))
            .map(|(merge, s)| HeldSession {
                machine: s.machine.clone(),
                session_id: s.session_id.clone(),
                shard_count: s.shard_count,
                concat_bytes: s.concat_bytes,
                sha256: s.sha256.clone(),
                shard_sequences: s.shard_sequences.clone(),
                snapshot_id: merge.snapshot_id.clone(),
            })
            .collect();
        rows.sort_by(|x, y| (&x.machine, &x.session_id).cmp(&(&y.machine, &y.session_id)));
        rows
    };
    wanted.insert(("a".to_string(), "never-pushed".to_string()));
    wanted.insert(("gone".to_string(), "no-such-machine".to_string()));
    let got = read(&cfg, &wanted);
    assert_eq!(got.warnings, Vec::<String>::new());
    assert_eq!(expected.len(), 14);
    assert_eq!(got.sessions, expected);
}

/// A tree or a blob of a session nobody asked about is not this proof's
/// business; one of a wanted session is.
#[test]
fn only_damage_to_a_wanted_session_stops_the_read() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path(), 2);
    let (a, b) = (dir.path().join("stage-a"), dir.path().join("stage-b"));
    seal(&a, "a", "s1", "wanted");
    push(&cfg, &a, "a");
    let packs = || -> BTreeSet<std::path::PathBuf> {
        let mut found = BTreeSet::new();
        for entry in fs::read_dir(dir.path().join("repo/data")).unwrap() {
            for pack in fs::read_dir(entry.unwrap().path()).unwrap() {
                found.insert(pack.unwrap().path());
            }
        }
        found
    };
    let of_a = packs();
    seal(&b, "b", "other", "not wanted");
    push(&cfg, &b, "b");
    let wanted: BTreeSet<_> = [("a".to_string(), "s1".to_string())].into();
    let damage = |pack: &Path| {
        let mut bytes = fs::read(pack).unwrap();
        for byte in bytes.iter_mut().take(64) {
            *byte ^= 0xff;
        }
        let mut permissions = fs::metadata(pack).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(pack, permissions).unwrap();
        fs::write(pack, bytes).unwrap();
    };
    for pack in packs().difference(&of_a) {
        damage(pack);
    }
    let got = read(&cfg, &wanted);
    assert_eq!((got.warnings.len(), got.sessions.len()), (0, 1), "{got:?}");
    for pack in &of_a {
        damage(pack);
    }
    let got = read(&cfg, &wanted);
    assert!(!got.warnings.is_empty(), "{got:?}");
    assert!(got.sessions.is_empty());
}

#[test]
fn requests_stay_within_the_connections_and_only_the_wanted_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = fixture(dir.path());
    let wanted: BTreeSet<_> = [("a".to_string(), "s00".to_string())].into();
    let count = |connections: usize, wanted: &BTreeSet<(String, String)>| {
        let link = Arc::new(Link {
            delay: Duration::from_millis(3),
            ..Link::default()
        });
        LINK.with(|slot| *slot.borrow_mut() = Some(link.clone()));
        let cfg = StoreConfig {
            connections,
            ..cfg.clone()
        };
        let got = read(&cfg, wanted);
        LINK.with(|slot| *slot.borrow_mut() = None);
        assert_eq!(got.warnings, Vec::<String>::new());
        (
            link.pack_reads.load(Ordering::SeqCst),
            link.most_in_flight.load(Ordering::SeqCst),
        )
    };
    let (one, _) = count(2, &wanted);
    let (all, most) = count(2, &wanted_of_a());
    // The stage path is walked a directory at a time, then three more. Windows
    // takes more reads for the same answer (39 on CI), so there only the
    // comparison below holds.
    #[cfg(unix)]
    assert!(one < 24, "one session costs a handful of reads, not {one}");
    assert!(all > one, "{one} read(s) for one session, {all} for all");
    assert_eq!(most, 2, "never more than the connections");
    assert_eq!(count(1, &wanted_of_a()).1, 1);
}

#[test]
fn a_long_read_says_how_far_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = fixture(dir.path());
    let link = Arc::new(Link {
        delay: Duration::from_millis(5),
        ..Link::default()
    });
    LINK.with(|slot| *slot.borrow_mut() = Some(link));
    let lines = RefCell::new(Vec::new());
    let (got, _) = BackupStore::for_metadata_query(cfg.clone())
        .read_latest_wanted_attempt(
            &key(&cfg),
            &wanted_of_a(),
            "dest",
            Duration::from_millis(10),
            &|line| lines.borrow_mut().push(line),
        )
        .unwrap();
    LINK.with(|slot| *slot.borrow_mut() = None);
    assert_eq!(got.sessions.len(), 13);
    let lines = lines.into_inner();
    assert!(!lines.is_empty());
    assert!(
        lines[0].starts_with("[reclaim-proof] dest: ")
            && lines[0].contains(" session(s), ")
            && lines[0].contains(" bytes read, "),
        "{lines:?}"
    );
}

/// Measurement, not a gate: 60 ms a request, as to a distant SFTP box.
#[test]
#[ignore = "measurement"]
fn measure_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path(), 4);
    let (a, b) = (dir.path().join("stage-a"), dir.path().join("stage-b"));
    let mut wanted = BTreeSet::new();
    for n in 0..100 {
        seal(&a, "a", &format!("s{n:03}"), &format!("a-{n}"));
        wanted.insert(("a".to_string(), format!("s{n:03}")));
    }
    for n in 0..300 {
        seal(&b, "b", &format!("o{n:03}"), &format!("b-{n}"));
    }
    push(&cfg, &a, "a");
    push(&cfg, &b, "b");
    let run = |name: &str, f: &dyn Fn()| {
        let link = Arc::new(Link {
            delay: Duration::from_millis(60),
            ..Link::default()
        });
        LINK.with(|slot| *slot.borrow_mut() = Some(link.clone()));
        let started = Instant::now();
        f();
        println!(
            "{name}: {} pack reads, {:.1} s",
            link.pack_reads.load(Ordering::SeqCst),
            started.elapsed().as_secs_f64()
        );
        LINK.with(|slot| *slot.borrow_mut() = None);
    };
    run("whole-archive read", &|| {
        BackupStore::for_metadata_query(cfg.clone())
            .read_latest_per_machine(&key(&cfg))
            .unwrap();
    });
    for connections in [1, 2, 4] {
        let cfg = StoreConfig {
            connections,
            ..cfg.clone()
        };
        run(
            &format!("wanted read, {connections} connection(s)"),
            &|| {
                assert_eq!(read(&cfg, &wanted).sessions.len(), 100);
            },
        );
    }
}
