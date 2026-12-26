#![forbid(unsafe_code)]

mod checkout;
mod command;
mod mirror;

pub use command::{GitError, command, run};

use flake_updater_contracts::config::Selection;
use flake_updater_contracts::state::{CheckReport, LocalChanges, Target};
use flake_updater_contracts::status::{Blocker, Relation, RunningSystem};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
pub(crate) const QUICK_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Repository {
    mirror_dir: PathBuf,
    checkout: Option<PathBuf>,
    remote: Option<String>,
    branch: String,
    flake_dir: Option<String>,
    env: Vec<(String, String)>,
}

impl Repository {
    pub fn new(state_dir: &Path, selection: &Selection, env: &[(String, String)]) -> Repository {
        Repository {
            mirror_dir: state_dir.join("mirror"),
            checkout: selection.checkout.clone(),
            remote: selection.remote.clone(),
            branch: selection.branch.clone(),
            flake_dir: selection.flake_dir.clone(),
            env: env.to_vec(),
        }
    }

    /// Fetches the mirror and returns the remote tip. Does not require the
    /// checkout to still exist, as long as the mirror already knows its remote.
    pub fn refresh(&self) -> Result<String, GitError> {
        mirror::ensure_mirror(&self.mirror_dir, &self.env)?;
        let url = mirror::resolve_remote_url(
            &self.mirror_dir,
            self.checkout.as_deref(),
            self.remote.as_deref(),
            &self.branch,
            &self.env,
        )?;
        let refspec = format!(
            "+refs/heads/{}:refs/remotes/origin/{}",
            self.branch, self.branch
        );
        if let Err(first_err) = mirror::fetch_mirror(&self.mirror_dir, &url, &refspec, &self.env) {
            let fell_back = mirror::https_fallback(&url)
                .map(|https_url| {
                    mirror::fetch_mirror(&self.mirror_dir, &https_url, &refspec, &self.env).is_ok()
                })
                .unwrap_or(false);
            if !fell_back {
                return Err(first_err);
            }
        }
        let _ = mirror::store_remote_url(&self.mirror_dir, &url, &self.env);
        mirror::remote_tip(&self.mirror_dir, &self.branch, &self.env)
    }

    /// At most 10 commits, best first.
    pub fn candidates(&self, built_at: Option<i64>) -> Result<Vec<String>, GitError> {
        match &self.checkout {
            Some(checkout) => mirror::checkout_candidates(checkout, built_at, &self.env),
            None => mirror::remote_candidates(&self.mirror_dir, &self.branch, built_at, &self.env),
        }
    }

    pub fn check(&self, running: RunningSystem) -> Result<CheckReport, GitError> {
        let tip = mirror::remote_tip(&self.mirror_dir, &self.branch, &self.env)?;
        let blocker = match &self.checkout {
            Some(checkout) => checkout::recheck_blockers(
                checkout,
                &self.branch,
                &self.mirror_dir,
                &tip,
                &self.env,
            )?,
            None => None,
        };
        let (relation, commits, commits_total) = match &running.revision {
            None => (Relation::UnknownRevision, Vec::new(), 0),
            Some(x) => mirror::classify(
                &self.mirror_dir,
                self.checkout.as_deref(),
                x,
                &tip,
                &self.env,
            )?,
        };
        let target = Target {
            revision: tip,
            commits,
            commits_total,
        };
        Ok(CheckReport {
            running,
            relation,
            target: Some(target),
            blocker,
            identified: None,
            searched: None,
        })
    }

    /// `Ok(None)` without a checkout: remote mode never touches a checkout.
    pub fn fast_forward(&self, target: &str) -> Result<Option<Blocker>, GitError> {
        let Some(checkout) = self.checkout.as_deref() else {
            return Ok(None);
        };
        let tip = mirror::remote_tip(&self.mirror_dir, &self.branch, &self.env)?;
        if let Some(blocker) =
            checkout::recheck_blockers(checkout, &self.branch, &self.mirror_dir, &tip, &self.env)?
        {
            return Ok(Some(blocker));
        }
        let head = checkout::head_commit(checkout, &self.env)?;
        let anc_env = mirror::ancestry_env(Some(checkout), &self.env)?;
        if mirror::is_ancestor(&self.mirror_dir, target, &head, &anc_env)? {
            let mut contained = mirror::is_ancestor(&self.mirror_dir, &head, &tip, &anc_env)?;
            if !contained {
                let fresh_tip = self.refresh()?;
                contained = mirror::is_ancestor(&self.mirror_dir, &head, &fresh_tip, &anc_env)?;
            }
            if contained {
                return Ok(None);
            }
        }
        checkout::fetch_into_checkout(
            checkout,
            &self.mirror_dir,
            &self.branch,
            &self.remote,
            &self.env,
        )?;
        checkout::merge_ff_only(checkout, target, &self.env)
    }

    pub fn flake_url(&self, target: &str) -> String {
        let base = self.checkout.as_deref().unwrap_or(&self.mirror_dir);
        let mut url = format!(
            "git+file://{}?rev={target}",
            percent_encode(&base.to_string_lossy())
        );
        if let Some(dir) = &self.flake_dir {
            url.push_str("&dir=");
            url.push_str(dir);
        }
        url
    }

    /// `None` without a checkout, or when the checkout has no local changes.
    pub fn local_changes(&self) -> Result<Option<LocalChanges>, GitError> {
        match &self.checkout {
            Some(checkout) => checkout::local_changes(
                checkout,
                &self.branch,
                &self.remote,
                &self.mirror_dir,
                &self.env,
            ),
            None => Ok(None),
        }
    }

    /// `None` without a checkout, otherwise the tree ID of the checkout's HEAD commit.
    pub fn head_tree(&self) -> Result<Option<String>, GitError> {
        let Some(checkout) = self.checkout.as_deref() else {
            return Ok(None);
        };
        let mut cmd = command(checkout, &self.env);
        cmd.args(["rev-parse", "--verify", "--quiet", "HEAD^{tree}"]);
        Ok(Some(run(cmd, QUICK_TIMEOUT)?.trim().to_string()))
    }

    pub fn local_flake_url(&self) -> String {
        let base = self.checkout.as_deref().unwrap_or(&self.mirror_dir);
        let mut url = format!("git+file://{}", percent_encode(&base.to_string_lossy()));
        if let Some(dir) = &self.flake_dir {
            url.push_str("?dir=");
            url.push_str(dir);
        }
        url
    }

    /// Like `check`, for a running system built from a working tree with the
    /// content `tree`. A commit matching `tree` becomes the running revision;
    /// without a match, an otherwise up to date relation is reported as
    /// diverged instead, since the running content is not actually the
    /// remote's. Falls back to `check` if the lookup itself fails.
    pub fn check_tree(&self, running: RunningSystem, tree: &str) -> Result<CheckReport, GitError> {
        let Some(revision) = running.revision.clone() else {
            return self.check(running);
        };
        let tip = mirror::remote_tip(&self.mirror_dir, &self.branch, &self.env)?;
        match mirror::commit_with_tree(
            &self.mirror_dir,
            self.checkout.as_deref(),
            &revision,
            &tip,
            tree,
            &self.env,
        ) {
            Ok(Some(matched)) => self.check(RunningSystem {
                revision: Some(matched),
                ..running
            }),
            Ok(None) => {
                let mut report = self.check(running)?;
                if report.relation == Relation::UpToDate {
                    report.relation = Relation::Diverged;
                }
                Ok(report)
            }
            Err(_) => self.check(running),
        }
    }
}

fn percent_encode(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flake_url_percent_encodes_the_path_and_adds_rev_and_dir() {
        let repo = Repository {
            mirror_dir: PathBuf::from("/tmp/a repo/mirror"),
            checkout: None,
            remote: Some("origin".to_string()),
            branch: "main".to_string(),
            flake_dir: Some("nested".to_string()),
            env: Vec::new(),
        };
        assert_eq!(
            repo.flake_url("abc123"),
            "git+file:///tmp/a%20repo/mirror?rev=abc123&dir=nested"
        );
    }

    #[test]
    fn flake_url_without_flake_dir_has_no_dir_param() {
        let repo = Repository {
            mirror_dir: PathBuf::from("/tmp/mirror"),
            checkout: None,
            remote: Some("origin".to_string()),
            branch: "main".to_string(),
            flake_dir: None,
            env: Vec::new(),
        };
        assert_eq!(
            repo.flake_url("abc123"),
            "git+file:///tmp/mirror?rev=abc123"
        );
    }

    #[test]
    fn local_flake_url_has_no_rev_and_dir_is_the_only_param() {
        let repo = Repository {
            mirror_dir: PathBuf::from("/tmp/mirror"),
            checkout: Some(PathBuf::from("/tmp/a repo/checkout")),
            remote: None,
            branch: "main".to_string(),
            flake_dir: Some("nested".to_string()),
            env: Vec::new(),
        };
        assert_eq!(
            repo.local_flake_url(),
            "git+file:///tmp/a%20repo/checkout?dir=nested"
        );
    }
}
