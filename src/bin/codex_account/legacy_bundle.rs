use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};

/// Legacy shell script assets embedded at compile time.
///
/// These are the scripts normally installed into `<prefix>/share/cdx-wrapper/legacy/`
/// by `codex-account install`. Embedding them lets the Rust wrapper fall back to the
/// legacy implementation even when the binary has been relocated away from its
/// sibling `share/` directory (for example, copied into a different install layout).
const LEGACY_FILES: &[(&str, &[u8])] = &[
    ("cdx", include_bytes!("../../../bin/cdx")),
    ("cdxr", include_bytes!("../../../bin/cdxr")),
    ("cdx-panel", include_bytes!("../../../bin/cdx-panel")),
    (
        "codex-account",
        include_bytes!("../../../bin/codex-account"),
    ),
    ("codex-auth", include_bytes!("../../../bin/codex-auth")),
    (
        "codex-session",
        include_bytes!("../../../bin/codex-session"),
    ),
    (
        "droid-account",
        include_bytes!("../../../bin/droid-account"),
    ),
];

fn bundle_fingerprint() -> String {
    let mut acc: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, bytes) in LEGACY_FILES {
        for b in name.as_bytes() {
            acc ^= u64::from(*b);
            acc = acc.wrapping_mul(0x0000_0100_0000_01b3);
        }
        acc ^= bytes.len() as u64;
        acc = acc.wrapping_mul(0x0000_0100_0000_01b3);
        for chunk in bytes.chunks(64) {
            for b in chunk {
                acc ^= u64::from(*b);
                acc = acc.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    format!("{:016x}", acc)
}

fn cache_root() -> PathBuf {
    if let Ok(value) = env::var("CDX_WRAPPER_LEGACY_CACHE_DIR")
        && !value.trim().is_empty()
    {
        return PathBuf::from(value);
    }
    if let Ok(value) = env::var("XDG_CACHE_HOME")
        && !value.trim().is_empty()
    {
        return PathBuf::from(value).join("cdx-wrapper");
    }
    let home = env::var_os("REAL_HOME")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join(".cache").join("cdx-wrapper")
}

/// Extract the embedded legacy scripts into a per-fingerprint cache directory and
/// return the path to the embedded `codex-account` script.
///
/// Extraction is idempotent: subsequent calls reuse the cached directory if all
/// files are present. The fingerprint embedded in the directory name ensures that
/// a rebuild of the wrapper with different legacy assets does not silently reuse
/// stale files.
pub(super) fn extract_embedded_legacy() -> Result<PathBuf> {
    static CACHED: OnceLock<PathBuf> = OnceLock::new();
    if let Some(path) = CACHED.get() {
        return Ok(path.clone());
    }

    let dir = cache_root().join("legacy").join(format!(
        "v{}-{}",
        env!("CARGO_PKG_VERSION"),
        bundle_fingerprint()
    ));

    let target = dir.join("codex-account");
    if !all_files_present(&dir) {
        write_bundle(&dir)?;
    }

    CACHED.get_or_init(|| target.clone());
    Ok(target)
}

fn all_files_present(dir: &Path) -> bool {
    LEGACY_FILES
        .iter()
        .all(|(name, _)| dir.join(name).is_file())
}

fn write_bundle(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)
        .with_context(|| format!("failed to create legacy cache dir {}", dir.display()))?;
    for (name, bytes) in LEGACY_FILES {
        let final_path = dir.join(name);
        let tmp_path = unique_tmp_path(dir, name);
        {
            let mut f = fs::File::create(&tmp_path)
                .with_context(|| format!("failed to create {}", tmp_path.display()))?;
            f.write_all(bytes)
                .with_context(|| format!("failed to write {}", tmp_path.display()))?;
            f.flush().ok();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = fs::metadata(&tmp_path)?.permissions();
            perm.set_mode(0o755);
            fs::set_permissions(&tmp_path, perm)?;
        }
        if let Err(err) = fs::rename(&tmp_path, &final_path) {
            if final_path.exists() {
                let _ = fs::remove_file(&tmp_path);
                continue;
            }
            return Err(err).with_context(|| {
                format!(
                    "failed to move {} -> {}",
                    tmp_path.display(),
                    final_path.display()
                )
            });
        }
    }
    Ok(())
}

fn unique_tmp_path(dir: &Path, name: &str) -> PathBuf {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let unique = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), unique))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_has_expected_entries() {
        let names: Vec<&str> = LEGACY_FILES.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&"codex-account"));
        assert!(names.contains(&"codex-auth"));
        assert!(names.contains(&"codex-session"));
    }

    #[test]
    fn extract_writes_all_files_and_is_idempotent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        unsafe {
            std::env::set_var("CDX_WRAPPER_LEGACY_CACHE_DIR", tmp.path());
        }
        let first = extract_embedded_legacy().expect("extract");
        assert!(first.is_file(), "expected {} to exist", first.display());
        for (name, _) in LEGACY_FILES {
            assert!(first.parent().unwrap().join(name).is_file());
        }
        // Second call must not error and must return the same path (OnceLock cached).
        let second = extract_embedded_legacy().expect("extract");
        assert_eq!(first, second);
        unsafe {
            std::env::remove_var("CDX_WRAPPER_LEGACY_CACHE_DIR");
        }
    }

    #[test]
    fn write_bundle_tolerates_concurrent_first_run_extraction() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("legacy");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let dir = std::sync::Arc::new(dir);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut threads = Vec::new();

        for _ in 0..8 {
            let dir = dir.clone();
            let barrier = barrier.clone();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                write_bundle(&dir)
            }));
        }

        for join in threads {
            join.join()
                .expect("thread panicked")
                .expect("concurrent extraction should succeed");
        }

        for (name, _) in LEGACY_FILES {
            assert!(
                dir.join(name).is_file(),
                "missing {}",
                dir.join(name).display()
            );
        }
    }
}
