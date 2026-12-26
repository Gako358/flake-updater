//! The state store: atomic persistence of `State` to `state.json`, and the
//! layout of the daemon's state directory.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use flake_updater_contracts::state::State;

pub const STATE_FILE: &str = "state.json";
pub const CORRUPT_FILE: &str = "state.json.corrupt";
pub const MIRROR_DIR: &str = "mirror";
pub const PENDING_BUILD_FILE: &str = "pending-build";
pub const HOME_DIR: &str = "home";

/// `${XDG_STATE_HOME:-~/.local/state}/flake-updater`.
pub fn resolve_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_STATE_HOME")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("flake-updater");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("flake-updater")
}

/// Creates the state directory (mode 0700) and its fixed subdirectories.
pub fn ensure_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    set_private(dir)?;
    fs::create_dir_all(mirror_dir(dir))?;
    fs::create_dir_all(home_dir(dir))?;
    Ok(())
}

#[cfg(unix)]
fn set_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_private(_dir: &Path) -> io::Result<()> {
    Ok(())
}

pub fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_FILE)
}

pub fn mirror_dir(dir: &Path) -> PathBuf {
    dir.join(MIRROR_DIR)
}

pub fn pending_build_path(dir: &Path) -> PathBuf {
    dir.join(PENDING_BUILD_FILE)
}

pub fn home_dir(dir: &Path) -> PathBuf {
    dir.join(HOME_DIR)
}

/// Loads `State` from `path`. A missing file gives defaults. An unreadable
/// file is renamed to `state.json.corrupt` and defaults are used.
pub fn load(path: &Path) -> State {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return State::default(),
    };
    match serde_json::from_str(&text) {
        Ok(state) => state,
        Err(_) => {
            let _ = fs::rename(path, path.with_file_name(CORRUPT_FILE));
            State::default()
        }
    }
}

/// Writes `data` to `path` by temp file, fsync and rename, so a reader
/// never observes a partial write. Shared with `history::record`.
pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Writes `state` to `path` by temp file, fsync and rename, so a reader
/// never observes a partial write.
pub fn save(path: &Path, state: &State) -> io::Result<()> {
    let data = serde_json::to_vec(state)?;
    atomic_write(path, &data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flake_updater_contracts::config::Selection;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn scratch_dir() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "flake-updater-store-test-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = scratch_dir();
        let path = state_path(&dir);
        assert_eq!(load(&path), State::default());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_file_is_renamed_and_defaults_are_used() {
        let dir = scratch_dir();
        let path = state_path(&dir);
        fs::write(&path, b"not json at all").unwrap();

        let loaded = load(&path);

        assert_eq!(loaded, State::default());
        assert!(!path.exists());
        assert!(path.with_file_name(CORRUPT_FILE).exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn selection_survives_save_and_load() {
        let dir = scratch_dir();
        let path = state_path(&dir);
        let state = State {
            selection: Some(Selection {
                checkout: None,
                remote: Some("https://example.invalid/repo.git".to_string()),
                branch: "main".to_string(),
                flake_dir: None,
                configuration: "host".to_string(),
                preset: false,
            }),
            ..State::default()
        };

        save(&path, &state).unwrap();
        let reloaded = load(&path);

        assert_eq!(reloaded.selection, state.selection);
        assert!(!path.with_extension("json.tmp").exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_is_atomic_from_a_reader_point_of_view() {
        let dir = scratch_dir();
        let path = state_path(&dir);
        let first = State::default();
        save(&path, &first).unwrap();

        let second = State {
            next_check: 123,
            ..State::default()
        };
        save(&path, &second).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.next_check, 123);
        fs::remove_dir_all(&dir).ok();
    }
}
