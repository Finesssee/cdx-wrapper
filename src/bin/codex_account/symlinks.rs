use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::install::symlink_path;

pub(super) fn read_link_target(path: &Path) -> Option<PathBuf> {
    fs::read_link(path).ok()
}

pub(super) fn ensure_shared_file_link(
    target: &Path,
    shared: &Path,
    backup_suffix: &str,
) -> Result<()> {
    ensure_shared_dir_link(target, shared, backup_suffix)
}

pub(super) fn ensure_optional_shared_dir_link(
    target: &Path,
    shared: &Path,
    backup_suffix: &str,
) -> Result<()> {
    if !shared.exists() {
        return Ok(());
    }
    ensure_shared_dir_link(target, shared, backup_suffix)
}

pub(super) fn ensure_optional_shared_file_link(
    target: &Path,
    shared: &Path,
    backup_suffix: &str,
) -> Result<()> {
    if !shared.exists() {
        return Ok(());
    }
    ensure_shared_file_link(target, shared, backup_suffix)
}

pub(super) fn ensure_shared_dir_link(
    target: &Path,
    shared: &Path,
    backup_suffix: &str,
) -> Result<()> {
    if let Some(parent) = shared.parent() {
        fs::create_dir_all(parent)?;
    }
    if shared.extension().is_some() {
        if !shared.exists() {
            fs::write(shared, "")?;
        }
    } else {
        fs::create_dir_all(shared)?;
    }
    if target.is_symlink() {
        if read_link_target(target).as_deref() == Some(shared) {
            return Ok(());
        }
        fs::remove_file(target)?;
    }
    if target.exists() {
        let backup = target.with_file_name(format!(
            "{}.{}.bak",
            target
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("entry"),
            backup_suffix
        ));
        if !backup.exists() {
            fs::rename(target, &backup)?;
        } else if target.is_dir() {
            fs::remove_dir_all(target)?;
        } else {
            fs::remove_file(target)?;
        }
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    symlink_path(shared, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn ensure_shared_dir_link_creates_missing_shared_and_links() {
        let tmp = tempdir().unwrap();
        let target = tmp.path().join("home/.codex");
        let shared = tmp.path().join("shared/.codex");
        ensure_shared_dir_link(&target, &shared, "bak").unwrap();
        assert!(shared.is_dir());
        assert!(target.is_symlink());
        assert_eq!(read_link_target(&target).as_deref(), Some(shared.as_path()));
    }

    #[test]
    fn ensure_optional_shared_dir_link_no_op_when_shared_missing() {
        let tmp = tempdir().unwrap();
        let target = tmp.path().join("home/.codex");
        let shared = tmp.path().join("missing/shared");
        ensure_optional_shared_dir_link(&target, &shared, "bak").unwrap();
        assert!(!target.exists());
        assert!(!shared.exists());
    }

    #[test]
    fn ensure_shared_dir_link_is_idempotent_when_already_pointing_at_shared() {
        let tmp = tempdir().unwrap();
        let target = tmp.path().join("home/.codex");
        let shared = tmp.path().join("shared/.codex");
        ensure_shared_dir_link(&target, &shared, "bak").unwrap();
        ensure_shared_dir_link(&target, &shared, "bak").unwrap();
        assert_eq!(read_link_target(&target).as_deref(), Some(shared.as_path()));
    }
}
