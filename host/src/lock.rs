//! One host process per state directory.
//!
//! Primary mechanism: an exclusive advisory lock (`flock` on Unix including Linux and Android, `LockFileEx` on
//! Windows, through `File::try_lock`) held on the open `LOCK` file for as long as the process lives. The operating
//! system drops it when the process exits for any reason, including a crash or SIGKILL, so a lock can never be stale
//! and nobody ever has to decide whether a PID is alive. The file is created with `create_new` first (atomic), is
//! never deleted (deleting a lock file by path is what makes ownership racy), and holds the owner's PID only to
//! name it in the refusal message.
//!
//! Fallback, only when the file system cannot lock (some network or shared-storage mounts report `Unsupported`): a
//! PID file with race-safe stale replacement (a takeover guard) and ownership-checked cleanup.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Paths of PID-file locks held by this process (fallback mode only).
static HELD: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

pub struct StateLock {
    held: Held,
}

enum Held {
    /// The open, locked file; dropping it releases the lock.
    Flock(#[allow(dead_code)] File),
    /// Fallback: remove the PID file on drop only if it still says it is ours.
    PidFile { path: PathBuf, token: String },
}

/// Whether `pid` is alive, according to the process table under `proc_dir` (normally /proc). `None` when that table
/// cannot be read, in which case a lock is never taken from its owner.
fn alive_under(proc_dir: &Path, pid: u32) -> Option<bool> {
    if !proc_dir.join("self").exists() {
        return None;
    }
    Some(proc_dir.join(pid.to_string()).exists())
}

/// Linux and Android (`target_os = "android"` is a different value from "linux" in Rust) expose /proc.
fn pid_alive(pid: u32) -> Option<bool> {
    if cfg!(any(target_os = "linux", target_os = "android")) {
        alive_under(Path::new("/proc"), pid)
    } else {
        None
    }
}

fn read_owner(path: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    text.split_whitespace().next()?.parse().ok()
}

/// Whether some process holds the lock of `state_dir` right now. It asks the lock itself (the file is never written), not the PID the
/// file names: that PID is only the last owner's and stays alive when a long-running host such as `serve` finishes a request and
/// releases the lock. Without file locking (the fallback mode) it falls back to that PID, and never says "held" for a dead one.
pub fn is_held(state_dir: &Path) -> bool {
    held_by(&state_dir.join("LOCK")).0
}

/// Whether the lock file is held right now, and the last owner's PID as it recorded it (diagnostic only).
pub fn held_by(path: &Path) -> (bool, Option<u32>) {
    (is_locked(path), read_owner(path))
}

fn is_locked(path: &Path) -> bool {
    let Ok(file) = OpenOptions::new().read(true).write(true).open(path) else { return false };
    match file.try_lock() {
        Ok(()) => false, // dropping `file` releases it again
        Err(TryLockError::WouldBlock) => true,
        Err(_) => read_owner(path).is_some_and(|pid| pid_alive(pid) != Some(false)),
    }
}

impl StateLock {
    pub fn acquire(state_dir: &Path) -> Result<StateLock, String> {
        Self::acquire_named(state_dir, "LOCK")
    }

    /// The same lock on another file of the state directory (`serve` holds `SERVE.LOCK` for as long as it runs; the engine takes `LOCK` per request).
    pub fn acquire_named(state_dir: &Path, file: &str) -> Result<StateLock, String> {
        std::fs::create_dir_all(state_dir).map_err(|e| format!("state dir: {}", e))?;
        let path = state_dir.join(file);
        // Atomic creation first; if the file already exists, open it. The lock below decides ownership.
        let mut file = match OpenOptions::new().read(true).write(true).create_new(true).open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => OpenOptions::new().read(true).write(true).open(&path).map_err(|e| format!("lock: {}", e))?,
            Err(e) => return Err(format!("lock: {}", e)),
        };
        match file.try_lock() {
            Ok(()) => {
                let _ = file.set_len(0);
                let _ = file.seek(SeekFrom::Start(0));
                let _ = write!(file, "{}", std::process::id());
                let _ = file.flush();
                Ok(StateLock { held: Held::Flock(file) })
            }
            Err(TryLockError::WouldBlock) => {
                let mut text = String::new();
                let _ = file.read_to_string(&mut text);
                match text.trim().parse::<u32>() {
                    Ok(pid) => Err(format!("state directory is in use by process {}", pid)),
                    Err(_) => Err("state directory is in use by another Nexdra process".to_string()),
                }
            }
            Err(TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Unsupported => Self::acquire_pidfile(&path),
            Err(TryLockError::Error(e)) => Err(format!("lock: {}", e)),
        }
    }

    /// The fallback: a PID file. Several processes may find the same stale file at once; the takeover guard
    /// (`LOCK.takeover`, itself created atomically) lets exactly one of them remove it and create the new one, so
    /// two processes can never both end up owning the directory.
    fn acquire_pidfile(path: &Path) -> Result<StateLock, String> {
        // Within this process the PID cannot tell two holders apart (and a leftover file may carry a reused PID that
        // equals ours), so in-process ownership is tracked here, reserved before the file is touched.
        {
            let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
            if held.iter().any(|p| p == path) {
                return Err(format!("state directory is in use by process {}", std::process::id()));
            }
            held.push(path.to_path_buf());
        }
        let r = Self::acquire_pidfile_file(path);
        if r.is_err() {
            HELD.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != path);
        }
        r
    }

    fn acquire_pidfile_file(path: &Path) -> Result<StateLock, String> {
        let guard_path = path.with_extension("takeover");
        let me = std::process::id();
        let token = format!("{} {}", me, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        for _ in 0..40 {
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(mut f) => {
                    let _ = write!(f, "{}", token);
                    return Ok(StateLock { held: Held::PidFile { path: path.to_path_buf(), token } });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("lock: {}", e)),
            }
            match read_owner(path) {
                Some(pid) if pid != me && pid_alive(pid) != Some(false) => {
                    return Err(format!(
                        "state directory is in use by process {}{}",
                        pid,
                        if pid_alive(pid).is_none() { " (this system cannot tell whether it is still running; if it is not, remove the LOCK file in the state directory)" } else { "" }
                    ));
                }
                _ => {}
            }
            // Stale (or unreadable). Only the holder of the takeover guard may replace it.
            match OpenOptions::new().write(true).create_new(true).open(&guard_path) {
                Ok(mut g) => {
                    let _ = write!(g, "{}", me);
                    let still_stale = match read_owner(path) {
                        Some(pid) => pid == me || pid_alive(pid) == Some(false),
                        None => true,
                    };
                    if still_stale {
                        let _ = std::fs::remove_file(path);
                    }
                    let _ = std::fs::remove_file(&guard_path);
                }
                Err(_) => {
                    // Someone else is replacing it. If that guard itself was left by a dead process, clear it.
                    if read_owner(&guard_path).is_some_and(|g| pid_alive(g) == Some(false)) {
                        let _ = std::fs::remove_file(&guard_path);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
        }
        Err("could not acquire the state lock".into())
    }
}

impl Drop for StateLock {
    fn drop(&mut self) {
        if let Held::PidFile { path, token } = &self.held {
            HELD.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != path);
            // Never remove a lock that is no longer ours (another process may have replaced it).
            if std::fs::read_to_string(path).ok().as_deref() == Some(token.as_str()) {
                let _ = std::fs::remove_file(path);
            }
        }
        // Held::Flock: closing the file releases the lock; the file itself stays, so no one can delete a new owner's lock.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Barrier, Mutex};

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-lock-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The PID of a process that has already exited.
    fn dead_pid() -> u32 {
        let mut c = Command::new("true").spawn().unwrap();
        let pid = c.id();
        c.wait().unwrap();
        pid
    }

    #[test]
    fn a_second_active_host_on_the_same_state_directory_is_refused() {
        let d = dir("active");
        let _a = StateLock::acquire(&d).unwrap();
        let e = StateLock::acquire(&d).err().expect("must be refused");
        assert!(e.contains("in use by process"), "{}", e);
        assert!(e.contains(&std::process::id().to_string()), "names the owner: {}", e);
    }

    #[test]
    fn a_normal_exit_releases_the_lock_and_the_file_stays() {
        let d = dir("release");
        drop(StateLock::acquire(&d).unwrap());
        assert!(d.join("LOCK").exists(), "the lock file is never deleted, so no one can remove a new owner's lock");
        // A thread of this test binary may be forking a child at this very moment (another test does); until that
        // child execs, it holds a copy of every open descriptor, so allow the release to become visible.
        let mut again = StateLock::acquire(&d);
        for _ in 0..40 {
            if again.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            again = StateLock::acquire(&d);
        }
        again.expect("released on drop");
    }

    #[cfg(unix)]
    #[test]
    fn a_leftover_lock_file_from_a_dead_process_is_recovered_on_linux_and_android() {
        let d = dir("stale");
        std::fs::write(d.join("LOCK"), dead_pid().to_string()).unwrap(); // what 0.6.5 and earlier left behind
        let l = StateLock::acquire(&d).expect("a stale file is not a lock");
        drop(l);
    }

    #[test]
    fn the_android_defect_the_proc_check_covers_android_not_only_linux() {
        // `target_os = "android"` is not `"linux"`: the check that decided whether a PID is alive returned "yes" for
        // everyone on Android. Guard against the condition being narrowed again.
        let src = include_str!("lock.rs");
        let code = &src[..src.find("#[cfg(test)]").unwrap()];
        assert!(code.contains("target_os = \"android\""));
        // and the table lookup itself, against a fake /proc
        let proc = dir("fakeproc");
        assert_eq!(alive_under(&proc, 5), None, "no process table: cannot tell, never assume dead");
        std::fs::create_dir_all(proc.join("self")).unwrap();
        std::fs::create_dir_all(proc.join("24259")).unwrap();
        assert_eq!(alive_under(&proc, 24259), Some(true));
        assert_eq!(alive_under(&proc, 24260), Some(false), "a PID that is not in /proc is dead");
    }

    /// Child half of `an_interrupted_process_never_blocks_future_sessions`: takes the lock and waits to be killed.
    #[test]
    fn lock_holder_helper() {
        let Ok(d) = std::env::var("NEXDRA_LOCK_HELPER_DIR") else { return };
        let _l = StateLock::acquire(Path::new(&d)).unwrap();
        println!("LOCKED");
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    #[cfg(unix)]
    #[test]
    fn an_interrupted_process_never_blocks_future_sessions() {
        use std::io::BufRead;
        let d = dir("killed");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lock::tests::lock_holder_helper", "--nocapture", "--test-threads=1"])
            .env("NEXDRA_LOCK_HELPER_DIR", &d)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let mut lines = std::io::BufReader::new(out).lines();
        loop {
            if lines.next().expect("child ended early").unwrap().contains("LOCKED") {
                break;
            }
        }
        let busy = StateLock::acquire(&d).err().expect("the live child holds it");
        assert!(busy.contains(&child.id().to_string()), "{}", busy);
        child.kill().unwrap(); // SIGKILL: no cleanup code runs
        child.wait().unwrap();
        let again = StateLock::acquire(&d).expect("an interrupted session must not need a manual delete");
        drop(again);
    }

    #[test]
    fn simultaneous_attempts_on_a_stale_lock_never_both_succeed() {
        for mode in ["flock", "pidfile"] {
            let d = dir(&format!("race-{}", mode));
            std::fs::write(d.join("LOCK"), dead_pid().to_string()).unwrap();
            let n = 8;
            let gate = Arc::new(Barrier::new(n));
            let winners = Arc::new(Mutex::new(Vec::new()));
            let release = Arc::new(Barrier::new(n));
            let handles: Vec<_> = (0..n)
                .map(|_| {
                    let (d, gate, winners, release) = (d.clone(), gate.clone(), winners.clone(), release.clone());
                    std::thread::spawn(move || {
                        gate.wait();
                        let got = if mode == "flock" { StateLock::acquire(&d) } else { StateLock::acquire_pidfile(&d.join("LOCK")) };
                        if got.is_ok() {
                            winners.lock().unwrap().push(());
                        }
                        release.wait(); // everyone has tried before anyone lets go
                        drop(got);
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
            assert_eq!(winners.lock().unwrap().len(), 1, "{}: exactly one process may own the directory", mode);
        }
    }

    #[test]
    fn is_held_follows_the_lock_not_the_pid_in_the_file() {
        let d = dir("is_held");
        assert!(!is_held(&d), "no lock file: not held");
        let l = StateLock::acquire(&d).unwrap();
        assert!(is_held(&d), "held while the lock lives");
        drop(l);
        // the file still names this (alive) process, but nobody holds the lock any more
        assert!(!is_held(&d), "released: not held, even though the PID in the file is alive");
    }

    #[test]
    fn cleanup_by_an_old_owner_never_deletes_a_new_owners_lock() {
        let d = dir("ownership");
        let path = d.join("LOCK");
        let old = StateLock::acquire_pidfile(&path).unwrap();
        // another process replaces the lock (as if it had judged ours stale)
        std::fs::write(&path, "999999 someone-else").unwrap();
        drop(old);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "999999 someone-else", "not ours any more, so not removed");
        // and its own cleanup does remove its own file
        std::fs::remove_file(&path).unwrap();
        let mine = StateLock::acquire_pidfile(&path).unwrap();
        drop(mine);
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_pid_file_fallback_refuses_a_live_owner_and_recovers_a_dead_one() {
        let d = dir("fallback");
        let path = d.join("LOCK");
        // a live owner other than us (the parent of the test process)
        std::fs::write(&path, format!("{}", std::os::unix::process::parent_id())).unwrap();
        assert!(StateLock::acquire_pidfile(&path).err().unwrap().contains("in use by process"));
        std::fs::write(&path, dead_pid().to_string()).unwrap();
        let b = StateLock::acquire_pidfile(&path).expect("dead owner: replaced");
        assert!(StateLock::acquire_pidfile(&path).is_err(), "and now it is held");
        drop(b);
        assert!(StateLock::acquire_pidfile(&path).is_ok(), "released on drop");
    }
}
