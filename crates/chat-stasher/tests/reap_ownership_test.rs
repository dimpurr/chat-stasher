//! A finishing process closes only the ssh masters it opened (reap.rs).
//!
//! Each "process" here is this test binary re-executed, opening its master
//! through the real opendal SFTP backend, so the control directory is the one
//! the real `openssh` crate picks. Only `ssh` is a fake on `PATH`: its
//! "master" is a sleeping process wearing an ssh command line, and `-O exit`
//! kills it. No socket, no network.
#![cfg(unix)]

use chat_stasher::reap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const HOST: &str = "reap-ownership.invalid";

const FAKE_SSH: &str = r#"#!/bin/sh
sock= ; ctl= ; master= ; prev= ; last=
for a in "$@"; do
  case "$prev" in -S) sock=$a ;; -O) ctl=$a ;; esac
  [ "$a" = -M ] && master=1
  prev=$a ; last=$a
done
if [ -n "$ctl" ]; then
  if [ -f "$sock.pid" ]; then kill "$(cat "$sock.pid")" 2>/dev/null; rm -f "$sock.pid" "$sock"; exit 0; fi
  echo "Control socket connect($sock): No such file or directory" >&2; exit 255
fi
if [ -n "$master" ]; then
  [ "$last" = -- ] && exit 255
  perl -e 'exec { "/bin/bash" } "ssh", "-c", "sleep 60; :", "x", @ARGV' -- "$@" </dev/null >/dev/null 2>&1 &
  # A real master is visible in `ps` by the time ssh returns; wait for that.
  until ps -o command= -p $! | grep -q '^ssh '; do sleep 0.02; done
  : > "$sock"
  echo $! > "$sock.pid"
  echo $! > "$CS_REAP_DIR/$CS_REAP_ROLE.tmp"
  mv "$CS_REAP_DIR/$CS_REAP_ROLE.tmp" "$CS_REAP_DIR/$CS_REAP_ROLE.master"
  exit 0
fi
exec sleep 20 2>/dev/null
"#;

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for {path:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The body of one "process"; a no-op in an ordinary test run.
#[test]
fn helper_process() {
    let Ok(role) = std::env::var("CS_REAP_ROLE") else {
        return;
    };
    let dir = PathBuf::from(std::env::var_os("CS_REAP_DIR").expect("CS_REAP_DIR"));
    let ownership = reap::claim_ssh_ownership();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let opened = dir.join(format!("{role}.master"));
    runtime.block_on(async {
        let operator =
            opendal::Operator::via_iter("sftp", [("endpoint".to_string(), HOST.to_string())])
                .expect("sftp operator");
        tokio::spawn(async move {
            let _never_answers = operator.stat("x").await;
        });
        while !opened.exists() {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    // The runtime is no longer driven, so the session stays as it is now.
    std::fs::write(dir.join(format!("{role}.ready")), b"").expect("ready");

    wait_for(&dir.join(format!("{role}.go")));
    if std::env::var_os("CS_REAP_KEEP").is_some() {
        // What `--keep-ssh-masters` does.
        reap::keep_masters().expect("keep");
    } else {
        reap::reap_masters_for_host(HOST).expect("reap");
    }
    // As `run` does on its way out; `exit` then skips the sessions' teardown.
    drop(ownership);
    std::process::exit(0);
}

/// One sandbox at a time: `ps` is machine-wide, so two tests would see each
/// other's fake masters.
static MACHINE: Mutex<()> = Mutex::new(());

struct Sandbox {
    dir: tempfile::TempDir,
    children: Vec<Child>,
    _alone: MutexGuard<'static, ()>,
}

impl Sandbox {
    fn new() -> Self {
        let alone = MACHINE.lock().unwrap_or_else(PoisonError::into_inner);
        // Short on purpose: a real control socket path has a length limit.
        let dir = tempfile::Builder::new()
            .prefix("csr")
            .tempdir_in("/tmp")
            .expect("sandbox");
        for sub in ["bin", "home", "state"] {
            std::fs::create_dir(dir.path().join(sub)).expect("sandbox dir");
        }
        let ssh = dir.path().join("bin/ssh");
        std::fs::write(&ssh, FAKE_SSH).expect("fake ssh");
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        Self {
            dir,
            children: Vec::new(),
            _alone: alone,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Start a process and return once its master is open.
    fn start(&mut self, role: &str) -> usize {
        let path = format!(
            "{}:{}",
            self.path("bin").display(),
            std::env::var("PATH").expect("PATH")
        );
        let log = std::fs::File::create(self.path(&format!("{role}.log"))).expect("log");
        let child = Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", "helper_process", "--nocapture"])
            .env("CS_REAP_ROLE", role)
            .env("CS_REAP_DIR", self.dir.path())
            .env("PATH", path)
            .env("HOME", self.path("home"))
            .env("XDG_STATE_HOME", self.path("state"))
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log"))
            .stderr(log)
            .spawn()
            .expect("start helper");
        self.children.push(child);
        wait_for(&self.path(&format!("{role}.ready")));
        self.children.len() - 1
    }

    /// Let a process reap and exit.
    fn finish(&mut self, role: &str, child: usize) {
        std::fs::write(self.path(&format!("{role}.go")), b"").expect("go");
        let status = self.children[child].wait().expect("wait");
        assert!(status.success(), "helper {role} failed: {status}");
    }

    fn master(&self, role: &str) -> i32 {
        std::fs::read_to_string(self.path(&format!("{role}.master")))
            .expect("master pid")
            .trim()
            .parse()
            .expect("pid")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _gone = child.kill();
            let _reaped = child.wait();
        }
        if std::thread::panicking() {
            for entry in std::fs::read_dir(self.dir.path()).into_iter().flatten() {
                let path = entry.expect("entry").path();
                if path.extension().is_some_and(|e| e == "log") {
                    eprintln!(
                        "--- {path:?}\n{}",
                        std::fs::read_to_string(&path).unwrap_or_default()
                    );
                }
            }
        }
        // Only pids this sandbox's fake ssh recorded.
        for entry in std::fs::read_dir(self.dir.path()).into_iter().flatten() {
            let path = entry.expect("entry").path();
            if path.extension().is_some_and(|e| e == "master") {
                if let Ok(pid) = std::fs::read_to_string(&path)
                    .unwrap_or_default()
                    .trim()
                    .parse::<i32>()
                {
                    if alive(pid) {
                        unsafe { libc::kill(pid, libc::SIGKILL) };
                    }
                }
            }
        }
    }
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Give a killed (orphaned) process the moment it needs to disappear.
fn gone(pid: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

#[test]
fn finishing_process_leaves_a_later_siblings_master_open() {
    let mut sandbox = Sandbox::new();
    let first = sandbox.start("first");
    let second = sandbox.start("second");
    let (mine, theirs) = (sandbox.master("first"), sandbox.master("second"));

    sandbox.finish("first", first);

    assert!(gone(mine), "the finishing process left its own master open");
    assert!(alive(theirs), "the sibling's master was closed");
    sandbox.finish("second", second);
    assert!(gone(theirs));
    assert_eq!(
        std::fs::read_dir(sandbox.path("state"))
            .expect("state")
            .count(),
        0,
        "a control directory outlived its process and its master"
    );
}

/// A directory left by a process that ended long ago is removed, unless a
/// master's socket is still in it.
#[test]
fn old_empty_directories_of_ended_processes_are_swept() {
    let mut sandbox = Sandbox::new();
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(7200);
    for name in ["cs-empty", "cs-held"] {
        let dir = sandbox.path("state").join(name);
        std::fs::create_dir(&dir).expect("leftover");
        std::fs::File::create(dir.join("chat-stasher-owner.lock"))
            .expect("lock")
            .set_modified(long_ago)
            .expect("age");
    }
    let held = sandbox.path("state/cs-held/.ssh-connectionX");
    std::fs::create_dir(&held).expect("connection");
    std::fs::write(held.join("master"), b"").expect("socket");

    let run = sandbox.start("run");
    sandbox.finish("run", run);

    assert!(!sandbox.path("state/cs-empty").exists());
    assert!(sandbox.path("state/cs-held").exists());
}

#[test]
fn dead_owners_master_is_closed_and_a_live_owners_is_not() {
    let mut sandbox = Sandbox::new();
    let dead = sandbox.start("dead");
    let live = sandbox.start("live");
    let last = sandbox.start("last");
    let (orphan, kept) = (sandbox.master("dead"), sandbox.master("live"));
    sandbox.children[dead].kill().expect("kill helper");
    sandbox.children[dead].wait().expect("wait");

    sandbox.finish("last", last);

    assert!(gone(orphan), "a dead process's master stayed open");
    assert!(alive(kept), "a live process's master was closed");
    sandbox.finish("live", live);
}

#[test]
fn a_master_with_no_provable_owner_is_left_open() {
    let mut sandbox = Sandbox::new();
    // The layout of an older build: straight under the state directory.
    let old = sandbox.path("state/.ssh-connectionOLD000");
    std::fs::create_dir(&old).expect("old layout");
    let status = Command::new(sandbox.path("bin/ssh"))
        .args([
            "-S",
            old.join("master").to_str().expect("utf-8"),
            "-M",
            HOST,
        ])
        .env("CS_REAP_DIR", sandbox.dir.path())
        .env("CS_REAP_ROLE", "old")
        .status()
        .expect("fake master");
    assert!(status.success());
    let unknown = sandbox.master("old");

    let run = sandbox.start("run");
    sandbox.finish("run", run);

    assert!(
        alive(unknown),
        "a master nobody can be shown to own was closed"
    );
}

#[test]
fn a_master_kept_on_request_is_not_collected_by_a_later_run() {
    let mut sandbox = Sandbox::new();
    std::env::set_var("CS_REAP_KEEP", "1");
    let keeper = sandbox.start("keeper");
    std::env::remove_var("CS_REAP_KEEP");
    sandbox.finish("keeper", keeper);
    let kept = sandbox.master("keeper");

    let run = sandbox.start("run");
    sandbox.finish("run", run);

    assert!(alive(kept), "--keep-ssh-masters was undone by the next run");
}
