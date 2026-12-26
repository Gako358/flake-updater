use std::path::Path;
use std::sync::Mutex;

use flake_updater_contracts::state::LocalChanges;
use flake_updater_contracts::status::Blocker;

use crate::GitError;
use crate::command::{error, run_raw};
use crate::mirror;
use crate::{QUICK_TIMEOUT, command, run};

/// Blockers in order: not_a_repository, wrong_branch, uncommitted_changes, unpushed_commits.
pub(crate) fn recheck_blockers(
    checkout: &Path,
    branch: &str,
    mirror_dir: &Path,
    tip: &str,
    env: &[(String, String)],
) -> Result<Option<Blocker>, GitError> {
    if let Some(blocker) = not_a_repository(checkout, env) {
        return Ok(Some(blocker));
    }
    if let Some(blocker) = wrong_branch(checkout, branch, env) {
        return Ok(Some(blocker));
    }
    if let Some(blocker) = uncommitted_changes(checkout, env)? {
        return Ok(Some(blocker));
    }
    if let Some(blocker) = unpushed_commits(checkout, mirror_dir, tip, env)? {
        return Ok(Some(blocker));
    }
    Ok(None)
}

fn not_a_repository(checkout: &Path, env: &[(String, String)]) -> Option<Blocker> {
    let mut cmd = command(checkout, env);
    cmd.args(["rev-parse", "--is-inside-work-tree"]);
    let inside = run(cmd, QUICK_TIMEOUT)
        .map(|out| out.trim() == "true")
        .unwrap_or(false);
    if inside {
        None
    } else {
        Some(Blocker::NotARepository {
            path: checkout.display().to_string(),
        })
    }
}

/// Detached HEAD is reported as `current: None`.
fn wrong_branch(checkout: &Path, branch: &str, env: &[(String, String)]) -> Option<Blocker> {
    let mut cmd = command(checkout, env);
    cmd.args(["symbolic-ref", "--quiet", "--short", "HEAD"]);
    let current = run(cmd, QUICK_TIMEOUT)
        .ok()
        .map(|out| out.trim().to_string())
        .filter(|name| !name.is_empty());
    if current.as_deref() == Some(branch) {
        None
    } else {
        Some(Blocker::WrongBranch {
            expected: branch.to_string(),
            current,
        })
    }
}

fn uncommitted_changes(
    checkout: &Path,
    env: &[(String, String)],
) -> Result<Option<Blocker>, GitError> {
    let entries = status_entries(checkout, "no", env)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let count = entries.len() as u32;
    let files = entries.into_iter().take(20).map(|(_, path)| path).collect();
    Ok(Some(Blocker::UncommittedChanges { count, files }))
}

pub(crate) fn head_commit(checkout: &Path, env: &[(String, String)]) -> Result<String, GitError> {
    let mut cmd = command(checkout, env);
    cmd.args(["rev-parse", "HEAD"]);
    Ok(run(cmd, QUICK_TIMEOUT)?.trim().to_string())
}

fn unpushed_commits(
    checkout: &Path,
    mirror_dir: &Path,
    tip: &str,
    env: &[(String, String)],
) -> Result<Option<Blocker>, GitError> {
    let head = head_commit(checkout, env)?;
    let anc_env = mirror::ancestry_env(Some(checkout), env)?;
    if mirror::is_ancestor(mirror_dir, &head, tip, &anc_env)? {
        return Ok(None);
    }
    let mut cmd = command(mirror_dir, &anc_env);
    cmd.args(["rev-list", "--count", &format!("{tip}..{head}")]);
    let count = run(cmd, QUICK_TIMEOUT)?.trim().parse().unwrap_or(0);
    Ok(Some(Blocker::UnpushedCommits { count }))
}

/// Fetches the target's objects from the local mirror into the checkout. The
/// refspec only updates a tracking ref when the checkout's own remote is the
/// same repository as the one the mirror fetched from.
pub(crate) fn fetch_into_checkout(
    checkout: &Path,
    mirror_dir: &Path,
    branch: &str,
    remote_override: &Option<String>,
    env: &[(String, String)],
) -> Result<(), GitError> {
    let refspec = match same_repository_remote_name(checkout, branch, remote_override, env)? {
        Some(name) => format!("+refs/remotes/origin/{branch}:refs/remotes/{name}/{branch}"),
        None => format!("+refs/remotes/origin/{branch}"),
    };
    let mut cmd = command(checkout, env);
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-write-fetch-head",
        "--no-auto-maintenance",
        "--no-recurse-submodules",
    ]);
    cmd.arg(mirror_dir);
    cmd.arg(&refspec);
    run(cmd, QUICK_TIMEOUT).map(|_| ())
}

fn same_repository_remote_name(
    checkout: &Path,
    branch: &str,
    remote_override: &Option<String>,
    env: &[(String, String)],
) -> Result<Option<String>, GitError> {
    let Some((name, own_url)) = mirror::checkout_default_remote(checkout, branch, env)? else {
        return Ok(None);
    };
    let used_url = remote_override.clone().unwrap_or_else(|| own_url.clone());
    if mirror::same_repository(&used_url, &own_url) {
        Ok(Some(name))
    } else {
        Ok(None)
    }
}

pub(crate) fn merge_ff_only(
    checkout: &Path,
    target: &str,
    env: &[(String, String)],
) -> Result<Option<Blocker>, GitError> {
    let mut cmd = command(checkout, env);
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "submodule.recurse=false",
        "merge",
        "--ff-only",
        "--no-autostash",
        "--no-stat",
        target,
    ]);
    let output = run_raw(cmd, QUICK_TIMEOUT)?;
    if output.status == Some(0) {
        Ok(None)
    } else {
        let message = if output.stderr.trim().is_empty() {
            "git merge failed".to_string()
        } else {
            output.stderr.trim().to_string()
        };
        Ok(Some(Blocker::MergeRefused { message }))
    }
}

/// Parses `git status --porcelain=v1 -z` output into `(XY, path)` pairs,
/// consuming the extra NUL-terminated original-path token that a rename or
/// copy carries.
fn status_entries(
    checkout: &Path,
    untracked: &str,
    env: &[(String, String)],
) -> Result<Vec<(String, String)>, GitError> {
    let mut cmd = command(checkout, env);
    cmd.args([
        "status",
        "--porcelain=v1",
        "-z",
        &format!("--untracked-files={untracked}"),
    ]);
    let out = run(cmd, QUICK_TIMEOUT)?;
    let mut tokens = out.split('\0').filter(|entry| !entry.is_empty());
    let mut entries = Vec::new();
    while let Some(entry) = tokens.next() {
        if entry.len() < 3 {
            continue;
        }
        let status = entry[..2].to_string();
        let path = entry[3..].to_string();
        if status.contains('R') || status.contains('C') {
            tokens.next();
        }
        entries.push((status, path));
    }
    Ok(entries)
}

/// `None` when there are neither uncommitted tracked edits nor unpushed
/// commits; untracked files alone never count as local changes.
pub(crate) fn local_changes(
    checkout: &Path,
    branch: &str,
    remote: &Option<String>,
    mirror_dir: &Path,
    env: &[(String, String)],
) -> Result<Option<LocalChanges>, GitError> {
    let entries = status_entries(checkout, "normal", env)?;
    let mut changed = 0u32;
    let mut untracked = 0u32;
    for (status, _) in &entries {
        if status == "??" {
            untracked += 1;
        } else {
            changed += 1;
        }
    }
    let unpushed = unpushed_count(checkout, branch, remote, mirror_dir, env)?;
    if changed == 0 && unpushed == 0 {
        return Ok(None);
    }
    let head = head_commit(checkout, env)?;
    let scratch = mirror_dir.with_file_name("local");
    let tree = working_tree(checkout, &scratch, env)?;
    Ok(Some(LocalChanges {
        head,
        tree,
        changed,
        unpushed,
        untracked,
    }))
}

/// Commits on `HEAD` that are on neither the mirror's remote tip nor the
/// checkout's own tracking ref. The own ref notices a manual push without a
/// fetch, but is left out when `HEAD` is itself a symbolic ref to it, since a
/// commit then moves the ref itself and would always look fully pushed.
fn unpushed_count(
    checkout: &Path,
    branch: &str,
    remote: &Option<String>,
    mirror_dir: &Path,
    env: &[(String, String)],
) -> Result<u32, GitError> {
    let tip = mirror::remote_tip(mirror_dir, branch, env).ok();

    let own_name = same_repository_remote_name(checkout, branch, remote, env)
        .ok()
        .flatten();
    let own_ref_name = own_name.map(|name| format!("refs/remotes/{name}/{branch}"));
    let head_is_own_ref = own_ref_name.as_deref().is_some_and(|own_ref_name| {
        let mut cmd = command(checkout, env);
        cmd.args(["symbolic-ref", "--quiet", "HEAD"]);
        run(cmd, QUICK_TIMEOUT)
            .map(|out| out.trim() == own_ref_name)
            .unwrap_or(false)
    });
    let own_ref = if head_is_own_ref {
        None
    } else {
        own_ref_name.and_then(|own_ref_name| {
            let mut cmd = command(checkout, env);
            cmd.args(["rev-parse", "--verify", "--quiet", &own_ref_name]);
            run(cmd, QUICK_TIMEOUT)
                .ok()
                .map(|out| out.trim().to_string())
        })
    };

    let mut excluded = Vec::new();
    if let Some(tip) = tip {
        excluded.push(tip);
    }
    if let Some(own_ref) = own_ref {
        excluded.push(own_ref);
    }
    if excluded.is_empty() {
        return Ok(0);
    }

    let anc_env = mirror::ancestry_env(Some(mirror_dir), env)?;
    let mut cmd = command(checkout, &anc_env);
    cmd.args(["rev-list", "--count", "HEAD", "--not"]);
    cmd.args(&excluded);
    Ok(run(cmd, QUICK_TIMEOUT)?.trim().parse().unwrap_or(0))
}

static TREE_LOCK: Mutex<()> = Mutex::new(());

/// Hashes the working tree the way `git commit` would, without writing to
/// the checkout: a scratch index copied from the real one (keeping its mtime,
/// so a change made right after a `git add` is still seen) and a scratch
/// object directory, with the checkout's real objects as a read-only
/// fallback. Hooks are disabled on both commands that touch the scratch
/// index. Serialised, since two inspections must not share one scratch
/// directory.
fn working_tree(
    checkout: &Path,
    scratch: &Path,
    env: &[(String, String)],
) -> Result<String, GitError> {
    let _guard = TREE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    if scratch.exists() {
        std::fs::remove_dir_all(scratch)
            .map_err(|e| error(format!("failed to remove the scratch directory: {e}")))?;
    }
    let objects_dir = scratch.join("objects");
    std::fs::create_dir_all(&objects_dir).map_err(|e| {
        error(format!(
            "failed to create the scratch object directory: {e}"
        ))
    })?;

    let result = (|| -> Result<String, GitError> {
        let index_path = mirror::git_path(checkout, "index", env)?;
        let modified = std::fs::metadata(&index_path)
            .and_then(|meta| meta.modified())
            .map_err(|e| error(format!("failed to read the index mtime: {e}")))?;
        let scratch_index = scratch.join("index");
        std::fs::copy(&index_path, &scratch_index)
            .map_err(|e| error(format!("failed to copy the index: {e}")))?;
        let file = std::fs::File::open(&scratch_index)
            .map_err(|e| error(format!("failed to open the scratch index: {e}")))?;
        file.set_modified(modified)
            .map_err(|e| error(format!("failed to set the scratch index mtime: {e}")))?;

        let mut scratch_env = mirror::ancestry_env(Some(checkout), env)?;
        scratch_env.push((
            "GIT_INDEX_FILE".to_string(),
            scratch_index.to_string_lossy().into_owned(),
        ));
        scratch_env.push((
            "GIT_OBJECT_DIRECTORY".to_string(),
            objects_dir.to_string_lossy().into_owned(),
        ));

        let mut add_cmd = command(checkout, &scratch_env);
        add_cmd.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.splitIndex=false",
            "add",
            "-u",
        ]);
        run(add_cmd, QUICK_TIMEOUT)?;

        let mut tree_cmd = command(checkout, &scratch_env);
        tree_cmd.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.splitIndex=false",
            "write-tree",
        ]);
        Ok(run(tree_cmd, QUICK_TIMEOUT)?.trim().to_string())
    })();

    let _ = std::fs::remove_dir_all(scratch);
    result
}
