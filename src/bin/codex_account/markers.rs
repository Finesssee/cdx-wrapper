use std::env;
use std::fs;
use std::path::Path;

use anyhow::Result;

pub(super) fn read_marker(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

pub(super) fn set_marker(path: &Path, value: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{value}\n"))?;
    Ok(())
}

pub(super) fn current_machine() -> String {
    env::var("CDX_MACHINE_ID")
        .ok()
        .or_else(|| {
            hostname::get()
                .ok()
                .and_then(|name| name.into_string().ok())
        })
        .unwrap_or_else(|| "unknown-machine".to_string())
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn read_marker_returns_trimmed_value() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("marker");
        fs::write(&path, "  hello\n").unwrap();
        assert_eq!(read_marker(&path).as_deref(), Some("hello"));
    }

    #[test]
    fn read_marker_returns_none_for_empty_or_missing() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("absent");
        assert!(read_marker(&missing).is_none());

        let empty = dir.path().join("blank");
        fs::write(&empty, "   \n").unwrap();
        assert!(read_marker(&empty).is_none());
    }

    #[test]
    fn set_marker_creates_parent_dirs_and_appends_newline() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("deep").join("marker");
        set_marker(&path, "active").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "active\n");
    }
}
