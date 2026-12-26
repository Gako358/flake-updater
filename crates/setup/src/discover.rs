use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flake_updater_contracts::config::{Config, TargetKind};
use flake_updater_git::{command, run};

/// Places to search from, injected so tests never touch the real home or `/etc/nixos`.
pub struct Places {
    pub home: PathBuf,
    pub etc_nixos: PathBuf,
}

const MAX_RESULTS: usize = 8;
const MAX_VISITED: usize = 5000;
const MAX_DURATION: Duration = Duration::from_secs(5);
const GREP_TIMEOUT: Duration = Duration::from_secs(10);

/// Best-first names this computer is expected to use, per the "Searching for the folder" rules.
pub fn default_names(config: &Config) -> Vec<String> {
    match config.kind {
        TargetKind::Nixos => {
            let name = config
                .host_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(kernel_host_name);
            vec![name]
        }
        TargetKind::HomeManager => {
            let host = kernel_host_name();
            let user = current_user();
            vec![format!("{user}@{host}"), user]
        }
    }
}

fn kernel_host_name() -> String {
    let raw = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let trimmed = raw.trim();
    trimmed.split('.').next().unwrap_or(trimmed).to_string()
}

fn current_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_default()
}

pub fn find_folders(places: &Places, kind: TargetKind, names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut found: Vec<(PathBuf, usize)> = Vec::new();

    for place in fixed_places(places) {
        check_candidate(
            &place,
            depth_below(&places.home, &place),
            kind,
            &mut seen,
            &mut found,
        );
    }

    let deadline = Instant::now() + MAX_DURATION;
    let mut visited = 0usize;
    walk(
        &places.home,
        0,
        kind,
        &mut seen,
        &mut found,
        &mut visited,
        deadline,
    );

    found.sort_by_key(|entry| sort_key(entry, names));
    found
        .into_iter()
        .take(MAX_RESULTS)
        .map(|(path, _)| path.to_string_lossy().into_owned())
        .collect()
}

fn fixed_places(places: &Places) -> Vec<PathBuf> {
    vec![
        places.etc_nixos.clone(),
        places.home.join(".config/nixos"),
        places.home.join(".config/home-manager"),
        places.home.join(".config/nixpkgs"),
        places.home.join("nixos"),
        places.home.join(".nixos"),
        places.home.join("nixos-config"),
        places.home.join("nix-config"),
        places.home.join("nix"),
        places.home.join("dotfiles"),
        places.home.join(".dotfiles"),
        places.home.join(".config/dotfiles"),
        places.home.join("flake"),
    ]
}

fn depth_below(home: &Path, path: &Path) -> usize {
    path.strip_prefix(home)
        .map(|rest| rest.components().count())
        .unwrap_or(0)
}

fn sort_key(entry: &(PathBuf, usize), names: &[String]) -> (bool, usize, PathBuf) {
    (!mentions_name(&entry.0, names), entry.1, entry.0.clone())
}

fn mentions_name(path: &Path, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let text = path.to_string_lossy();
    names
        .iter()
        .any(|name| !name.is_empty() && text.contains(name.as_str()))
}

fn walk(
    base: &Path,
    depth: usize,
    kind: TargetKind,
    seen: &mut HashSet<PathBuf>,
    found: &mut Vec<(PathBuf, usize)>,
    visited: &mut usize,
    deadline: Instant,
) {
    if depth >= 3 {
        return;
    }
    let entries = match std::fs::read_dir(base) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if *visited >= MAX_VISITED || Instant::now() >= deadline {
            return;
        }
        *visited += 1;

        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" || name == "target" {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }

        let path = entry.path();
        let new_depth = depth + 1;
        let is_repository = path.join(".git").exists();
        check_candidate(&path, new_depth, kind, seen, found);
        if is_repository {
            continue;
        }
        walk(&path, new_depth, kind, seen, found, visited, deadline);
    }
}

fn check_candidate(
    path: &Path,
    depth: usize,
    kind: TargetKind,
    seen: &mut HashSet<PathBuf>,
    found: &mut Vec<(PathBuf, usize)>,
) {
    let canonical = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(_) => return,
    };
    if !seen.insert(canonical.clone()) {
        return;
    }
    if !canonical.is_dir() {
        return;
    }
    if counts(&canonical, kind) {
        found.push((canonical, depth));
    }
}

fn counts(dir: &Path, kind: TargetKind) -> bool {
    if !dir.join("flake.nix").is_file() {
        return false;
    }
    if !dir.join(".git").exists() {
        return false;
    }
    if is_root_owned(dir) {
        return true;
    }
    grep_configurations(dir, kind)
}

fn is_root_owned(dir: &Path) -> bool {
    std::fs::metadata(dir)
        .map(|meta| meta.uid() == 0)
        .unwrap_or(false)
}

fn grep_configurations(dir: &Path, kind: TargetKind) -> bool {
    let attribute = match kind {
        TargetKind::Nixos => "nixosConfigurations",
        TargetKind::HomeManager => "homeConfigurations",
    };
    let env = [("GIT_NO_LAZY_FETCH".to_string(), "1".to_string())];
    let mut cmd = command(dir, &env);
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "grep",
        "-q",
        "-F",
        attribute,
        "HEAD",
        "--",
        "*.nix",
    ]);
    run(cmd, GREP_TIMEOUT).is_ok()
}
