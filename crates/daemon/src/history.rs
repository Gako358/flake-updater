use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use flake_updater_contracts::history::{HistoryEntry, MAX_HISTORY};

pub const HISTORY_FILE: &str = "history.json";
pub const CORRUPT_FILE: &str = "history.json.corrupt";

pub fn history_path(dir: &Path) -> PathBuf {
    dir.join(HISTORY_FILE)
}

pub struct Loaded {
    pub entries: Vec<HistoryEntry>,
    /// `false` after a read error other than a missing or unparsable file:
    /// the caller must then leave the file untouched rather than overwrite
    /// it with an incomplete in-memory copy.
    pub writable: bool,
}

/// Loads `history.json`. A missing file gives an empty, writable result. An
/// unparsable file is renamed to `history.json.corrupt` and also counts as
/// empty and writable. Any other read error (for example a permission
/// problem) counts as empty but marks the result not writable.
pub fn load(path: &Path) -> Loaded {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Loaded {
                entries: Vec::new(),
                writable: true,
            };
        }
        Err(_) => {
            return Loaded {
                entries: Vec::new(),
                writable: false,
            };
        }
    };
    match serde_json::from_str(&text) {
        Ok(entries) => Loaded {
            entries,
            writable: true,
        },
        Err(_) => {
            let _ = fs::rename(path, path.with_file_name(CORRUPT_FILE));
            Loaded {
                entries: Vec::new(),
                writable: true,
            }
        }
    }
}

/// Appends `entry` to `history.json` at `path`: an existing entry with the
/// same id is removed first, then the new one is added last, keeping at
/// most `MAX_HISTORY` entries. Does nothing when the existing file could
/// not be read for a reason other than being missing or unparsable.
pub fn record(path: &Path, entry: HistoryEntry) -> io::Result<()> {
    let loaded = load(path);
    if !loaded.writable {
        return Ok(());
    }
    let mut entries = loaded.entries;
    entries.retain(|existing| existing.id != entry.id);
    entries.push(entry);
    if entries.len() > MAX_HISTORY {
        let excess = entries.len() - MAX_HISTORY;
        entries.drain(0..excess);
    }
    crate::store::atomic_write(path, &serde_json::to_vec(&entries)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flake_updater_contracts::history::{HistoryKind, HistoryResult};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn scratch_dir() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "flake-updater-history-test-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_entry(id: &str, time: i64) -> HistoryEntry {
        HistoryEntry {
            id: id.to_string(),
            time,
            kind: HistoryKind::Update,
            result: HistoryResult::Installed,
            summary: flake_updater_contracts::status::Summary {
                old_revision: Some("abc1234".to_string()),
                new_revision: "def5678".to_string(),
                commits: Vec::new(),
                commits_total: 0,
                closure: None,
                downloaded_bytes: 0,
                failed_units: Vec::new(),
                cleanup: None,
            },
            error: None,
        }
    }

    #[test]
    fn missing_file_gives_an_empty_writable_result() {
        let dir = scratch_dir();
        let path = history_path(&dir);

        let loaded = load(&path);

        assert!(loaded.entries.is_empty());
        assert!(loaded.writable);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_file_is_renamed_and_counts_as_empty() {
        let dir = scratch_dir();
        let path = history_path(&dir);
        fs::write(&path, b"not json at all").unwrap();

        let loaded = load(&path);

        assert!(loaded.entries.is_empty());
        assert!(loaded.writable);
        assert!(!path.exists());
        assert!(path.with_file_name(CORRUPT_FILE).exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_unreadable_file_is_not_overwritten() {
        let dir = scratch_dir();
        let path = history_path(&dir);
        fs::write(&path, b"[]").unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&path, perms.clone()).unwrap();

        let blocked = fs::read_to_string(&path).is_err();
        let result = record(&path, sample_entry("a", 1));

        perms.set_mode(0o644);
        fs::set_permissions(&path, perms).unwrap();

        if blocked {
            assert!(result.is_ok());
            assert_eq!(fs::read_to_string(&path).unwrap(), "[]");
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn recording_an_existing_id_removes_the_old_one_and_adds_the_new_last() {
        let dir = scratch_dir();
        let path = history_path(&dir);
        record(&path, sample_entry("a", 1)).unwrap();
        record(&path, sample_entry("b", 2)).unwrap();
        record(&path, sample_entry("a", 3)).unwrap();

        let loaded = load(&path);

        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(loaded.entries[0].id, "b");
        assert_eq!(loaded.entries[1].id, "a");
        assert_eq!(loaded.entries[1].time, 3);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_51st_entry_drops_the_oldest_and_keeps_50() {
        let dir = scratch_dir();
        let path = history_path(&dir);
        for i in 0..51 {
            record(&path, sample_entry(&format!("id-{i}"), i64::from(i))).unwrap();
        }

        let loaded = load(&path);

        assert_eq!(loaded.entries.len(), MAX_HISTORY);
        assert_eq!(loaded.entries.first().unwrap().id, "id-1");
        assert_eq!(loaded.entries.last().unwrap().id, "id-50");
        fs::remove_dir_all(&dir).ok();
    }
}
