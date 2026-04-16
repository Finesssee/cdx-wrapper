//! Shared helpers for durable on-disk state updates.
//!
//! Every small JSON/marker file the wrapper writes — routing memory,
//! round-robin state, activity/process ledgers, session pins, launch
//! markers — lives in a shared cache directory and is re-read by
//! concurrent `cdx` / `codex-account` invocations. A plain
//! `std::fs::write` leaves the target zero-length for a window while the
//! new contents are being flushed, so a crash or a parallel reader hit
//! during that window would see a torn file and treat it as missing.
//!
//! `atomic_write_bytes` writes to a same-directory temp file and then
//! `rename(2)`s over the target. On POSIX (and on Windows when the
//! destination exists on the same volume) that rename is atomic, so
//! readers only ever observe the old or new contents — never a partial
//! write.
//!
//! A second helper, `with_exclusive_lock`, gives writers a best-effort
//! mutex via an `O_CREAT | O_EXCL` lock file with bounded retry. It is
//! deliberately lightweight (no new dependencies) and only intended for
//! short critical sections such as a ledger load-mutate-save cycle where
//! two concurrent writers would otherwise lose updates.

use std::fs;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

/// Atomically replace `path` with `contents`.
///
/// Writes to a sibling temp file in the same directory and then calls
/// `rename(2)` so readers never observe a torn file. Creates the parent
/// directory if missing.
pub fn atomic_write_bytes(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("state");
    let nonce = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let pid = std::process::id();
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{pid}-{nonce}"));
    match fs::write(&tmp, contents) {
        Ok(()) => {}
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            return Err(err).with_context(|| format!("failed to write {}", tmp.display()));
        }
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err)
            .with_context(|| format!("failed to move {} to {}", tmp.display(), path.display()));
    }
    Ok(())
}

/// Execute `body` while holding a best-effort exclusive lock on
/// `target`.
///
/// Creates `<target>.lock` with `O_CREAT | O_EXCL` (via
/// `create_new(true)`) so only one caller at a time enters the critical
/// section. Other callers retry for up to ~2 seconds before giving up
/// and proceeding lock-free; that matches the prior behavior (which had
/// no lock at all) while making the common uncontended case safe.
pub fn with_exclusive_lock<T>(target: &Path, body: impl FnOnce() -> T) -> T {
    let lock_path = lock_path_for(target);
    if let Some(parent) = lock_path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut backoff = Duration::from_millis(5);
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(_) => {
                let guard = LockGuard {
                    path: lock_path.clone(),
                };
                let result = body();
                drop(guard);
                return result;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if stale_lock(&lock_path) {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                if Instant::now() >= deadline {
                    // Fall through without a lock; the write itself is
                    // still atomic, so at worst we lose one update.
                    return body();
                }
                thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_millis(80));
            }
            Err(_) => {
                return body();
            }
        }
    }
}

fn lock_path_for(target: &Path) -> std::path::PathBuf {
    let file_name = target
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("state");
    target.with_file_name(format!(".{file_name}.lock"))
}

fn stale_lock(path: &Path) -> bool {
    match fs::metadata(path).and_then(|meta| meta.modified()) {
        Ok(modified) => modified
            .elapsed()
            .map(|elapsed| elapsed > Duration::from_secs(30))
            .unwrap_or(false),
        Err(_) => false,
    }
}

struct LockGuard {
    path: std::path::PathBuf,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("cdx-atomic-{name}-{nonce}"))
    }

    #[test]
    fn atomic_write_creates_parent_and_writes_contents() {
        let dir = temp_path("parent");
        let path = dir.join("nested/deep/state.json");
        atomic_write_bytes(&path, b"{\"ok\":true}\n").expect("write");
        let got = fs::read_to_string(&path).expect("read");
        assert_eq!(got, "{\"ok\":true}\n");
    }

    #[test]
    fn atomic_write_overwrites_existing_file_atomically() {
        let dir = temp_path("overwrite");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        fs::write(&path, b"old").unwrap();
        atomic_write_bytes(&path, b"new").expect("write");
        assert_eq!(fs::read(&path).unwrap(), b"new");

        let leftover: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().into_string().unwrap_or_default())
            .filter(|name| name.starts_with(".state.json.tmp-"))
            .collect();
        assert!(leftover.is_empty(), "temp files left behind: {leftover:?}");
    }

    #[test]
    fn with_exclusive_lock_serializes_concurrent_writers() {
        let dir = temp_path("lock");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ledger.json");
        fs::write(&path, b"0").unwrap();

        let threads = 8;
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for _ in 0..threads {
            let barrier = Arc::clone(&barrier);
            let path = path.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                with_exclusive_lock(&path, || {
                    let current: u32 = fs::read_to_string(&path)
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap_or(0);
                    // Introduce a scheduling window so a racy
                    // load/mutate/save without the lock would
                    // clobber concurrent updates.
                    thread::sleep(Duration::from_millis(10));
                    atomic_write_bytes(&path, format!("{}\n", current + 1).as_bytes()).unwrap();
                });
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let final_value: u32 = fs::read_to_string(&path).unwrap().trim().parse().unwrap();
        assert_eq!(
            final_value, threads as u32,
            "expected every locked RMW to observe the latest value"
        );
    }
}
