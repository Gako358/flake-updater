use std::path::Path;
use std::time::Duration;

use flake_updater_contracts::config::Selection;
use flake_updater_contracts::status::{Blocker, Relation, RunningSystem};
use flake_updater_git::{GitError, Repository, command, run};
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(10);

fn test_env(home: &Path) -> Vec<(String, String)> {
    vec![
        ("HOME".to_string(), home.display().to_string()),
        ("GIT_AUTHOR_NAME".to_string(), "Test".to_string()),
        (
            "GIT_AUTHOR_EMAIL".to_string(),
            "test@example.com".to_string(),
        ),
        ("GIT_COMMITTER_NAME".to_string(), "Test".to_string()),
        (
            "GIT_COMMITTER_EMAIL".to_string(),
            "test@example.com".to_string(),
        ),
    ]
}

fn git(dir: &Path, home: &Path, args: &[&str]) -> String {
    let mut cmd = command(dir, &test_env(home));
    cmd.args(args);
    run(cmd, TIMEOUT).unwrap_or_else(|e| panic!("git {args:?} in {dir:?} failed: {e}"))
}

fn git_at(dir: &Path, home: &Path, time: i64, args: &[&str]) -> String {
    let mut env = test_env(home);
    let date = format!("@{time} +0000");
    env.push(("GIT_AUTHOR_DATE".to_string(), date.clone()));
    env.push(("GIT_COMMITTER_DATE".to_string(), date));
    let mut cmd = command(dir, &env);
    cmd.args(args);
    run(cmd, TIMEOUT).unwrap_or_else(|e| panic!("git {args:?} in {dir:?} failed: {e}"))
}

fn init_repo(dir: &Path, home: &Path, branch: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, home, &["init", "--quiet", "--initial-branch", branch]);
}

fn init_bare(dir: &Path, home: &Path, branch: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git(
        dir,
        home,
        &["init", "--quiet", "--bare", "--initial-branch", branch],
    );
}

fn commit_at(
    dir: &Path,
    home: &Path,
    time: i64,
    file: &str,
    content: &str,
    message: &str,
) -> String {
    std::fs::write(dir.join(file), content).unwrap();
    git(dir, home, &["add", file]);
    git_at(dir, home, time, &["commit", "--quiet", "-m", message]);
    git(dir, home, &["rev-parse", "HEAD"]).trim().to_string()
}

fn head(dir: &Path, home: &Path) -> String {
    git(dir, home, &["rev-parse", "HEAD"]).trim().to_string()
}

fn selection_remote(remote: &Path, branch: &str) -> Selection {
    Selection {
        checkout: None,
        remote: Some(remote.display().to_string()),
        branch: branch.to_string(),
        flake_dir: None,
        configuration: "test".to_string(),
        preset: true,
    }
}

fn selection_checkout(checkout: &Path, branch: &str) -> Selection {
    Selection {
        checkout: Some(checkout.to_path_buf()),
        remote: None,
        branch: branch.to_string(),
        flake_dir: None,
        configuration: "test".to_string(),
        preset: true,
    }
}

fn running(revision: Option<&str>) -> RunningSystem {
    RunningSystem {
        toplevel: "/nix/store/toplevel".to_string(),
        revision: revision.map(str::to_string),
        dirty: false,
    }
}

/// Creates a checkout at `checkout_dir` tracking `origin_dir`'s `branch`.
fn clone_checkout(origin_dir: &Path, checkout_dir: &Path, home: &Path, branch: &str) {
    std::fs::create_dir_all(checkout_dir).unwrap();
    git(
        checkout_dir,
        home,
        &["init", "--quiet", "--initial-branch", branch],
    );
    git(
        checkout_dir,
        home,
        &["remote", "add", "origin", &origin_dir.display().to_string()],
    );
    git(checkout_dir, home, &["fetch", "--quiet", "origin", branch]);
    git(
        checkout_dir,
        home,
        &[
            "checkout",
            "--quiet",
            "-B",
            branch,
            &format!("origin/{branch}"),
        ],
    );
}

#[test]
fn relation_up_to_date_when_running_revision_equals_remote_tip() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");

    let repo = Repository::new(state.path(), &selection_remote(origin.path(), "main"), &[]);
    repo.refresh().unwrap();
    let report = repo.check(running(Some(&a))).unwrap();
    assert_eq!(report.relation, Relation::UpToDate);
    assert_eq!(report.target.unwrap().revision, a);
}

#[test]
fn relation_behind_when_running_revision_is_an_ancestor_of_the_remote_tip() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");

    let repo = Repository::new(state.path(), &selection_remote(origin.path(), "main"), &[]);
    repo.refresh().unwrap();
    let report = repo.check(running(Some(&a))).unwrap();
    assert_eq!(report.relation, Relation::Behind);
    let target = report.target.unwrap();
    assert_eq!(target.revision, b);
    assert_eq!(target.commits_total, 1);
    assert_eq!(target.commits.len(), 1);
    assert_eq!(target.commits[0].id, b);
}

#[test]
fn relation_unknown_commit_when_running_revision_does_not_exist() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");

    let repo = Repository::new(state.path(), &selection_remote(origin.path(), "main"), &[]);
    repo.refresh().unwrap();
    let missing = "0".repeat(40);
    let report = repo.check(running(Some(&missing))).unwrap();
    assert_eq!(report.relation, Relation::UnknownCommit);
}

#[test]
fn relation_unknown_revision_when_running_revision_is_none() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");

    let repo = Repository::new(state.path(), &selection_remote(origin.path(), "main"), &[]);
    repo.refresh().unwrap();
    let report = repo.check(running(None)).unwrap();
    assert_eq!(report.relation, Relation::UnknownRevision);
}

/// A locally squashed change already contained in the remote tip is reported
/// as up to date, not diverged.
#[test]
fn squash_merged_local_work_counts_as_up_to_date() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();

    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "base.txt", "base", "base");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    // Local work, never pushed.
    let x = commit_at(
        checkout.path(),
        home.path(),
        1500,
        "feature.txt",
        "same-result",
        "local",
    );

    // The remote lands the equivalent change (as if squashed) and moves on.
    let c = commit_at(
        origin.path(),
        home.path(),
        1600,
        "feature.txt",
        "same-result",
        "squash",
    );
    let r = commit_at(
        origin.path(),
        home.path(),
        1700,
        "other.txt",
        "other",
        "other",
    );
    assert_ne!(c, r);

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(Some(&x))).unwrap();
    assert_eq!(report.relation, Relation::UpToDate);
    assert_eq!(report.target.unwrap().revision, r);
}

/// A rebase-merged local change is recognized by walking back to the commit
/// that actually contains it, reporting only the remaining remote commits.
#[test]
fn rebase_merged_local_work_reports_behind_from_the_matching_commit() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();

    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "base.txt", "base", "base");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let x = commit_at(
        checkout.path(),
        home.path(),
        1500,
        "feature.txt",
        "content-v1",
        "local",
    );

    // The remote lands the rebase of `x` as `c`, then changes the same file again in `r`
    // so the tip no longer cleanly contains `x` and the walk must step back to `c`.
    let c = commit_at(
        origin.path(),
        home.path(),
        1600,
        "feature.txt",
        "content-v1",
        "rebase",
    );
    let r = commit_at(
        origin.path(),
        home.path(),
        1700,
        "feature.txt",
        "content-v2",
        "later",
    );

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(Some(&x))).unwrap();
    assert_eq!(report.relation, Relation::Behind);
    let target = report.target.unwrap();
    assert_eq!(target.revision, r);
    assert_eq!(target.commits_total, 1);
    assert_eq!(target.commits[0].id, r);
    let _ = c;
}

#[test]
fn truly_conflicting_history_is_reported_as_diverged() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();

    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "base.txt", "base", "base");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let x = commit_at(
        checkout.path(),
        home.path(),
        1500,
        "feature.txt",
        "local-change",
        "local",
    );
    commit_at(
        origin.path(),
        home.path(),
        1600,
        "feature.txt",
        "remote-change",
        "remote",
    );
    commit_at(
        origin.path(),
        home.path(),
        1700,
        "other.txt",
        "other",
        "other",
    );

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(Some(&x))).unwrap();
    assert_eq!(report.relation, Relation::Diverged);
}

#[test]
fn blocker_not_a_repository_when_checkout_is_not_a_git_repository() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let plain_dir = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");

    let selection = Selection {
        checkout: Some(plain_dir.path().to_path_buf()),
        remote: Some(origin.path().display().to_string()),
        branch: "main".to_string(),
        flake_dir: None,
        configuration: "test".to_string(),
        preset: true,
    };
    let repo = Repository::new(state.path(), &selection, &[]);
    repo.refresh().unwrap();
    let report = repo.check(running(None)).unwrap();
    match report.blocker {
        Some(Blocker::NotARepository { path }) => {
            assert_eq!(path, plain_dir.path().display().to_string())
        }
        other => panic!("expected NotARepository, got {other:?}"),
    }
}

/// After the checkout is deleted, `refresh` still succeeds because the mirror
/// already knows the remote, and `check` reports both the blocker and how far
/// behind the remote has moved since.
#[test]
fn blocker_not_a_repository_and_relation_behind_when_the_checkout_is_deleted_after_a_push() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(Some(&a))).unwrap();
    assert_eq!(report.relation, Relation::UpToDate);
    assert_eq!(report.blocker, None);

    let checkout_path = checkout.path().to_path_buf();
    std::fs::remove_dir_all(&checkout_path).unwrap();
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");

    repo.refresh().unwrap();
    let report = repo.check(running(Some(&a))).unwrap();
    match report.blocker {
        Some(Blocker::NotARepository { path }) => {
            assert_eq!(path, checkout_path.display().to_string())
        }
        other => panic!("expected NotARepository, got {other:?}"),
    }
    assert_eq!(report.relation, Relation::Behind);
    assert_eq!(report.target.unwrap().revision, b);
}

/// A valid checkout with no remote configured must not fall back to whatever
/// remote the mirror remembers from an earlier, unrelated checkout.
#[test]
fn refresh_fails_with_no_remote_error_when_a_valid_checkout_has_no_remote() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();

    git(
        checkout.path(),
        home.path(),
        &["remote", "remove", "origin"],
    );

    let GitError(message) = repo.refresh().unwrap_err();
    assert_eq!(
        message,
        "this repository has no remote, so there is nothing to compare with"
    );
}

#[test]
fn blocker_wrong_branch_when_checkout_tracks_a_different_branch() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    git(
        checkout.path(),
        home.path(),
        &["checkout", "--quiet", "-b", "feature"],
    );

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(None)).unwrap();
    match report.blocker {
        Some(Blocker::WrongBranch { expected, current }) => {
            assert_eq!(expected, "main");
            assert_eq!(current.as_deref(), Some("feature"));
        }
        other => panic!("expected WrongBranch, got {other:?}"),
    }
}

#[test]
fn blocker_wrong_branch_reports_null_current_when_head_is_detached() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    let h = head(checkout.path(), home.path());
    git(checkout.path(), home.path(), &["checkout", "--quiet", &h]);

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(None)).unwrap();
    match report.blocker {
        Some(Blocker::WrongBranch { current, .. }) => assert_eq!(current, None),
        other => panic!("expected WrongBranch, got {other:?}"),
    }
}

#[test]
fn blocker_uncommitted_changes_when_a_tracked_file_is_modified() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    std::fs::write(checkout.path().join("a.txt"), "changed").unwrap();

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(None)).unwrap();
    match report.blocker {
        Some(Blocker::UncommittedChanges { count, files }) => {
            assert_eq!(count, 1);
            assert_eq!(files, vec!["a.txt".to_string()]);
        }
        other => panic!("expected UncommittedChanges, got {other:?}"),
    }
}

#[test]
fn an_untracked_file_alone_never_blocks() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    std::fs::write(checkout.path().join("untracked.txt"), "new").unwrap();

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(None)).unwrap();
    assert_eq!(report.blocker, None);
}

#[test]
fn blocker_unpushed_commits_when_checkout_head_is_ahead_of_the_remote() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    commit_at(
        checkout.path(),
        home.path(),
        2000,
        "b.txt",
        "b",
        "local only",
    );

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let report = repo.check(running(None)).unwrap();
    match report.blocker {
        Some(Blocker::UnpushedCommits { count }) => assert_eq!(count, 1),
        other => panic!("expected UnpushedCommits, got {other:?}"),
    }
}

#[test]
fn an_ignored_autostash_setting_never_stashes_during_a_fast_forward() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    git(
        checkout.path(),
        home.path(),
        &["config", "rebase.autostash", "true"],
    );
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let blocker = repo.fast_forward(&b).unwrap();
    assert_eq!(blocker, None);
    assert_eq!(head(checkout.path(), home.path()), b);
    let stash_list = git(checkout.path(), home.path(), &["stash", "list"]);
    assert!(stash_list.trim().is_empty());
}

#[test]
fn hooks_are_not_run_during_a_fast_forward() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    let hooks_dir = checkout.path().join(".git/hooks");
    let sentinel = checkout.path().join("hook-ran");
    let hook_path = hooks_dir.join("post-merge");
    std::fs::write(
        &hook_path,
        format!("#!/bin/sh\ntouch {}\n", sentinel.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&hook_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hook_path, perms).unwrap();
    }
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let blocker = repo.fast_forward(&b).unwrap();
    assert_eq!(blocker, None);
    assert!(!sentinel.exists());
}

#[test]
fn fetch_head_is_left_untouched_by_a_fast_forward() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    let fetch_head_path = checkout.path().join(".git/FETCH_HEAD");
    let before = std::fs::read(&fetch_head_path).ok();
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let blocker = repo.fast_forward(&b).unwrap();
    assert_eq!(blocker, None);
    let after = std::fs::read(&fetch_head_path).ok();
    assert_eq!(before, after);
}

#[test]
fn fast_forward_is_a_no_op_when_the_checkout_already_has_the_target() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let blocker = repo.fast_forward(&a).unwrap();
    assert_eq!(blocker, None);
    assert_eq!(head(checkout.path(), home.path()), a);
}

#[test]
fn fast_forward_is_a_no_op_when_the_checkout_is_already_past_the_target() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    // The checkout is already at `b`, past the older `a` target.
    let blocker = repo.fast_forward(&a).unwrap();
    assert_eq!(blocker, None);
    assert_eq!(head(checkout.path(), home.path()), b);
}

#[test]
fn an_untracked_file_that_does_not_clash_survives_a_fast_forward() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    std::fs::write(checkout.path().join("untracked.txt"), "mine").unwrap();
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let blocker = repo.fast_forward(&b).unwrap();
    assert_eq!(blocker, None);
    assert_eq!(head(checkout.path(), home.path()), b);
    assert_eq!(
        std::fs::read_to_string(checkout.path().join("untracked.txt")).unwrap(),
        "mine"
    );
}

/// `git merge --ff-only` refuses to overwrite an untracked file: the merge is
/// reported as refused, and HEAD and the file are left unchanged.
#[test]
fn an_untracked_file_that_clashes_refuses_the_merge() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    std::fs::write(checkout.path().join("clash.txt"), "mine").unwrap();
    let b = commit_at(origin.path(), home.path(), 2000, "clash.txt", "theirs", "b");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let blocker = repo.fast_forward(&b).unwrap();
    match blocker {
        Some(Blocker::MergeRefused { .. }) => {}
        other => panic!("expected MergeRefused, got {other:?}"),
    }
    assert_eq!(head(checkout.path(), home.path()), a);
    assert_eq!(
        std::fs::read_to_string(checkout.path().join("clash.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn candidates_puts_a_commit_made_shortly_after_the_build_first() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");
    let c = commit_at(origin.path(), home.path(), 3000, "c.txt", "c", "c");

    let repo = Repository::new(state.path(), &selection_remote(origin.path(), "main"), &[]);
    repo.refresh().unwrap();
    let candidates = repo.candidates(Some(1500)).unwrap();
    assert_eq!(candidates, vec![b, c, a]);
}

#[test]
fn candidates_without_built_at_lists_the_first_parent_chain_of_the_tip() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    let b = commit_at(origin.path(), home.path(), 2000, "b.txt", "b", "b");

    let repo = Repository::new(state.path(), &selection_remote(origin.path(), "main"), &[]);
    repo.refresh().unwrap();
    let candidates = repo.candidates(None).unwrap();
    assert_eq!(candidates, vec![b, a]);
}

#[test]
fn checkout_candidates_includes_head_when_built_at_is_unset() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    let h = head(checkout.path(), home.path());

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    let candidates = repo.candidates(None).unwrap();
    assert_eq!(candidates.first(), Some(&h));
}

// ---------------------------------------------------------------------
// local_changes, local content identity and check_tree.
// ---------------------------------------------------------------------

#[test]
fn local_changes_is_none_for_a_clean_pushed_checkout() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    assert_eq!(repo.local_changes().unwrap(), None);
}

#[test]
fn local_changes_counts_changed_unpushed_and_untracked() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    std::fs::write(checkout.path().join("a.txt"), "changed").unwrap();
    std::fs::write(checkout.path().join("new.txt"), "new").unwrap();
    let local_commit = commit_at(checkout.path(), home.path(), 2000, "b.txt", "b", "local");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let changes = repo.local_changes().unwrap().unwrap();
    assert_eq!(changes.changed, 1);
    assert_eq!(changes.unpushed, 1);
    assert_eq!(changes.untracked, 1);
    assert_eq!(changes.head, local_commit);
    assert!(!changes.tree.is_empty());
}

/// A push from the checkout updates the checkout's own tracking ref as a
/// side effect, so the unpushed commit is noticed without a `refresh`.
#[test]
fn a_manual_push_is_noticed_without_a_fetch() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_bare(origin.path(), home.path(), "main");
    let seed = TempDir::new().unwrap();
    init_repo(seed.path(), home.path(), "main");
    git(
        seed.path(),
        home.path(),
        &[
            "remote",
            "add",
            "origin",
            &origin.path().display().to_string(),
        ],
    );
    commit_at(seed.path(), home.path(), 1000, "a.txt", "a", "a");
    git(
        seed.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );

    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    commit_at(checkout.path(), home.path(), 2000, "b.txt", "b", "local");
    git(
        checkout.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    // No `refresh`: the mirror never learns about the push.
    assert_eq!(repo.local_changes().unwrap(), None);
}

/// Content is identified by a git tree, so it stays the same after the
/// edit it describes is committed.
#[test]
fn the_tree_stays_the_same_after_a_commit() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    std::fs::write(checkout.path().join("a.txt"), "changed").unwrap();
    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let before = repo.local_changes().unwrap().unwrap();

    git(checkout.path(), home.path(), &["add", "a.txt"]);
    git_at(
        checkout.path(),
        home.path(),
        2000,
        &["commit", "--quiet", "-m", "local"],
    );

    let after = repo.local_changes().unwrap().unwrap();
    assert_eq!(after.tree, before.tree);
}

/// The edit keeps the size and the mtime that `git add` recorded, so only an
/// index that is not newer than the file makes git compare the content. The
/// fixed times stand for an add and an edit within one second.
#[test]
fn the_tree_sees_an_edit_right_after_git_add() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    // The ctime cannot be set by hand.
    git(
        checkout.path(),
        home.path(),
        &["config", "core.trustctime", "false"],
    );
    let file = checkout.path().join("a.txt");
    let edited = std::time::SystemTime::now() - Duration::from_secs(60);
    let set_modified = |path: &Path| {
        std::fs::File::open(path)
            .unwrap()
            .set_modified(edited)
            .unwrap();
    };
    std::fs::write(&file, "one").unwrap();
    set_modified(&file);
    git(checkout.path(), home.path(), &["add", "a.txt"]);
    set_modified(&checkout.path().join(".git/index"));
    std::fs::write(&file, "two").unwrap();
    set_modified(&file);

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let changes = repo.local_changes().unwrap().unwrap();

    // The scratch objects behind `changes.tree` are gone again by now, so
    // compare it against a real commit of the same, current content instead
    // of reading the ephemeral tree directly.
    git(checkout.path(), home.path(), &["add", "a.txt"]);
    git_at(
        checkout.path(),
        home.path(),
        2000,
        &["commit", "--quiet", "-m", "local"],
    );
    let mut tree_cmd = command(checkout.path(), &test_env(home.path()));
    tree_cmd.args(["rev-parse", "HEAD^{tree}"]);
    let committed_tree = run(tree_cmd, TIMEOUT).unwrap().trim().to_string();

    assert_eq!(changes.tree, committed_tree);
}

#[test]
fn inspecting_leaves_the_checkout_and_its_hooks_alone() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let index_path = checkout.path().join(".git/index");
    let before_index = std::fs::read(&index_path).unwrap();
    let before_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();

    let hooks_dir = checkout.path().join(".git/hooks");
    let sentinel = checkout.path().join("hook-ran");
    let hook_path = hooks_dir.join("post-index-change");
    std::fs::write(
        &hook_path,
        format!("#!/bin/sh\ntouch {}\n", sentinel.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&hook_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hook_path, perms).unwrap();
    }

    std::fs::write(checkout.path().join("a.txt"), "changed").unwrap();

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    repo.local_changes().unwrap();

    assert!(!sentinel.exists(), "the checkout's hook must not run");
    let after_index = std::fs::read(&index_path).unwrap();
    assert_eq!(
        before_index, after_index,
        "the checkout's index must stay unchanged"
    );
    let after_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();
    assert_eq!(
        before_mtime, after_mtime,
        "the checkout's index mtime must stay unchanged"
    );
}

#[test]
fn inspecting_writes_no_shared_index_into_the_checkout() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    git(
        checkout.path(),
        home.path(),
        &["config", "core.splitIndex", "true"],
    );
    std::fs::write(checkout.path().join("a.txt"), "changed").unwrap();

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    assert!(repo.local_changes().unwrap().is_some());

    let shared: Vec<_> = std::fs::read_dir(checkout.path().join(".git"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with("sharedindex"))
        .collect();
    assert!(shared.is_empty(), "unexpected files: {shared:?}");
}

#[test]
fn local_changes_work_on_a_detached_head() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    let h = head(checkout.path(), home.path());
    git(checkout.path(), home.path(), &["checkout", "--quiet", &h]);

    std::fs::write(checkout.path().join("a.txt"), "changed").unwrap();

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let changes = repo.local_changes().unwrap().unwrap();
    assert_eq!(changes.changed, 1);
    assert_eq!(changes.head, h);
}

/// With `HEAD` a symbolic ref to the remote tracking ref itself, a
/// commit moves that ref too, so it must be left out of the unpushed count.
#[test]
fn unpushed_work_is_seen_when_head_is_the_tracking_ref() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    git(
        checkout.path(),
        home.path(),
        &["symbolic-ref", "HEAD", "refs/remotes/origin/main"],
    );

    let b = commit_at(checkout.path(), home.path(), 2000, "b.txt", "b", "local");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let changes = repo.local_changes().unwrap().unwrap();
    assert_eq!(changes.unpushed, 1);
    assert_eq!(changes.head, b);
}

#[test]
fn head_tree_is_the_local_tree_once_it_is_committed_and_pushed() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_bare(origin.path(), home.path(), "main");
    let seed = TempDir::new().unwrap();
    init_repo(seed.path(), home.path(), "main");
    git(
        seed.path(),
        home.path(),
        &[
            "remote",
            "add",
            "origin",
            &origin.path().display().to_string(),
        ],
    );
    commit_at(seed.path(), home.path(), 1000, "a.txt", "a", "a");
    git(
        seed.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );

    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    std::fs::write(checkout.path().join("a.txt"), "edited").unwrap();
    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let before = repo.local_changes().unwrap().unwrap();
    assert_ne!(repo.head_tree().unwrap().as_ref(), Some(&before.tree));

    git(checkout.path(), home.path(), &["add", "a.txt"]);
    git_at(
        checkout.path(),
        home.path(),
        2000,
        &["commit", "--quiet", "-m", "local"],
    );
    git(
        checkout.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );

    assert_eq!(repo.local_changes().unwrap(), None);
    assert_eq!(repo.head_tree().unwrap(), Some(before.tree));
}

#[test]
fn head_tree_is_none_without_a_checkout() {
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let repo = Repository::new(state.path(), &selection_remote(origin.path(), "main"), &[]);
    assert_eq!(repo.head_tree().unwrap(), None);
}

#[test]
fn check_tree_matches_the_pushed_commit() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_bare(origin.path(), home.path(), "main");
    let seed = TempDir::new().unwrap();
    init_repo(seed.path(), home.path(), "main");
    git(
        seed.path(),
        home.path(),
        &[
            "remote",
            "add",
            "origin",
            &origin.path().display().to_string(),
        ],
    );
    let a = commit_at(seed.path(), home.path(), 1000, "a.txt", "a", "a");
    git(
        seed.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );

    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    std::fs::write(checkout.path().join("a.txt"), "edited").unwrap();
    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let before_changes = repo.local_changes().unwrap().unwrap();

    git(checkout.path(), home.path(), &["add", "a.txt"]);
    git_at(
        checkout.path(),
        home.path(),
        2000,
        &["commit", "--quiet", "-m", "edit"],
    );
    let pushed = head(checkout.path(), home.path());
    git(
        checkout.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );
    repo.refresh().unwrap();

    let report = repo
        .check_tree(running(Some(&a)), &before_changes.tree)
        .unwrap();
    assert_eq!(report.relation, Relation::UpToDate);
    assert_eq!(report.target.unwrap().revision, pushed);
}

#[test]
fn check_tree_reports_only_the_later_commits() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_bare(origin.path(), home.path(), "main");
    let seed = TempDir::new().unwrap();
    init_repo(seed.path(), home.path(), "main");
    git(
        seed.path(),
        home.path(),
        &[
            "remote",
            "add",
            "origin",
            &origin.path().display().to_string(),
        ],
    );
    let a = commit_at(seed.path(), home.path(), 1000, "a.txt", "a", "a");
    git(
        seed.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );

    clone_checkout(origin.path(), checkout.path(), home.path(), "main");
    std::fs::write(checkout.path().join("a.txt"), "edited").unwrap();
    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();
    let before_changes = repo.local_changes().unwrap().unwrap();

    git(checkout.path(), home.path(), &["add", "a.txt"]);
    git_at(
        checkout.path(),
        home.path(),
        2000,
        &["commit", "--quiet", "-m", "edit"],
    );
    git(
        checkout.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );

    git(
        seed.path(),
        home.path(),
        &["pull", "--quiet", "origin", "main"],
    );
    let d = commit_at(seed.path(), home.path(), 3000, "d.txt", "d", "d");
    git(
        seed.path(),
        home.path(),
        &["push", "--quiet", "origin", "main"],
    );

    repo.refresh().unwrap();
    let report = repo
        .check_tree(running(Some(&a)), &before_changes.tree)
        .unwrap();
    assert_eq!(report.relation, Relation::Behind);
    let target = report.target.unwrap();
    assert_eq!(target.revision, d);
    assert_eq!(target.commits_total, 1);
    assert_eq!(target.commits[0].id, d);
}

/// Without a matching commit, an otherwise up to date relation must not
/// claim the running, uncommitted content is the remote's.
#[test]
fn check_tree_never_calls_unknown_content_up_to_date() {
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let origin = TempDir::new().unwrap();
    let checkout = TempDir::new().unwrap();
    init_repo(origin.path(), home.path(), "main");
    let a = commit_at(origin.path(), home.path(), 1000, "a.txt", "a", "a");
    clone_checkout(origin.path(), checkout.path(), home.path(), "main");

    let repo = Repository::new(
        state.path(),
        &selection_checkout(checkout.path(), "main"),
        &[],
    );
    repo.refresh().unwrap();

    let unknown_tree = "0".repeat(40);
    let report = repo.check_tree(running(Some(&a)), &unknown_tree).unwrap();
    assert_eq!(report.relation, Relation::Diverged);
}
