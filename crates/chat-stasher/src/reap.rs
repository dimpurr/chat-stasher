//! Connection reaping for remote SSH backends.
//!
//! Every opendal SFTP operation opens a *new* ssh ControlPersist master
//! (`-o ControlPersist=yes` is passed explicitly, so `~/.ssh/config` cannot
//! override it) and never reaps it. Left alone, leaked masters pile up until
//! the box refuses new connections, so every run ends by shutting down the
//! masters it opened — and only those.
//!
//! Ownership rule: **the control socket's directory names its owner.** opendal
//! leaves the choice to the `openssh` crate, whose default is the XDG state
//! directory, read once per process and then cached. [`claim_ssh_ownership`]
//! points that one reading at a directory of this process's own,
//! `<state dir>/cs-<pid>/`, and puts the environment back, so nothing else
//! moves. A master under that directory is ours; one under a sibling's is the
//! sibling's, however late it was opened.
//!
//! The same directory holds a file locked (`flock`) for the life of its owner.
//! The kernel drops the lock when the process ends in any way, so a master
//! whose directory can be locked belongs to a process that is gone, and is
//! shut down too: a leftover keeps occupying one of the destination's limited
//! connections. A master whose owner cannot be established this way (an older
//! build's, or another program's) is left alone and counted.
//!
//! This rests on `openssh` reading `XDG_STATE_HOME` as it does in the version
//! in `Cargo.lock`; `tests/reap_ownership_test.rs` opens its masters through
//! the real backend so that a change there fails the test.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The fake target passed to `-O exit`. openssh treats it as an opaque tag
/// and never actually connects (a real host must not be used here).
const EXIT_TAG: &str = "none";

/// Name prefix of a process's control directory.
const DIR_PREFIX: &str = "cs-";

/// The file its owner keeps locked.
const LOCK_FILE: &str = "chat-stasher-owner.lock";

/// Written by `--keep-ssh-masters`: a later run must not collect these.
const KEEP_FILE: &str = "keep";

/// The name prefix `openssh` gives each connection's temporary directory.
const CONNECTION_PREFIX: &str = ".ssh-connection";

/// Longest control directory whose sockets still fit in `sun_path` (104 bytes
/// on macOS): `/.ssh-connectionXXXXXX/master` and ssh's own 17-byte temporary
/// suffix come after it.
const MAX_DIR_LEN: usize = 57;

/// How old a dead process's directory must be before it is swept away. A
/// process can die while its `ssh` is still signing in, with no socket yet;
/// removing the directory under it would leave a master nobody can address.
const SWEEP_AFTER: std::time::Duration = std::time::Duration::from_secs(3600);

/// Held by `run` for as long as this process may hold connections; dropping it
/// removes the control directory if no master is left in it.
#[must_use]
pub struct SshOwnership(());

impl Drop for SshOwnership {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(own) = own::get() {
            own::remove_if_empty(&own.dir);
        }
    }
}

/// Take a control directory of this process's own. Call once at process
/// startup, **before any thread is started** (it changes an environment
/// variable for a moment) and before the first remote operation. Silent: a
/// failed claim is reported at reap time.
pub fn claim_ssh_ownership() -> SshOwnership {
    #[cfg(unix)]
    own::claim();
    SshOwnership(())
}

/// `--keep-ssh-masters`: mark this process's masters as left open on purpose.
pub fn keep_masters() -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(own) = own::get() {
        std::fs::write(own.dir.join(KEEP_FILE), b"")?;
    }
    Ok(())
}

#[cfg(unix)]
mod own {
    use super::{has_socket, DIR_PREFIX, KEEP_FILE, LOCK_FILE, MAX_DIR_LEN, SWEEP_AFTER};
    use std::fs::{DirBuilder, File, OpenOptions};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    pub(super) struct Own {
        pub(super) dir: PathBuf,
        /// Held, never read: closing it would declare this process dead.
        _lock: File,
    }

    static OWN: OnceLock<Option<Own>> = OnceLock::new();

    pub(super) fn get() -> Option<&'static Own> {
        OWN.get().and_then(Option::as_ref)
    }

    pub(super) fn claim() {
        OWN.get_or_init(|| {
            let own = create()?;
            sweep(&own.dir);
            prime(&own.dir).then_some(own)
        });
    }

    /// Remove what ended processes left beside `own`: processes that were
    /// killed or left through `process::exit` never remove their directory.
    fn sweep(own: &Path) {
        let Some(entries) = own.parent().and_then(|base| std::fs::read_dir(base).ok()) else {
            return;
        };
        // An entry that cannot be read is left for a later run.
        for dir in entries.filter_map(Result::ok).map(|entry| entry.path()) {
            let ours = dir
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(DIR_PREFIX));
            let old = std::fs::metadata(dir.join(LOCK_FILE))
                .and_then(|meta| meta.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= SWEEP_AFTER));
            if ours && old && dir != own {
                if let Some(_dead) = lock(&dir, false) {
                    remove_if_empty(&dir);
                }
            }
        }
    }

    /// Lock the owner file of `dir` without waiting. `None` when another
    /// process holds it, or there is none (`create` false).
    pub(super) fn lock(dir: &Path, create: bool) -> Option<File> {
        let path = dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(&path)
            .ok()?;
        // SAFETY: `flock` on a descriptor this function owns.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return None;
        }
        // Another run may have removed the directory between open and lock.
        let same = file.metadata().ok()?.ino() == std::fs::metadata(&path).ok()?.ino();
        same.then_some(file)
    }

    /// Remove a control directory nobody has a master in.
    pub(super) fn remove_if_empty(dir: &Path) {
        if !has_socket(dir) {
            // A directory that stays behind is empty and is retried later.
            if let Err(e) = std::fs::remove_dir_all(dir) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("reap: could not remove an empty control directory: {e}");
                }
            }
        }
    }

    /// Where `openssh` would put its sockets if left alone.
    fn state_dir() -> Option<PathBuf> {
        let absolute = |value: std::ffi::OsString| {
            let path = PathBuf::from(value);
            path.is_absolute().then_some(path)
        };
        if let Some(xdg) = std::env::var_os("XDG_STATE_HOME") {
            absolute(xdg)
        } else {
            Some(absolute(std::env::var_os("HOME")?)?.join(".local/state"))
        }
    }

    /// For a state directory too deep for a socket path: a private directory
    /// under `/tmp`, refused unless it really is this user's alone.
    fn short_dir() -> Option<PathBuf> {
        // SAFETY: `getuid` has no preconditions.
        let uid = unsafe { libc::getuid() };
        let path = PathBuf::from(format!("/tmp/cs-ssh-{uid}"));
        if let Err(e) = DirBuilder::new().mode(0o700).create(&path) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return None;
            }
        }
        let meta = std::fs::symlink_metadata(&path).ok()?;
        (meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0).then_some(path)
    }

    fn create() -> Option<Own> {
        let pid = std::process::id();
        let fits = |base: &PathBuf| {
            base.join(format!("{DIR_PREFIX}{pid}-9")).as_os_str().len() <= MAX_DIR_LEN
        };
        let base = state_dir().filter(fits).or_else(short_dir)?;
        // A reused pid can find its name taken by a kept or contested
        // directory; a few alternatives are plenty.
        for attempt in 0..10 {
            let dir = base.join(match attempt {
                0 => format!("{DIR_PREFIX}{pid}"),
                n => format!("{DIR_PREFIX}{pid}-{n}"),
            });
            if dir.join(KEEP_FILE).exists() {
                continue;
            }
            if DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(&dir)
                .is_err()
            {
                return None;
            }
            if let Some(lock) = lock(&dir, true) {
                return Some(Own { dir, _lock: lock });
            }
        }
        None
    }

    /// Make `openssh` read its control directory now, while `XDG_STATE_HOME`
    /// says `dir`. The endpoint `--` makes `ssh` exit on its usage check, so
    /// nothing is resolved or dialled; the failure is expected. `false` when
    /// the attempt could not be made.
    fn prime(dir: &Path) -> bool {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return false;
        };
        let previous = std::env::var_os("XDG_STATE_HOME");
        std::env::set_var("XDG_STATE_HOME", dir);
        let attempted = runtime.block_on(async {
            match opendal::Operator::via_iter("sftp", [("endpoint".to_string(), "--".to_string())])
            {
                Ok(operator) => operator.stat("x").await.is_err(),
                Err(_) => false,
            }
        });
        match previous {
            Some(value) => std::env::set_var("XDG_STATE_HOME", value),
            None => std::env::remove_var("XDG_STATE_HOME"),
        }
        attempted
    }
}

/// Whether any connection under this control directory still has its socket.
fn has_socket(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        // Unreadable is not evidence of empty.
        return dir.exists();
    };
    entries
        .into_iter()
        .any(|entry| entry.map_or(true, |e| e.path().join("master").exists()))
}

/// Who a master belongs to, judged from where its socket is.
enum Owner {
    /// This process.
    Own,
    /// A process that has ended; the file is its lock, held while closing.
    Dead(#[allow(dead_code, reason = "held for its lock, never read")] std::fs::File),
    /// A process still running, or one that asked to keep its masters.
    Other,
    /// Cannot be established.
    Unknown,
}

fn owner_of(socket: &Path) -> Owner {
    #[cfg(unix)]
    {
        // `<owner dir>/.ssh-connection*/master`
        let Some(connection) = socket.parent() else {
            return Owner::Unknown;
        };
        let Some(dir) = connection.parent() else {
            return Owner::Unknown;
        };
        if own::get().is_some_and(|own| own.dir == dir) {
            return Owner::Own;
        }
        let claimed = dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(DIR_PREFIX))
            && dir.join(LOCK_FILE).is_file();
        if !claimed {
            return Owner::Unknown;
        }
        if dir.join(KEEP_FILE).exists() {
            return Owner::Other;
        }
        match own::lock(dir, false) {
            Some(lock) => Owner::Dead(lock),
            None => Owner::Other,
        }
    }
    #[cfg(not(unix))]
    {
        let _unused = socket;
        Owner::Unknown
    }
}

/// Whether the socket has the shape the `openssh` crate gives its connections.
/// Anything else (a user's own `ControlMaster`) is not ours to count.
fn is_backend_socket(socket: &Path) -> bool {
    socket
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(CONNECTION_PREFIX))
}

/// Parse the destination host out of an opendal `endpoint` value, e.g.
/// `ssh://u000000.your-storagebox.example:23` or `host:23` (also tolerates a
/// `user@` prefix and a `/path` suffix).
pub fn host_of_endpoint(endpoint: &str) -> Option<String> {
    let s = endpoint
        .strip_prefix("ssh://")
        .or_else(|| endpoint.strip_prefix("sftp://"))
        .unwrap_or(endpoint);
    let no_path = s.split('/').next().unwrap_or(s);
    let no_user = no_path.rsplit('@').next().unwrap_or(no_path);
    let host = no_user.split(':').next().unwrap_or(no_user);
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

/// Returns true when ssh `-O exit` failed only because the control socket
/// is already gone (the master exited on its own). These are not user-facing
/// errors — telling the user we could not close a socket that no longer
/// exists is noise.
fn is_missing_control_socket(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    stderr.contains("control socket connect") && stderr.contains("no such file or directory")
}

/// What one reap did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reaped {
    /// Masters shut down: this process's own and those of ended processes.
    pub closed: usize,
    /// Backend-shaped masters left open because no owner can be established.
    pub unowned: usize,
    /// This process has no control directory of its own, so it could not tell
    /// its own masters from others and closed none as its own.
    pub unclaimed: bool,
}

/// Shut down the ssh ControlPersist masters for `host` that this process
/// opened, and those whose owner has ended. An unavailable process listing is
/// an unknown count, not zero; per-master failures are logged, never fatal.
pub fn reap_masters_for_host(host: &str) -> Result<Reaped, String> {
    let mut reaped = Reaped::default();
    #[cfg(unix)]
    {
        reaped.unclaimed = own::get().is_none();
    }
    for socket in masters_for_host(host)? {
        let path = PathBuf::from(&socket);
        match owner_of(&path) {
            Owner::Own => reaped.closed += reap_sockets(&[socket], &mut real_exit),
            Owner::Dead(_lock) => {
                reaped.closed += reap_sockets(&[socket], &mut real_exit);
                #[cfg(unix)]
                if let Some(dir) = path.parent().and_then(Path::parent) {
                    own::remove_if_empty(dir);
                }
            }
            Owner::Other => {}
            Owner::Unknown => reaped.unowned += usize::from(is_backend_socket(&path)),
        }
    }
    Ok(reaped)
}

/// What one `ssh -O exit` attempt did. `SpawnFailed` keeps the long-standing
/// behaviour for an unstartable ssh: a one-line note, never counted.
enum ExitResult {
    Exited,
    Failed(String),
    SpawnFailed(String),
}

/// The production executor: `ssh -O exit` against one socket.
fn real_exit(sock: &str) -> ExitResult {
    match Command::new("ssh")
        .args(["-o", "BatchMode=yes", "-S", sock, "-O", "exit", EXIT_TAG])
        .output()
    {
        Ok(out) if out.status.success() => ExitResult::Exited,
        Ok(out) => ExitResult::Failed(String::from_utf8_lossy(&out.stderr).into_owned()),
        Err(e) => ExitResult::SpawnFailed(e.to_string()),
    }
}

/// Run `ssh -O exit` over `socks` via `exit`, returning how many masters shut
/// down. A socket that is already gone is silence, not news; anything else
/// failed is one stderr line, never fatal. `exit` is `FnMut` so tests can
/// record every socket they were asked to shut down.
fn reap_sockets(socks: &[String], exit: &mut dyn FnMut(&str) -> ExitResult) -> usize {
    let mut exited = 0;
    for sock in socks {
        match exit(sock) {
            ExitResult::Exited => exited += 1,
            ExitResult::Failed(stderr) => {
                if is_missing_control_socket(&stderr) {
                    // The master already exited and removed its socket;
                    // nothing needs reaping and no user cares.
                    continue;
                }
                // Neither the socket path nor ssh's words are printed: both
                // can name the account or the destination.
                eprintln!("reap: `ssh -O exit` failed for one master; it stays open");
            }
            ExitResult::SpawnFailed(e) => eprintln!("reap: could not run ssh: {e}"),
        }
    }
    exited
}

/// Enumerate `-S` socket paths of live ssh masters for `host`.
///
/// Returns an error when `ps` itself is unavailable or unreadable; otherwise a
/// (possibly empty) de-duplicated list of sockets.
fn masters_for_host(host: &str) -> Result<Vec<String>, String> {
    Ok(sockets_in_ps_output(&ps_dump()?, host))
}

/// One `ps -eo pid,command` dump, never cut to a terminal width.
fn ps_dump() -> Result<String, String> {
    let out = Command::new("ps")
        .args(["-ww", "-eo", "pid,command"])
        .output()
        .map_err(|e| format!("could not run ps: {e}"))?;
    if !out.status.success() {
        return Err(format!("ps exited with {}", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Parse one `ps` dump into de-duplicated `-S` sockets of `ssh -M` masters for
/// `host`. Pure: the unit tests drive this on canned dumps and never touch a
/// live `ps`.
fn sockets_in_ps_output(text: &str, host: &str) -> Vec<String> {
    let mut socks = Vec::new();
    for line in text.lines() {
        if let Some(sock) = socket_in_line(line, host) {
            if !socks.contains(&sock) {
                socks.push(sock);
            }
        }
    }
    socks
}

/// The `-S` socket path of one `ps` line if it is an ssh master for `host`.
/// Only processes that (a) spawn the `ssh` binary itself, (b) carry the
/// ControlMaster marker `-M`, and (c) name `host` as an argument are
/// considered. Verified against the live master shape:
/// `ssh -E <log> -S <dir>/master -M -f -N -o ControlPersist=yes ... -p 23 -l u -l <host>`.
fn socket_in_line(line: &str, host: &str) -> Option<String> {
    let toks: Vec<&str> = line.split_whitespace().collect();
    // `ps -o command` output: `<pid> ssh ...` (pid column is right-aligned, so
    // bespoke prefixes (e.g. `sftp-server`) compare fine here).
    if toks.len() < 2 || toks[1] != "ssh" || !toks.contains(&"-M") {
        return None;
    }
    if !toks
        .iter()
        .any(|t| *t == host || t.strip_suffix(':') == Some(host))
    {
        return None;
    }
    // The path runs to the `-M` that `openssh` puts after it, so a home
    // directory with a space in it stays whole.
    let rest = line.split_once(" -S ")?.1;
    let sock = match rest.split_once(" -M") {
        Some((sock, _)) => sock,
        None => rest.split_whitespace().next()?,
    };
    Some(sock.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_control_socket_is_silently_skipped() {
        assert!(is_missing_control_socket(
            "Control socket connect(/tmp/ssh.sock): No such file or directory"
        ));
        assert!(is_missing_control_socket(
            "reap: -O exit failed: Control socket connect(/var/run/x): No such file or directory"
        ));
    }

    #[test]
    fn real_control_socket_failure_is_not_silenced() {
        assert!(!is_missing_control_socket("Permission denied"));
        assert!(!is_missing_control_socket(
            "Control socket connect(/tmp/ssh.sock): Permission denied"
        ));
        assert!(!is_missing_control_socket(
            "Could not request local forwarding."
        ));
    }

    #[test]
    fn endpoint_host_is_parsed() {
        assert_eq!(
            host_of_endpoint("ssh://u000000.your-storagebox.example:23").as_deref(),
            Some("u000000.your-storagebox.example")
        );
        assert_eq!(
            host_of_endpoint("sftp://user@host.example.com:2222").as_deref(),
            Some("host.example.com")
        );
        assert_eq!(
            host_of_endpoint("host.example.com:23").as_deref(),
            Some("host.example.com")
        );
        assert_eq!(
            host_of_endpoint("ssh://u@h.example:23/sub").as_deref(),
            Some("h.example")
        );
        assert_eq!(host_of_endpoint(""), None);
    }

    #[test]
    fn master_lines_are_recognised() {
        let sock = "/var/folders/x/ssh-zabcd/master";
        // Exactly the live master shape, `ps -o command` style (leading spaces).
        let line = format!(
            "  1234 ssh -E /tmp/x.log -S {sock} -M -f -N -o ControlPersist=yes -p 23 -l u000000 u000000.your-storagebox.example"
        );
        assert_eq![
            socket_in_line(&line, "u000000.your-storagebox.example"),
            Some(sock.to_string())
        ];
        // A client (no -M) of the same host is not a master.
        let client = " 5555 ssh -S /tmp/x/client -o ControlPersist=yes -p 23 -l u000000 u000000.your-storagebox.example";
        assert_eq![
            socket_in_line(client, "u000000.your-storagebox.example"),
            None
        ];
    }

    #[test]
    fn foreign_or_client_processes_are_ignored() {
        let host = "u000000.your-storagebox.example";
        // master of a DIFFERENT host
        let foreign = " 6666 ssh -S /tmp/y/master -M -f -N -o ControlPersist=yes -p 23 -l u999 u999.other-box.de";
        // non-ssh process that merely mentions the host
        let not_ssh = " 7777 /usr/bin/ssh-copy-id u000000.your-storagebox.example";
        // user@host in the endpoint is not the bare host token
        let user_form = " 8888 ssh -S /tmp/z/master -M -f -N -o ControlPersist=yes u000000@u000000.your-storagebox.example";
        assert_eq![socket_in_line(foreign, host), None];
        assert_eq![socket_in_line(not_ssh, host), None];
        assert_eq![socket_in_line(user_form, host), None];
    }

    #[test]
    fn a_socket_path_with_a_space_stays_whole() {
        let line = " 12 ssh -E /h o/log -S /h o/cs-1/.ssh-connectionA/master -M -f -N h.example";
        assert_eq!(
            socket_in_line(line, "h.example").as_deref(),
            Some("/h o/cs-1/.ssh-connectionA/master")
        );
    }

    #[test]
    fn only_backend_shaped_sockets_are_counted_as_unowned() {
        assert!(is_backend_socket(Path::new(
            "/s/.ssh-connectionAbC123/master"
        )));
        assert!(!is_backend_socket(Path::new("/home/u/.ssh/cm/u@h:22")));
    }
}
