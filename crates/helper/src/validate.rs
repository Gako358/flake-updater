//! Path and identifier checks from the helper threat model. Every function
//! here is pure or filesystem-read-only so both the service (fast reject,
//! before the dialog) and the runner (authoritative, after the dialog and
//! after pinning the GC root) can call the same checks.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

pub(crate) const STORE_PREFIX: &str = "/nix/store/";
const HASH_LEN: usize = 32;
const MAX_NAME_LEN: usize = 211;

/// `^/nix/store/[0-9a-df-np-sv-z]{32}-[0-9A-Za-z+._?=-]{1,211}$`. `store_prefix`
/// is always [`STORE_PREFIX`] in production; tests use a fake store under a
/// tempdir, since nothing can be created under the real `/nix/store`.
pub(crate) fn valid_toplevel_syntax(path: &str, store_prefix: &str) -> bool {
    let Some(rest) = path.strip_prefix(store_prefix) else {
        return false;
    };
    if rest.len() <= HASH_LEN + 1 {
        return false;
    }
    let (hash, rest) = rest.split_at(HASH_LEN);
    if !hash.bytes().all(is_hash_byte) {
        return false;
    }
    let Some(name) = rest.strip_prefix('-') else {
        return false;
    };
    !name.is_empty() && name.len() <= MAX_NAME_LEN && name.bytes().all(is_name_byte)
}

fn is_hash_byte(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'a'..=b'd' | b'f'..=b'n' | b'p'..=b's' | b'v'..=b'z')
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'_' | b'?' | b'=' | b'-')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rejected(pub String);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

const REQUIRED_ENTRIES: [&str; 4] = [
    "activate",
    "init-interface-version",
    "nixos-version",
    "system",
];

/// A directory owned by `required_owner` (uid 0 in production; the test
/// process's own uid in tests, since nothing in the sandbox can be chowned
/// to root) that contains the required NixOS toplevel entries and whose
/// `system` file matches `current_system_file` (`/run/current-system/system`
/// in production, injected in tests).
pub(crate) fn check_toplevel(
    path: &str,
    current_system_file: &Path,
    required_owner: u32,
    store_prefix: &str,
) -> Result<(), Rejected> {
    if !valid_toplevel_syntax(path, store_prefix) {
        return Err(Rejected("not a /nix/store toplevel path".to_string()));
    }
    let candidate = Path::new(path);
    let canonical = std::fs::canonicalize(candidate)
        .map_err(|error| Rejected(format!("cannot resolve the path: {error}")))?;
    if canonical != candidate {
        return Err(Rejected("the path is not canonical".to_string()));
    }
    let metadata = std::fs::metadata(candidate)
        .map_err(|error| Rejected(format!("cannot read the path: {error}")))?;
    if !metadata.is_dir() {
        return Err(Rejected("the path is not a directory".to_string()));
    }
    if metadata.uid() != required_owner {
        return Err(Rejected("the path is not owned by root".to_string()));
    }
    for entry in REQUIRED_ENTRIES {
        if !candidate.join(entry).exists() {
            return Err(Rejected(format!("the path is missing {entry}")));
        }
    }
    let switch = candidate.join("bin/switch-to-configuration");
    let switch_meta = std::fs::metadata(&switch)
        .map_err(|_| Rejected("the path is missing bin/switch-to-configuration".to_string()))?;
    if !switch_meta.is_file() || switch_meta.permissions().mode() & 0o111 == 0 {
        return Err(Rejected(
            "bin/switch-to-configuration is not an executable file".to_string(),
        ));
    }
    let system = std::fs::read_to_string(candidate.join("system"))
        .map_err(|error| Rejected(format!("cannot read the system file: {error}")))?;
    let running = std::fs::read_to_string(current_system_file)
        .map_err(|error| Rejected(format!("cannot read the running system: {error}")))?;
    if system.trim() != running.trim() {
        return Err(Rejected(
            "the path does not match the running system".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn valid_keep(keep: u32) -> bool {
    (flake_updater_contracts::generations::MIN_KEEP
        ..=flake_updater_contracts::generations::MAX_KEEP)
        .contains(&keep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const FAKE_HASH: &str = "0123456789abcdfghijklmnpqrsvwxyz";

    fn own_uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    /// A fake store directory under a tempdir, since nothing can be
    /// created under the real `/nix/store` in a sandbox or CI.
    struct FakeStore {
        dir: tempfile::TempDir,
    }

    impl FakeStore {
        fn new() -> Self {
            FakeStore {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn prefix(&self) -> String {
            format!("{}/", self.dir.path().join("store").display())
        }

        fn toplevel(&self, name: &str) -> std::path::PathBuf {
            let path = self
                .dir
                .path()
                .join("store")
                .join(format!("{FAKE_HASH}-{name}"));
            std::fs::create_dir_all(path.join("bin")).unwrap();
            for entry in REQUIRED_ENTRIES {
                std::fs::write(path.join(entry), "x").unwrap();
            }
            let switch = path.join("bin/switch-to-configuration");
            std::fs::write(&switch, "#!/bin/sh\n").unwrap();
            let mut perms = std::fs::metadata(&switch).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&switch, perms).unwrap();
            std::fs::write(path.join("system"), "x86_64-linux\n").unwrap();
            path
        }

        fn running_file(&self, content: &str) -> std::path::PathBuf {
            let path = self.dir.path().join("running-system");
            std::fs::write(&path, content).unwrap();
            path
        }
    }

    #[test]
    fn syntax_accepts_a_well_formed_store_path() {
        let path = format!("/nix/store/{FAKE_HASH}-nixos-system-host-1.2");
        assert!(valid_toplevel_syntax(&path, STORE_PREFIX));
    }

    #[test]
    fn syntax_rejects_wrong_hash_alphabet_missing_name_and_traversal() {
        assert!(!valid_toplevel_syntax(
            "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-x",
            STORE_PREFIX
        ));
        assert!(!valid_toplevel_syntax(
            &format!("/nix/store/{FAKE_HASH}-"),
            STORE_PREFIX
        ));
        assert!(!valid_toplevel_syntax("/nix/store/short-x", STORE_PREFIX));
        assert!(!valid_toplevel_syntax(
            &format!("/nix/store/{FAKE_HASH}-../etc"),
            STORE_PREFIX
        ));
        assert!(!valid_toplevel_syntax("relative/path", STORE_PREFIX));
    }

    #[test]
    fn check_toplevel_accepts_a_well_formed_fake_toplevel() {
        let store = FakeStore::new();
        let toplevel = store.toplevel("toplevel");
        let running = store.running_file("x86_64-linux\n");
        assert!(
            check_toplevel(
                toplevel.to_str().unwrap(),
                &running,
                own_uid(),
                &store.prefix()
            )
            .is_ok()
        );
    }

    #[test]
    fn check_toplevel_rejects_a_symlinked_toplevel() {
        let store = FakeStore::new();
        let toplevel = store.toplevel("real-toplevel");
        let running = store.running_file("x86_64-linux\n");
        let link = store.dir.path().join("store").join("link-toplevel");
        symlink(&toplevel, &link).unwrap();
        assert!(
            check_toplevel(link.to_str().unwrap(), &running, own_uid(), &store.prefix()).is_err()
        );
    }

    #[test]
    fn check_toplevel_rejects_a_path_not_owned_by_the_required_owner() {
        let store = FakeStore::new();
        let toplevel = store.toplevel("toplevel");
        let running = store.running_file("x86_64-linux\n");
        // Owned by the test's own uid, never 0 in the sandbox.
        assert!(std::fs::metadata(&toplevel).unwrap().uid() != 0);
        assert!(check_toplevel(toplevel.to_str().unwrap(), &running, 0, &store.prefix()).is_err());
    }

    #[test]
    fn check_toplevel_rejects_missing_required_entries() {
        let store = FakeStore::new();
        let toplevel = store
            .dir
            .path()
            .join("store")
            .join(format!("{FAKE_HASH}-incomplete"));
        std::fs::create_dir_all(toplevel.join("bin")).unwrap();
        let running = store.running_file("x86_64-linux\n");
        assert!(
            check_toplevel(
                toplevel.to_str().unwrap(),
                &running,
                own_uid(),
                &store.prefix()
            )
            .is_err()
        );
    }

    #[test]
    fn check_toplevel_rejects_a_non_executable_switch_script() {
        let store = FakeStore::new();
        let toplevel = store.toplevel("toplevel");
        let running = store.running_file("x86_64-linux\n");
        let switch = toplevel.join("bin/switch-to-configuration");
        let mut perms = std::fs::metadata(&switch).unwrap().permissions();
        perms.set_mode(0o644);
        std::fs::set_permissions(&switch, perms).unwrap();
        assert!(
            check_toplevel(
                toplevel.to_str().unwrap(),
                &running,
                own_uid(),
                &store.prefix()
            )
            .is_err()
        );
    }

    #[test]
    fn check_toplevel_rejects_a_mismatched_system_file() {
        let store = FakeStore::new();
        let toplevel = store.toplevel("toplevel");
        let running = store.running_file("aarch64-linux\n");
        assert!(
            check_toplevel(
                toplevel.to_str().unwrap(),
                &running,
                own_uid(),
                &store.prefix()
            )
            .is_err()
        );
    }

    #[test]
    fn valid_keep_enforces_the_contracts_bounds() {
        assert!(!valid_keep(1));
        assert!(valid_keep(2));
        assert!(valid_keep(99));
        assert!(!valid_keep(100));
    }
}
