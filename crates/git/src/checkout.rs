use std::path::Path;

use flake_updater_contracts::status::Blocker;

use crate::GitError;
use crate::command::run_raw;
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
    let mut cmd = command(checkout, env);
    cmd.args(["status", "--porcelain=v1", "-z", "--untracked-files=no"]);
    let out = run(cmd, QUICK_TIMEOUT)?;
    let mut tokens = out.split('\0').filter(|entry| !entry.is_empty());
    let mut count = 0u32;
    let mut files = Vec::new();
    while let Some(entry) = tokens.next() {
        if entry.len() < 3 {
            continue;
        }
        count += 1;
        if files.len() < 20 {
            files.push(entry[3..].to_string());
        }
        let status = &entry[..2];
        if status.contains('R') || status.contains('C') {
            // A rename or copy carries the original path as a second NUL-terminated token.
            tokens.next();
        }
    }
    if count == 0 {
        Ok(None)
    } else {
        Ok(Some(Blocker::UncommittedChanges { count, files }))
    }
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
