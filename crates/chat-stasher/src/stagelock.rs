//! The two per-stage locks of ADR-067 D5.
//!
//! Both are files in the state directory keyed by
//! [`crate::stagepolicy::stage_id`], locked with `File::lock`, so the kernel
//! releases them when the holding process dies.
//!
//! * The **reclaim lock** is held for a whole reclaim, manual or automatic.
//! * The **stage lock** is held shared by every writer or publisher of the
//!   stage while it works (`run-once`, `collect`, `ingest`, `seal`, `push`,
//!   `dest-init`, the inbox pull), and exclusive by a reclaim for its delete
//!   phase only.
//!
//! A process that holds the shared stage lock must drop it before asking for
//! the exclusive one: the two handles conflict even inside one process.
//!
//! This is not [`crate::inbox::lock_stage`], which serialises shard writers
//! inside a stage.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a reclaim waits for the writers and publishers to let go.
pub const EXCLUSIVE_WAIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(200);

/// Bounds of a wait, injectable by tests.
#[derive(Debug, Clone, Copy)]
pub struct LockTiming {
    pub wait: Duration,
    pub poll: Duration,
}

impl Default for LockTiming {
    fn default() -> Self {
        LockTiming {
            wait: EXCLUSIVE_WAIT,
            poll: POLL,
        }
    }
}

/// Held until dropped: closing the handle releases the lock.
#[derive(Debug)]
pub struct ReclaimLock {
    _file: File,
}

#[derive(Debug)]
pub struct SharedStageLock {
    _file: File,
}

#[derive(Debug)]
pub struct ExclusiveStageLock {
    _file: File,
}

fn open(state_dir: &Path, name: &str) -> io::Result<File> {
    fs::create_dir_all(state_dir)?;
    fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(state_dir.join(name))
}

fn stage_file(state_dir: &Path, stage_id: &str) -> io::Result<File> {
    open(state_dir, &format!("stage-{stage_id}.lock"))
}

/// Take the reclaim lock without waiting. `Ok(None)`: another reclaim holds it.
pub fn try_reclaim_lock(state_dir: &Path, stage_id: &str) -> io::Result<Option<ReclaimLock>> {
    let file = open(state_dir, &format!("reclaim-{stage_id}.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(ReclaimLock { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Take the stage lock shared, waiting out a delete phase.
pub fn lock_stage_shared(state_dir: &Path, stage_id: &str) -> io::Result<SharedStageLock> {
    let file = stage_file(state_dir, stage_id)?;
    file.lock_shared()?;
    Ok(SharedStageLock { _file: file })
}

/// Take the stage lock exclusively. `Ok(None)`: still in use after
/// [`EXCLUSIVE_WAIT`]; delete nothing and record `deferred`.
pub fn lock_stage_exclusive(
    state_dir: &Path,
    stage_id: &str,
) -> io::Result<Option<ExclusiveStageLock>> {
    lock_stage_exclusive_with(state_dir, stage_id, LockTiming::default())
}

pub fn lock_stage_exclusive_with(
    state_dir: &Path,
    stage_id: &str,
    timing: LockTiming,
) -> io::Result<Option<ExclusiveStageLock>> {
    let file = stage_file(state_dir, stage_id)?;
    let deadline = Instant::now() + timing.wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(ExclusiveStageLock { _file: file })),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(timing.poll);
            }
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    const SHORT: LockTiming = LockTiming {
        wait: Duration::from_millis(60),
        poll: Duration::from_millis(10),
    };
    const CHILD_ENV: &str = "CHAT_STASHER_TEST_LOCK_HOLDER";

    fn exclusive(state: &Path, id: &str) -> Option<ExclusiveStageLock> {
        lock_stage_exclusive_with(state, id, SHORT).unwrap()
    }

    #[test]
    fn shared_holders_coexist_and_keep_the_exclusive_out() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let first = lock_stage_shared(state, "a").unwrap();
        let second = lock_stage_shared(state, "a").unwrap();
        assert!(exclusive(state, "a").is_none());
        assert!(exclusive(state, "b").is_some(), "another stage is free");
        drop(first);
        assert!(exclusive(state, "a").is_none());
        drop(second);
        assert!(exclusive(state, "a").is_some());
    }

    #[test]
    fn one_reclaim_at_a_time_per_stage() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let held = try_reclaim_lock(state, "a").unwrap();
        assert!(held.is_some());
        assert!(try_reclaim_lock(state, "a").unwrap().is_none());
        assert!(try_reclaim_lock(state, "b").unwrap().is_some());
        // The reclaim lock does not take the stage lock.
        assert!(exclusive(state, "a").is_some());
        drop(held);
        assert!(try_reclaim_lock(state, "a").unwrap().is_some());
    }

    /// Run only as the child of the test below.
    #[test]
    fn lock_holder_child() {
        let Some(state) = std::env::var_os(CHILD_ENV) else {
            return;
        };
        let state = Path::new(&state);
        let _reclaim = try_reclaim_lock(state, "a").unwrap().unwrap();
        let _stage = lock_stage_shared(state, "a").unwrap();
        println!("LOCKED");
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn a_killed_process_releases_its_locks() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "stagelock::tests::lock_holder_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, state)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let locked = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .any(|line| line.unwrap().contains("LOCKED"));
        let held_reclaim = try_reclaim_lock(state, "a").unwrap().is_none();
        let held_stage = exclusive(state, "a").is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(locked && held_reclaim && held_stage);
        assert!(try_reclaim_lock(state, "a").unwrap().is_some());
        assert!(exclusive(state, "a").is_some());
    }
}
