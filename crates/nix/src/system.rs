use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use flake_updater_contracts::config::TargetKind;
use flake_updater_contracts::generations::{Generation, GenerationSet};
use flake_updater_contracts::state::ActivationRecord;
use flake_updater_contracts::status::RunningSystem;

use crate::{NixError, NixTools, run_nix};

const REVISION_SHORT_LEN: usize = 40;
const REVISION_LONG_LEN: usize = 64;

#[derive(Debug, Clone)]
pub struct SystemPaths {
    pub current_system: PathBuf,
    pub booted_system: PathBuf,
    pub home_profile: PathBuf,
    pub system_profile: PathBuf,
    pub rollback_root: PathBuf,
    pub home_rollback: PathBuf,
}

impl SystemPaths {
    pub fn detect(state_dir: &Path) -> SystemPaths {
        SystemPaths {
            current_system: PathBuf::from("/run/current-system"),
            booted_system: PathBuf::from("/run/booted-system"),
            home_profile: detect_home_profile(),
            system_profile: PathBuf::from("/nix/var/nix/profiles/system"),
            rollback_root: PathBuf::from("/nix/var/nix/gcroots/flake-updater-rollback"),
            home_rollback: state_dir.join("home").join("rollback.json"),
        }
    }
}

fn detect_home_profile() -> PathBuf {
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")));
    if let Some(state_home) = state_home {
        let candidate = state_home.join("nix/profiles/home-manager");
        if candidate.is_dir() {
            return candidate;
        }
    }
    let user = std::env::var("USER").unwrap_or_default();
    PathBuf::from(format!(
        "/nix/var/nix/profiles/per-user/{user}/home-manager"
    ))
}

fn profile_path(paths: &SystemPaths, kind: TargetKind) -> PathBuf {
    match kind {
        TargetKind::Nixos => paths.system_profile.clone(),
        TargetKind::HomeManager => paths.home_profile.clone(),
    }
}

fn canonical_string(path: &Path) -> Result<String, NixError> {
    fs::canonicalize(path)
        .map(|resolved| resolved.to_string_lossy().into_owned())
        .map_err(|error| NixError(format!("resolving {}: {error}", path.display())))
}

/// Lists `<profile>-<N>-link` next to the profile and reads each link. No
/// Nix call and no root, per "Reading the count".
pub fn generations(paths: &SystemPaths, kind: TargetKind) -> Result<GenerationSet, NixError> {
    let profile = profile_path(paths, kind);
    let dir = profile
        .parent()
        .ok_or_else(|| NixError(format!("{} has no parent directory", profile.display())))?;
    let prefix = profile
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| NixError(format!("{} has no file name", profile.display())))?
        .to_string();

    let entries = fs::read_dir(dir)
        .map_err(|error| NixError(format!("reading {}: {error}", dir.display())))?;

    let mut generations = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix(&format!("{prefix}-")) else {
            continue;
        };
        let Some(number_text) = rest.strip_suffix("-link") else {
            continue;
        };
        let Ok(number) = number_text.parse::<u32>() else {
            continue;
        };
        if let Ok(toplevel) = canonical_string(&entry.path()) {
            generations.push(Generation {
                number,
                toplevel,
                created: link_time(&entry.path()),
            });
        }
    }

    Ok(GenerationSet {
        generations,
        protected: protected_toplevels(paths, kind, &profile),
    })
}

fn protected_toplevels(paths: &SystemPaths, kind: TargetKind, profile: &Path) -> Vec<String> {
    let mut protected = Vec::new();
    if let Ok(current) = canonical_string(profile) {
        protected.push(current);
    }
    match kind {
        TargetKind::Nixos => {
            for path in [
                &paths.current_system,
                &paths.booted_system,
                &paths.rollback_root,
            ] {
                if let Ok(target) = canonical_string(path) {
                    protected.push(target);
                }
            }
        }
        TargetKind::HomeManager => {
            if let Some(toplevel) = home_rollback_toplevel(&paths.home_rollback) {
                protected.push(toplevel);
            }
        }
    }
    protected
}

fn home_rollback_toplevel(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("toplevel")?.as_str().map(str::to_string)
}

pub fn needs_restart(paths: &SystemPaths, toplevel: &Path) -> bool {
    if !paths.booted_system.exists() {
        return false;
    }
    ["kernel", "initrd", "kernel-modules"]
        .into_iter()
        .any(|component| {
            let target = canonical_string(&toplevel.join(component)).ok();
            let booted = canonical_string(&paths.booted_system.join(component)).ok();
            target != booted
        })
}

pub fn restart_required(paths: &SystemPaths) -> bool {
    needs_restart(paths, &paths.current_system)
}

pub fn profile_toplevel(paths: &SystemPaths, kind: TargetKind) -> Option<String> {
    canonical_string(&profile_path(paths, kind)).ok()
}

/// Mtime of the profile's generation link itself, not of what it points to.
pub fn built_at(paths: &SystemPaths, kind: TargetKind) -> Option<i64> {
    let profile = profile_path(paths, kind);
    let link_target = fs::read_link(&profile).ok()?;
    let link_path = if link_target.is_absolute() {
        link_target
    } else {
        profile.parent()?.join(link_target)
    };
    link_time(&link_path)
}

fn link_time(link: &Path) -> Option<i64> {
    let modified = fs::symlink_metadata(link).ok()?.modified().ok()?;
    let seconds = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    i64::try_from(seconds).ok()
}

pub fn running_system(
    paths: &SystemPaths,
    kind: TargetKind,
    activations: &[ActivationRecord],
) -> Result<RunningSystem, NixError> {
    let toplevel = match kind {
        TargetKind::Nixos => canonical_string(&paths.current_system)?,
        TargetKind::HomeManager => canonical_string(&paths.home_profile)?,
    };

    let raw = match kind {
        TargetKind::Nixos => nixos_configuration_revision(&toplevel),
        TargetKind::HomeManager => home_manager_revision(&toplevel),
    };
    let parsed = raw.as_deref().and_then(parse_revision);

    if let Some((revision, false)) = &parsed {
        return Ok(RunningSystem {
            toplevel,
            revision: Some(revision.clone()),
            dirty: false,
        });
    }
    if let Some(record) = activations
        .iter()
        .rev()
        .find(|record| record.toplevel == toplevel)
    {
        return Ok(RunningSystem {
            toplevel,
            revision: Some(record.revision.clone()),
            dirty: false,
        });
    }
    if let Some((revision, true)) = parsed {
        return Ok(RunningSystem {
            toplevel,
            revision: Some(revision),
            dirty: true,
        });
    }
    Ok(RunningSystem {
        toplevel,
        revision: None,
        dirty: false,
    })
}

fn nixos_configuration_revision(toplevel: &str) -> Option<String> {
    let binary = Path::new(toplevel).join("sw/bin/nixos-version");
    let output = Command::new(binary).arg("--json").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    value
        .get("configurationRevision")?
        .as_str()
        .map(str::to_string)
}

fn home_manager_revision(toplevel: &str) -> Option<String> {
    let text = fs::read_to_string(Path::new(toplevel).join("flake-updater-revision")).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// `^[0-9a-f]{40}([0-9a-f]{24})?(-dirty)?$`, with `-dirty` moved into the
/// returned flag.
fn parse_revision(raw: &str) -> Option<(String, bool)> {
    let (hex, dirty) = match raw.strip_suffix("-dirty") {
        Some(hex) => (hex, true),
        None => (raw, false),
    };
    if !matches!(hex.len(), REVISION_SHORT_LEN | REVISION_LONG_LEN) {
        return None;
    }
    if !hex
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    Some((hex.to_string(), dirty))
}

pub fn configurations(
    tools: &NixTools,
    flake_url: &str,
    kind: TargetKind,
) -> Result<Vec<String>, NixError> {
    let attribute = match kind {
        TargetKind::Nixos => "nixosConfigurations",
        TargetKind::HomeManager => "homeConfigurations",
    };
    let target = format!("{flake_url}#{attribute}");
    let output = run_nix(
        tools,
        &[
            "eval",
            "--json",
            "--apply",
            "builtins.attrNames",
            target.as_str(),
        ],
    )?;
    serde_json::from_str(&output)
        .map_err(|error| NixError(format!("parsing configuration names: {error}")))
}

/// Store path of the source tree, from `nix flake metadata --json`'s
/// `path` field.
pub fn source_path(tools: &NixTools, flake_url: &str) -> Result<String, NixError> {
    let output = run_nix(tools, &["flake", "metadata", "--json", flake_url])?;
    let value: serde_json::Value = serde_json::from_str(&output)
        .map_err(|error| NixError(format!("parsing flake metadata: {error}")))?;
    value
        .get("path")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| NixError("flake metadata has no path".to_string()))
}

pub fn in_closure(
    tools: &NixTools,
    toplevel: &str,
    paths: &[String],
) -> Result<Vec<bool>, NixError> {
    let output = run_nix(tools, &["path-info", "-r", toplevel])?;
    let closure: std::collections::HashSet<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    Ok(paths
        .iter()
        .map(|path| closure.contains(path.as_str()))
        .collect())
}

/// Evaluates `<installable>.outPath`, never building it.
pub fn out_path(tools: &NixTools, installable: &str) -> Result<String, NixError> {
    let expr = format!("{installable}.outPath");
    run_nix(tools, &["eval", "--raw", expr.as_str()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_revision_accepts_the_short_and_long_hex_forms() {
        let short = "a".repeat(40);
        let long = "b".repeat(64);
        assert_eq!(parse_revision(&short), Some((short.clone(), false)));
        assert_eq!(parse_revision(&long), Some((long.clone(), false)));
    }

    #[test]
    fn parse_revision_moves_the_dirty_suffix_into_the_flag() {
        let revision = "c".repeat(40);
        let dirty = format!("{revision}-dirty");
        assert_eq!(parse_revision(&dirty), Some((revision, true)));
    }

    #[test]
    fn parse_revision_rejects_wrong_length_or_uppercase() {
        assert_eq!(parse_revision("abc"), None);
        assert_eq!(parse_revision(&"A".repeat(40)), None);
        assert_eq!(parse_revision(&"a".repeat(41)), None);
    }
}
