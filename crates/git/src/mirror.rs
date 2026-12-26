use std::path::{Path, PathBuf};

use flake_updater_contracts::status::{Commit, Relation};

use crate::GitError;
use crate::command::{error, run_raw};
use crate::{FETCH_TIMEOUT, QUICK_TIMEOUT, command, run};

pub(crate) fn ensure_mirror(mirror_dir: &Path, env: &[(String, String)]) -> Result<(), GitError> {
    if mirror_dir.join(".git").is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(mirror_dir)
        .map_err(|e| error(format!("failed to create mirror directory: {e}")))?;
    let mut cmd = command(mirror_dir, env);
    cmd.args(["init", "--quiet"]);
    run(cmd, QUICK_TIMEOUT).map(|_| ())
}

pub(crate) fn fetch_mirror(
    mirror_dir: &Path,
    url: &str,
    refspec: &str,
    env: &[(String, String)],
) -> Result<(), GitError> {
    let mut cmd = command(mirror_dir, env);
    cmd.args([
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-recurse-submodules",
        "--",
    ]);
    cmd.arg(url);
    cmd.arg(refspec);
    run(cmd, FETCH_TIMEOUT).map(|_| ())
}

pub(crate) fn remote_tip(
    mirror_dir: &Path,
    branch: &str,
    env: &[(String, String)],
) -> Result<String, GitError> {
    let mut cmd = command(mirror_dir, env);
    cmd.args(["rev-parse", &format!("refs/remotes/origin/{branch}")]);
    Ok(run(cmd, QUICK_TIMEOUT)?.trim().to_string())
}

const REMOTE_URL_KEY: &str = "flake-updater.remote-url";

/// Remote URL rule: `selection.remote`, else the checkout's `branch.<branch>.remote`,
/// else `origin`, else the only remote, else the mirror's last known remote URL.
/// The last tier only applies when the checkout was moved, deleted or is no
/// longer a repository: a valid checkout that merely has no remote configured
/// still gives the normal "no remote" error, rather than comparing against
/// whatever a previous, unrelated checkout happened to leave behind.
pub(crate) fn resolve_remote_url(
    mirror_dir: &Path,
    checkout: Option<&Path>,
    remote_override: Option<&str>,
    branch: &str,
    env: &[(String, String)],
) -> Result<String, GitError> {
    if let Some(url) = remote_override {
        return Ok(url.to_string());
    }
    let no_remote = || error("this repository has no remote, so there is nothing to compare with");
    match checkout.map(|checkout| checkout_default_remote(checkout, branch, env)) {
        Some(Ok(Some((_, url)))) => Ok(url),
        Some(Ok(None)) => Err(no_remote()),
        Some(Err(_)) | None => stored_remote_url(mirror_dir, env).ok_or_else(no_remote),
    }
}

pub(crate) fn store_remote_url(
    mirror_dir: &Path,
    url: &str,
    env: &[(String, String)],
) -> Result<(), GitError> {
    let mut cmd = command(mirror_dir, env);
    cmd.args(["config", "--local", REMOTE_URL_KEY, url]);
    run(cmd, QUICK_TIMEOUT).map(|_| ())
}

fn stored_remote_url(mirror_dir: &Path, env: &[(String, String)]) -> Option<String> {
    let mut cmd = command(mirror_dir, env);
    cmd.args(["config", "--get", REMOTE_URL_KEY]);
    let url = run(cmd, QUICK_TIMEOUT).ok()?;
    let url = url.trim();
    if url.is_empty() {
        None
    } else {
        Some(url.to_string())
    }
}

/// The checkout's own remote, ignoring any override: `branch.<branch>.remote`,
/// else `origin`, else the only remote.
pub(crate) fn checkout_default_remote(
    checkout: &Path,
    branch: &str,
    env: &[(String, String)],
) -> Result<Option<(String, String)>, GitError> {
    if let Some(name) = branch_remote_name(checkout, branch, env)
        && let Some(url) = remote_url(checkout, &name, env)
    {
        return Ok(Some((name, url)));
    }
    if let Some(url) = remote_url(checkout, "origin", env) {
        return Ok(Some(("origin".to_string(), url)));
    }
    let remotes = list_remotes(checkout, env)?;
    if let [only] = remotes.as_slice()
        && let Some(url) = remote_url(checkout, only, env)
    {
        return Ok(Some((only.clone(), url)));
    }
    Ok(None)
}

fn branch_remote_name(checkout: &Path, branch: &str, env: &[(String, String)]) -> Option<String> {
    let mut cmd = command(checkout, env);
    cmd.args(["config", "--get", &format!("branch.{branch}.remote")]);
    let name = run(cmd, QUICK_TIMEOUT).ok()?;
    let name = name.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

fn remote_url(checkout: &Path, name: &str, env: &[(String, String)]) -> Option<String> {
    let mut cmd = command(checkout, env);
    cmd.args(["config", "--get", &format!("remote.{name}.url")]);
    let url = run(cmd, QUICK_TIMEOUT).ok()?;
    let url = url.trim();
    if url.is_empty() {
        None
    } else {
        Some(url.to_string())
    }
}

fn list_remotes(checkout: &Path, env: &[(String, String)]) -> Result<Vec<String>, GitError> {
    let mut cmd = command(checkout, env);
    cmd.args(["remote"]);
    let out = run(cmd, QUICK_TIMEOUT)?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// Same host and path, ignoring scheme, user, port and a trailing `.git`.
pub(crate) fn same_repository(a: &str, b: &str) -> bool {
    normalize_repository(a) == normalize_repository(b)
}

fn normalize_repository(url: &str) -> (String, String) {
    let (authority, path) = if let Some((_, rest)) = url.split_once("://") {
        rest.split_once('/').unwrap_or((rest, ""))
    } else if let Some(idx) = url.find(':') {
        (&url[..idx], &url[idx + 1..])
    } else {
        (url, "")
    };
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or(authority)
        .split(':')
        .next()
        .unwrap_or(authority)
        .to_lowercase();
    let path = path
        .trim_start_matches('/')
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_string();
    (host, path)
}

/// `https://<host>/<path>` for an ssh or scp-style URL without an explicit port, else `None`.
pub(crate) fn https_fallback(url: &str) -> Option<String> {
    if let Some(rest) = url.strip_prefix("ssh://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next().unwrap_or(authority);
        if host.contains(':') {
            return None;
        }
        Some(format!("https://{host}/{path}"))
    } else if !url.contains("://") && url.contains(':') {
        let (authority, path) = url.split_once(':')?;
        if authority.is_empty() || authority.contains('/') {
            return None;
        }
        let host = authority.rsplit('@').next().unwrap_or(authority);
        Some(format!("https://{host}/{path}"))
    } else {
        None
    }
}

/// Env with `GIT_ALTERNATE_OBJECT_DIRECTORIES` added for the checkout's objects,
/// so ancestry checks on the mirror can also see commits that only exist there.
/// A checkout that was moved, deleted or is no longer a repository is simply
/// skipped rather than failing the whole lookup.
pub(crate) fn ancestry_env(
    checkout: Option<&Path>,
    base_env: &[(String, String)],
) -> Result<Vec<(String, String)>, GitError> {
    let mut env = base_env.to_vec();
    if let Some(checkout) = checkout
        && let Ok(dir) = git_path(checkout, "objects", base_env)
    {
        env.push((
            "GIT_ALTERNATE_OBJECT_DIRECTORIES".to_string(),
            dir.to_string_lossy().into_owned(),
        ));
    }
    Ok(env)
}

/// Resolves a path reported by `git rev-parse --git-path <name>` (e.g. `objects`,
/// `index`) against `checkout`, in case it comes back relative.
pub(crate) fn git_path(
    checkout: &Path,
    name: &str,
    env: &[(String, String)],
) -> Result<PathBuf, GitError> {
    let mut cmd = command(checkout, env);
    cmd.args(["rev-parse", "--git-path", name]);
    let rel = run(cmd, QUICK_TIMEOUT)?;
    let rel = rel.trim();
    let path = Path::new(rel);
    Ok(if path.is_absolute() {
        path.to_path_buf()
    } else {
        checkout.join(path)
    })
}

/// Finds the commit among `revision`'s and `tip`'s history (bounded to 200,
/// excluding `revision`'s own parents) whose tree equals `tree`. Prefers a
/// match other than `revision` itself, falling back to it.
pub(crate) fn commit_with_tree(
    mirror_dir: &Path,
    checkout: Option<&Path>,
    revision: &str,
    tip: &str,
    tree: &str,
    env: &[(String, String)],
) -> Result<Option<String>, GitError> {
    let env = ancestry_env(checkout, env)?;
    let mut cmd = command(mirror_dir, &env);
    cmd.args([
        "log",
        "--max-count=200",
        "--format=%H%x1f%T",
        revision,
        tip,
        "--not",
        &format!("{revision}^@"),
    ]);
    let out = run(cmd, QUICK_TIMEOUT)?;
    let mut fallback = None;
    for line in out.lines() {
        let mut parts = line.splitn(2, '\u{1f}');
        let Some(commit) = parts.next() else {
            continue;
        };
        let Some(found_tree) = parts.next() else {
            continue;
        };
        if found_tree.trim() != tree {
            continue;
        }
        if commit == revision {
            fallback = Some(commit.to_string());
        } else {
            return Ok(Some(commit.to_string()));
        }
    }
    Ok(fallback)
}

pub(crate) fn is_ancestor(
    mirror_dir: &Path,
    ancestor: &str,
    descendant: &str,
    env: &[(String, String)],
) -> Result<bool, GitError> {
    let mut cmd = command(mirror_dir, env);
    cmd.args(["merge-base", "--is-ancestor", ancestor, descendant]);
    let output = run_raw(cmd, QUICK_TIMEOUT)?;
    match output.status {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(error(if output.stderr.trim().is_empty() {
            "git merge-base failed".to_string()
        } else {
            output.stderr.trim().to_string()
        })),
    }
}

fn commit_range(
    mirror_dir: &Path,
    from: &str,
    to: &str,
    env: &[(String, String)],
) -> Result<(Vec<Commit>, u32), GitError> {
    let range = format!("{from}..{to}");
    let mut log_cmd = command(mirror_dir, env);
    log_cmd.args([
        "log",
        "-z",
        "--format=%H%x1f%s%x1f%an%x1f%ct",
        "--max-count=200",
        &range,
    ]);
    let log = run(log_cmd, QUICK_TIMEOUT)?;
    let commits = parse_commits(&log);
    let mut count_cmd = command(mirror_dir, env);
    count_cmd.args(["rev-list", "--count", &range]);
    let total: u32 = run(count_cmd, QUICK_TIMEOUT)?
        .trim()
        .parse()
        .unwrap_or(commits.len() as u32);
    Ok((commits, total))
}

fn parse_commits(text: &str) -> Vec<Commit> {
    text.split('\0')
        .filter(|record| !record.is_empty())
        .filter_map(|record| {
            let mut parts = record.splitn(4, '\u{1f}');
            Some(Commit {
                id: parts.next()?.to_string(),
                subject: parts.next()?.to_string(),
                author: parts.next()?.to_string(),
                time: parts.next()?.trim().parse().ok()?,
            })
        })
        .collect()
}

/// Walks first-parent commits from `r` to their merge base with `x`, newest first,
/// looking for the squashed- or rebased-merge commit that already contains `x`.
fn squash_find(
    mirror_dir: &Path,
    r: &str,
    x: &str,
    env: &[(String, String)],
) -> Result<Option<String>, GitError> {
    let mut base_cmd = command(mirror_dir, env);
    base_cmd.args(["merge-base", r, x]);
    let base = match run(base_cmd, QUICK_TIMEOUT) {
        Ok(base) => base.trim().to_string(),
        Err(_) => return Ok(None),
    };
    let range = format!("{base}..{r}");
    let mut list_cmd = command(mirror_dir, env);
    list_cmd.args(["rev-list", "--first-parent", "--max-count=50", &range]);
    let list = run(list_cmd, QUICK_TIMEOUT)?;
    for candidate in list.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let mut cmd = command(mirror_dir, env);
        cmd.args(["merge-tree", "--write-tree", candidate, x]);
        let output = run_raw(cmd, QUICK_TIMEOUT)?;
        if output.status != Some(0) {
            continue;
        }
        let written_tree = output.stdout.lines().next().unwrap_or("").trim();
        let mut tree_cmd = command(mirror_dir, env);
        tree_cmd.args(["rev-parse", &format!("{candidate}^{{tree}}")]);
        let own_tree = run(tree_cmd, QUICK_TIMEOUT)?;
        if written_tree == own_tree.trim() {
            return Ok(Some(candidate.to_string()));
        }
    }
    Ok(None)
}

pub(crate) fn classify(
    mirror_dir: &Path,
    checkout: Option<&Path>,
    x: &str,
    r: &str,
    env: &[(String, String)],
) -> Result<(Relation, Vec<Commit>, u32), GitError> {
    let env = ancestry_env(checkout, env)?;
    let r_ancestor_of_x = is_ancestor(mirror_dir, r, x, &env);
    if matches!(r_ancestor_of_x, Ok(true)) {
        return Ok((Relation::UpToDate, Vec::new(), 0));
    }
    let x_ancestor_of_r = is_ancestor(mirror_dir, x, r, &env);
    if matches!(x_ancestor_of_r, Ok(true)) {
        let (commits, total) = commit_range(mirror_dir, x, r, &env)?;
        return Ok((Relation::Behind, commits, total));
    }
    if r_ancestor_of_x.is_err() && x_ancestor_of_r.is_err() {
        return Ok((Relation::UnknownCommit, Vec::new(), 0));
    }
    match squash_find(mirror_dir, r, x, &env)? {
        Some(c) if c == r => Ok((Relation::UpToDate, Vec::new(), 0)),
        Some(c) => {
            let (commits, total) = commit_range(mirror_dir, &c, r, &env)?;
            Ok((Relation::Behind, commits, total))
        }
        None => Ok((Relation::Diverged, Vec::new(), 0)),
    }
}

pub(crate) fn first_parent_chain(
    repo_dir: &Path,
    start: &str,
    max: usize,
    env: &[(String, String)],
) -> Result<Vec<(String, i64)>, GitError> {
    let mut cmd = command(repo_dir, env);
    cmd.args([
        "log",
        "--first-parent",
        &format!("--max-count={max}"),
        "--format=%H%x1f%ct",
        start,
    ]);
    let out = run(cmd, QUICK_TIMEOUT)?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(2, '\u{1f}');
            let id = parts.next()?.to_string();
            let time: i64 = parts.next()?.trim().parse().ok()?;
            Some((id, time))
        })
        .collect())
}

/// With only a remote: the first commit after `built_at`, then older first
/// parents of the tip.
pub(crate) fn remote_candidates(
    mirror_dir: &Path,
    branch: &str,
    built_at: Option<i64>,
    env: &[(String, String)],
) -> Result<Vec<String>, GitError> {
    let tip = remote_tip(mirror_dir, branch, env)?;
    let chain = first_parent_chain(mirror_dir, &tip, 50, env)?;
    let mut result = Vec::new();
    if let Some(built) = built_at
        && let Some((id, _)) = chain.iter().rev().find(|(_, time)| *time > built)
    {
        result.push(id.clone());
    }
    for (id, _) in &chain {
        if result.len() >= 10 {
            break;
        }
        if !result.contains(id) {
            result.push(id.clone());
        }
    }
    result.truncate(10);
    Ok(result)
}

fn head_reflog(repo_dir: &Path, env: &[(String, String)]) -> Result<Vec<(String, i64)>, GitError> {
    let mut cmd = command(repo_dir, env);
    cmd.args(["log", "-g", "--date=unix", "--format=%H%x1f%gd", "HEAD"]);
    let out = run(cmd, QUICK_TIMEOUT)?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(2, '\u{1f}');
            let id = parts.next()?.to_string();
            let selector = parts.next()?;
            let time_str = selector.split('{').nth(1)?.trim_end_matches('}');
            let time: i64 = time_str.parse().ok()?;
            Some((id, time))
        })
        .collect())
}

/// With a checkout: the first `HEAD` reflog entry after `built_at`, the newest
/// one at or before it, `HEAD`, then its first parents.
pub(crate) fn checkout_candidates(
    checkout: &Path,
    built_at: Option<i64>,
    env: &[(String, String)],
) -> Result<Vec<String>, GitError> {
    let mut result = Vec::new();
    if let Some(built) = built_at {
        let reflog = head_reflog(checkout, env)?;
        if let Some((id, _)) = reflog.iter().rev().find(|(_, time)| *time > built) {
            result.push(id.clone());
        }
        if let Some((id, _)) = reflog.iter().find(|(_, time)| *time <= built) {
            result.push(id.clone());
        }
    }
    let chain = first_parent_chain(checkout, "HEAD", 50, env)?;
    for (id, _) in &chain {
        if result.len() >= 10 {
            break;
        }
        if !result.contains(id) {
            result.push(id.clone());
        }
    }
    result.truncate(10);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_fallback_derives_from_ssh_scheme_url_without_a_port() {
        assert_eq!(
            https_fallback("ssh://git@example.com/owner/repo.git"),
            Some("https://example.com/owner/repo.git".to_string())
        );
    }

    #[test]
    fn https_fallback_derives_from_scp_style_url() {
        assert_eq!(
            https_fallback("git@example.com:owner/repo.git"),
            Some("https://example.com/owner/repo.git".to_string())
        );
    }

    #[test]
    fn https_fallback_skips_ssh_scheme_url_with_an_explicit_port() {
        assert_eq!(
            https_fallback("ssh://git@example.com:2222/owner/repo.git"),
            None
        );
    }

    #[test]
    fn https_fallback_skips_urls_that_are_already_http_or_a_local_path() {
        assert_eq!(https_fallback("https://example.com/owner/repo.git"), None);
        assert_eq!(https_fallback("/home/user/repo"), None);
        assert_eq!(https_fallback("file:///home/user/repo"), None);
    }

    #[test]
    fn same_repository_ignores_scheme_user_port_and_dot_git() {
        assert!(same_repository(
            "ssh://git@example.com:22/owner/repo.git",
            "https://example.com/owner/repo"
        ));
        assert!(!same_repository(
            "https://example.com/owner/repo",
            "https://example.com/owner/other"
        ));
    }
}
