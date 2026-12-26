//! `run_home` shells out to `nix-env`/`nix-store` by bare name (resolved through `PATH`) and
//! reads `XDG_STATE_HOME` to find the home profile. Rust 2024 forbids mutating the current
//! process's environment safely (`unsafe_code = "forbid"` at the workspace level), so each
//! scenario re-executes this same test binary as a child process via `--exact <name>`, passing
//! the fake `PATH`/`XDG_STATE_HOME` only to that child through `Command::env` (always safe).
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use flake_updater_activation::{HomeCommand, run_home};
use flake_updater_contracts::activation::{
    ActivationKind, ActivationOutcome, ActivationReport, ActivationState,
};

const FORK_ROOT: &str = "FLAKE_UPDATER_TEST_ROOT";

fn forked_root() -> Option<PathBuf> {
    std::env::var_os(FORK_ROOT).map(PathBuf::from)
}

fn fork_and_run(name: &str, root: &Path) {
    let exe = std::env::current_exe().expect("current test binary path");
    let path_value = format!(
        "{}:{}",
        root.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(exe)
        .args(["--exact", name, "--nocapture"])
        .env(FORK_ROOT, root)
        .env("PATH", path_value)
        .env("XDG_STATE_HOME", root.join("profiles"))
        .output()
        .expect("spawn forked test process");
    assert!(
        output.status.success(),
        "forked test `{name}` failed\n--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

// The Nix build sandbox has no `/usr/bin/env`; its only interpreter is `/bin/sh` (busybox
// `ash`), so every fake binary below is plain POSIX `sh` with no bash-only syntax (arrays,
// `[[ ]]`, `+=`, ...).
fn write_script(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

/// A fresh scenario root: `bin/` (fake `nix-env`/`nix-store`), `profiles/nix/profiles/` (the
/// `XDG_STATE_HOME` profile directory) and `state/` (passed to `run_home` as `state_dir`).
struct Scenario {
    root: PathBuf,
}

impl Scenario {
    fn new(root: &Path) -> Scenario {
        let profiles_dir = root.join("profiles/nix/profiles");
        fs::create_dir_all(&profiles_dir).unwrap();
        fs::create_dir_all(root.join("state")).unwrap();

        // `$0` is whatever name `Command::new` was given ("nix-env", not an absolute path), so
        // `dirname "$0"` cannot find the marker files; the fake binaries' own directory is
        // baked into the script text instead.
        let bin_dir = root.join("bin");
        write_script(
            &bin_dir.join("nix-env"),
            &format!(
                r#"
profile=""
mode=""
target=""
numbers=""
while [ $# -gt 0 ]; do
  case "$1" in
    --profile) profile="$2"; shift 2;;
    --set) mode="set"; target="$2"; shift 2;;
    --delete-generations)
      mode="delete"; shift
      while [ $# -gt 0 ]; do numbers="$numbers $1"; shift; done
      ;;
    *) shift;;
  esac
done
if [ -f "{bin_dir}/FAIL_NIX_ENV" ]; then
  echo "fake nix-env: forced failure" >&2
  exit 1
fi
if [ "$mode" = "set" ]; then
  ln -sfn "$target" "$profile"
elif [ "$mode" = "delete" ]; then
  for n in $numbers; do
    rm -f "${{profile}}-${{n}}-link"
  done
fi
exit 0
"#,
                bin_dir = bin_dir.display(),
            ),
        );

        write_script(
            &bin_dir.join("nix-store"),
            &format!(
                r#"
if [ "$1" = "--check-validity" ]; then
  [ -e "$2" ] && exit 0 || exit 1
fi
if [ "$1" = "--gc" ]; then
  if [ -f "{bin_dir}/FAIL_NIX_STORE" ]; then
    echo "fake nix-store: forced failure" >&2
    exit 1
  fi
  echo "deleting '/nix/store/aaaa-removed-one'"
  echo "deleting '/nix/store/bbbb-removed-two'"
  echo "12 store paths deleted, 3.4 MiB freed"
  exit 0
fi
exit 1
"#,
                bin_dir = bin_dir.display(),
            ),
        );

        Scenario {
            root: root.to_path_buf(),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    fn profile(&self) -> PathBuf {
        self.root.join("profiles/nix/profiles/home-manager")
    }

    fn generation(&self, name: &str) -> PathBuf {
        let dir = self.root.join("gens").join(name);
        write_script(&dir.join("activate"), "echo activated; exit 0");
        dir
    }

    fn failing_generation(&self, name: &str) -> PathBuf {
        let dir = self.root.join("gens").join(name);
        write_script(&dir.join("activate"), "echo boom >&2; exit 1");
        dir
    }

    fn set_current_generation(&self, generation: &Path) {
        let _ = fs::remove_file(self.profile());
        symlink(generation, self.profile()).unwrap();
    }

    fn generation_link_path(&self, number: u32) -> PathBuf {
        self.root
            .join("profiles/nix/profiles")
            .join(format!("home-manager-{number}-link"))
    }

    fn add_generation_link(&self, number: u32, generation: &Path) {
        symlink(generation, self.generation_link_path(number)).unwrap();
    }

    /// The real two-hop layout: `profile -> home-manager-<number>-link -> generation`.
    fn point_profile_through_link(&self, number: u32, generation: &Path) {
        self.add_generation_link(number, generation);
        symlink(self.generation_link_path(number), self.profile()).unwrap();
    }

    fn generation_link_exists(&self, number: u32) -> bool {
        self.generation_link_path(number).exists()
    }

    fn fail_nix_env(&self) {
        fs::write(self.root.join("bin/FAIL_NIX_ENV"), b"").unwrap();
    }

    fn unfail_nix_env(&self) {
        let _ = fs::remove_file(self.root.join("bin/FAIL_NIX_ENV"));
    }

    fn fail_nix_store(&self) {
        fs::write(self.root.join("bin/FAIL_NIX_STORE"), b"").unwrap();
    }

    /// Writes `rollback.json` directly, in the same shape `run_home` itself writes, to set up
    /// a roll-back target without going through a real `Activate` run.
    fn write_rollback(&self, operation_id: &str, toplevel: &Path, settled: bool) {
        let path = self.state_dir().join("home/rollback.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "operation_id": operation_id,
                "toplevel": toplevel.display().to_string(),
                "settled": settled,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn report_path(&self, operation_id: &str) -> PathBuf {
        self.state_dir()
            .join("home")
            .join(format!("{operation_id}.json"))
    }

    /// A generation whose `activate` script copies whatever report is on disk at that moment
    /// to `snapshot_path`, before succeeding: lets a test see the report exactly as it was
    /// written just before activation started, not the final one.
    fn generation_snapshotting_report(
        &self,
        name: &str,
        report_path: &Path,
        snapshot_path: &Path,
    ) -> PathBuf {
        let dir = self.root.join("gens").join(name);
        write_script(
            &dir.join("activate"),
            &format!(
                "cp \"{}\" \"{}\"\nexit 0",
                report_path.display(),
                snapshot_path.display()
            ),
        );
        dir
    }

    fn report(&self, operation_id: &str) -> ActivationReport {
        let data = fs::read(self.report_path(operation_id))
            .unwrap_or_else(|error| panic!("reading report for {operation_id}: {error}"));
        serde_json::from_slice(&data).unwrap()
    }

    fn rollback(&self) -> serde_json::Value {
        let data = fs::read(self.state_dir().join("home/rollback.json")).unwrap();
        serde_json::from_slice(&data).unwrap()
    }
}

fn is_success(code: &std::process::ExitCode) -> bool {
    format!("{code:?}") == format!("{:?}", std::process::ExitCode::SUCCESS)
}

#[test]
fn activate_success_updates_profile_and_settles_rollback() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        let new = scenario.generation("new");

        let code = run_home(
            HomeCommand::Activate {
                operation_id: "0".repeat(32),
                generation: new.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code), "activation should succeed");

        let report = scenario.report(&"0".repeat(32));
        assert_eq!(report.kind, ActivationKind::Activate);
        assert_eq!(report.state, ActivationState::Finished);
        assert_eq!(report.outcome, Some(ActivationOutcome::Switched));
        assert!(report.profile_changed);
        assert_eq!(report.toplevel, new.display().to_string());
        assert_eq!(report.previous_toplevel, Some(old.display().to_string()));

        let current = fs::read_link(scenario.profile()).unwrap();
        assert_eq!(current, new);

        let rollback = scenario.rollback();
        assert_eq!(rollback["settled"], serde_json::json!(true));
        assert_eq!(
            rollback["toplevel"],
            serde_json::json!(old.display().to_string())
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "activate_success_updates_profile_and_settles_rollback",
        dir.path(),
    );
}

#[test]
fn activate_failure_leaves_rollback_unsettled() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        let broken = scenario.failing_generation("broken");

        let operation_id = "1".repeat(32);
        let code = run_home(
            HomeCommand::Activate {
                operation_id: operation_id.clone(),
                generation: broken.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code), "activation should fail");

        let report = scenario.report(&operation_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
        assert!(
            report.profile_changed,
            "nix-env --set ran before the script"
        );

        let rollback = scenario.rollback();
        assert_eq!(rollback["settled"], serde_json::json!(false));
        assert_eq!(
            rollback["toplevel"],
            serde_json::json!(old.display().to_string())
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run("activate_failure_leaves_rollback_unsettled", dir.path());
}

#[test]
fn roll_back_restores_the_previous_generation() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        let broken = scenario.failing_generation("broken");

        let failed_operation_id = "2".repeat(32);
        run_home(
            HomeCommand::Activate {
                operation_id: failed_operation_id.clone(),
                generation: broken.display().to_string(),
            },
            &scenario.state_dir(),
        );

        let roll_back_id = "3".repeat(32);
        let code = run_home(
            HomeCommand::RollBack {
                operation_id: roll_back_id.clone(),
                failed_operation_id: failed_operation_id.clone(),
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code), "roll back should succeed");

        let report = scenario.report(&roll_back_id);
        assert_eq!(report.kind, ActivationKind::RollBack);
        assert_eq!(report.outcome, Some(ActivationOutcome::Switched));
        assert_eq!(report.toplevel, old.display().to_string());

        let current = fs::read_link(scenario.profile()).unwrap();
        assert_eq!(current, old);
        let rollback = scenario.rollback();
        assert_eq!(rollback["settled"], serde_json::json!(true));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run("roll_back_restores_the_previous_generation", dir.path());
}

#[test]
fn roll_back_without_a_matching_record_fails() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let current = scenario.generation("current");
        scenario.set_current_generation(&current);

        let operation_id = "4".repeat(32);
        let code = run_home(
            HomeCommand::RollBack {
                operation_id: operation_id.clone(),
                failed_operation_id: "5".repeat(32),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code));
        let report = scenario.report(&operation_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
        assert_eq!(report.message.as_deref(), Some("No rollback is available."));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run("roll_back_without_a_matching_record_fails", dir.path());
}

#[test]
fn clean_removes_old_generations_and_reports_freed() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let current = scenario.generation("current");
        scenario.set_current_generation(&current);
        scenario.add_generation_link(1, &scenario.generation("g1"));
        scenario.add_generation_link(2, &scenario.generation("g2"));
        scenario.add_generation_link(3, &scenario.generation("g3"));
        scenario.add_generation_link(4, &current);

        let operation_id = "6".repeat(32);
        let code = run_home(
            HomeCommand::Clean {
                operation_id: operation_id.clone(),
                keep: 2,
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code));

        let report = scenario.report(&operation_id);
        assert_eq!(report.kind, ActivationKind::Clean);
        assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
        assert_eq!(report.removed, 2);
        assert_eq!(report.freed.as_deref(), Some("3.4 MiB"));
        assert!(!scenario.generation_link_exists(1));
        assert!(!scenario.generation_link_exists(2));
        assert!(scenario.generation_link_exists(3));
        assert!(scenario.generation_link_exists(4));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "clean_removes_old_generations_and_reports_freed",
        dir.path(),
    );
}

#[test]
fn clean_with_nothing_removable_reports_zero() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let current = scenario.generation("current");
        scenario.set_current_generation(&current);
        scenario.add_generation_link(1, &current);

        let operation_id = "7".repeat(32);
        let code = run_home(
            HomeCommand::Clean {
                operation_id: operation_id.clone(),
                keep: 2,
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code));
        let report = scenario.report(&operation_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
        assert_eq!(report.removed, 0);
        assert!(scenario.generation_link_exists(1));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run("clean_with_nothing_removable_reports_zero", dir.path());
}

#[test]
fn clean_keeps_nothing_when_delete_generations_fails() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let current = scenario.generation("current");
        scenario.set_current_generation(&current);
        // `keep` is clamped to `MIN_KEEP` (2), so three generations are needed for one to
        // remain removable.
        scenario.add_generation_link(1, &scenario.generation("g1"));
        scenario.add_generation_link(2, &scenario.generation("g2"));
        scenario.add_generation_link(3, &current);
        scenario.fail_nix_env();

        let operation_id = "8".repeat(32);
        let code = run_home(
            HomeCommand::Clean {
                operation_id: operation_id.clone(),
                keep: 1,
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code));
        let report = scenario.report(&operation_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
        assert_eq!(
            report.message.as_deref(),
            Some("No generations were removed.")
        );
        assert!(
            scenario.generation_link_exists(1),
            "nothing should have been removed"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "clean_keeps_nothing_when_delete_generations_fails",
        dir.path(),
    );
}

#[test]
fn clean_keeps_the_result_when_garbage_collection_fails() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let current = scenario.generation("current");
        scenario.set_current_generation(&current);
        // `keep` is clamped to `MIN_KEEP` (2), so three generations are needed for one to
        // remain removable.
        scenario.add_generation_link(1, &scenario.generation("g1"));
        scenario.add_generation_link(2, &scenario.generation("g2"));
        scenario.add_generation_link(3, &current);
        scenario.fail_nix_store();

        let operation_id = "9".repeat(32);
        let code = run_home(
            HomeCommand::Clean {
                operation_id: operation_id.clone(),
                keep: 1,
            },
            &scenario.state_dir(),
        );
        assert!(
            is_success(&code),
            "generations were removed, so this still succeeds"
        );
        let report = scenario.report(&operation_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
        assert_eq!(report.removed, 1);
        assert!(
            report
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("could not be deleted")
        );
        assert!(!scenario.generation_link_exists(1));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "clean_keeps_the_result_when_garbage_collection_fails",
        dir.path(),
    );
}

#[test]
fn clean_up_protects_the_current_generation_and_the_roll_back_target() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);

        // The real layout is two hops: profile -> home-manager-<N>-link -> generation. Both
        // the roll-back target (1) and the current generation (2) are deliberately among the
        // oldest-numbered links, so they would be removed by number alone if `current_toplevel`
        // or the rollback toplevel match did not resolve the real store path.
        let roll_back_target = scenario.generation("roll-back-target");
        scenario.add_generation_link(1, &roll_back_target);
        scenario.write_rollback("previous-op", &roll_back_target, true);

        let current = scenario.generation("current");
        scenario.point_profile_through_link(2, &current);

        scenario.add_generation_link(3, &scenario.generation("disposable"));
        scenario.add_generation_link(4, &scenario.generation("kept-by-count-a"));
        scenario.add_generation_link(5, &scenario.generation("kept-by-count-b"));

        let operation_id = "a".repeat(32);
        let code = run_home(
            HomeCommand::Clean {
                operation_id: operation_id.clone(),
                keep: 2,
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code));

        let report = scenario.report(&operation_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Cleaned));
        assert_eq!(report.removed, 1);
        assert!(
            scenario.generation_link_exists(1),
            "the roll-back target must survive"
        );
        assert!(
            scenario.generation_link_exists(2),
            "the current generation must survive"
        );
        assert!(!scenario.generation_link_exists(3), "3 was removable");
        assert!(scenario.generation_link_exists(4));
        assert!(scenario.generation_link_exists(5));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "clean_up_protects_the_current_generation_and_the_roll_back_target",
        dir.path(),
    );
}

#[test]
fn activate_after_an_unsettled_failure_reports_profile_changed_even_when_it_fails_again() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);

        let first_op = "b".repeat(32);
        let broken_first = scenario.failing_generation("broken-first");
        run_home(
            HomeCommand::Activate {
                operation_id: first_op.clone(),
                generation: broken_first.display().to_string(),
            },
            &scenario.state_dir(),
        );
        let rollback_before = scenario.rollback();
        assert_eq!(rollback_before["settled"], serde_json::json!(false));

        // The second attempt's own `nix-env --set` fails immediately, before it ever reaches
        // its own activation step.
        scenario.fail_nix_env();
        let second_op = "c".repeat(32);
        let code = run_home(
            HomeCommand::Activate {
                operation_id: second_op.clone(),
                generation: scenario.generation("broken-second").display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code));

        let report = scenario.report(&second_op);
        assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
        assert!(
            report.profile_changed,
            "the profile was already left changed by the first, still unsettled, operation"
        );

        let rollback_after = scenario.rollback();
        assert_eq!(rollback_after["operation_id"], serde_json::json!(second_op));
        assert_eq!(
            rollback_after["toplevel"],
            serde_json::json!(old.display().to_string())
        );
        assert_eq!(rollback_after["settled"], serde_json::json!(false));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "activate_after_an_unsettled_failure_reports_profile_changed_even_when_it_fails_again",
        dir.path(),
    );
}

#[test]
fn fresh_activate_reports_profile_changed_false_when_nix_env_fails_before_anything_changed() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        scenario.fail_nix_env();

        let operation_id = "d".repeat(32);
        let new = scenario.generation("new");
        let code = run_home(
            HomeCommand::Activate {
                operation_id: operation_id.clone(),
                generation: new.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code));

        let report = scenario.report(&operation_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
        assert!(
            !report.profile_changed,
            "no prior unsettled record existed, and this operation's own nix-env never ran"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "fresh_activate_reports_profile_changed_false_when_nix_env_fails_before_anything_changed",
        dir.path(),
    );
}

#[test]
fn second_roll_back_with_a_new_operation_id_is_accepted_after_a_failed_first_attempt() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        let broken = scenario.failing_generation("broken");

        let failed_operation_id = "e".repeat(32);
        run_home(
            HomeCommand::Activate {
                operation_id: failed_operation_id.clone(),
                generation: broken.display().to_string(),
            },
            &scenario.state_dir(),
        );

        // The first roll back fails before it can finish...
        scenario.fail_nix_env();
        let first_roll_back_id = "f".repeat(32);
        let first_code = run_home(
            HomeCommand::RollBack {
                operation_id: first_roll_back_id.clone(),
                failed_operation_id: failed_operation_id.clone(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&first_code));
        assert_eq!(
            scenario.report(&first_roll_back_id).outcome,
            Some(ActivationOutcome::Failed)
        );

        // ...but a second roll back, with a new operation ID and the same `failed_operation_id`,
        // is still accepted and this time succeeds.
        scenario.unfail_nix_env();
        let second_roll_back_id = "1".repeat(32);
        let second_code = run_home(
            HomeCommand::RollBack {
                operation_id: second_roll_back_id.clone(),
                failed_operation_id,
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&second_code));

        let report = scenario.report(&second_roll_back_id);
        assert_ne!(
            report.message.as_deref(),
            Some("No rollback is available."),
            "the second attempt must be accepted, not rejected"
        );
        assert_eq!(report.outcome, Some(ActivationOutcome::Switched));
        assert_eq!(report.toplevel, old.display().to_string());

        let current = fs::read_link(scenario.profile()).unwrap();
        assert_eq!(current, old);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "second_roll_back_with_a_new_operation_id_is_accepted_after_a_failed_first_attempt",
        dir.path(),
    );
}

#[test]
fn activate_writes_profile_changed_before_running_the_activation_script() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);

        let operation_id = "2".repeat(32);
        let report_path = scenario.report_path(&operation_id);
        let snapshot_path = root.join("pre-activation-report.json");
        let new = scenario.generation_snapshotting_report("new", &report_path, &snapshot_path);

        let code = run_home(
            HomeCommand::Activate {
                operation_id: operation_id.clone(),
                generation: new.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code));

        let snapshot: ActivationReport =
            serde_json::from_slice(&fs::read(&snapshot_path).unwrap()).unwrap();
        assert!(
            snapshot.profile_changed,
            "profile_changed must already be on disk before the activation script runs, so a \
             kill right then still shows something changed"
        );
        assert_eq!(
            snapshot.state,
            ActivationState::Running,
            "this snapshot is taken mid-run, before the final write"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "activate_writes_profile_changed_before_running_the_activation_script",
        dir.path(),
    );
}

#[test]
fn roll_back_writes_profile_changed_before_running_the_activation_script() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let failed_operation_id = "3".repeat(32);
        let roll_back_id = "4".repeat(32);
        let report_path = scenario.report_path(&roll_back_id);
        let snapshot_path = root.join("pre-roll-back-report.json");

        let old = scenario.generation_snapshotting_report("old", &report_path, &snapshot_path);
        scenario.set_current_generation(&old);
        let broken = scenario.failing_generation("broken");
        run_home(
            HomeCommand::Activate {
                operation_id: failed_operation_id.clone(),
                generation: broken.display().to_string(),
            },
            &scenario.state_dir(),
        );

        let code = run_home(
            HomeCommand::RollBack {
                operation_id: roll_back_id.clone(),
                failed_operation_id,
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code));

        let snapshot: ActivationReport =
            serde_json::from_slice(&fs::read(&snapshot_path).unwrap()).unwrap();
        assert!(snapshot.profile_changed);
        assert_eq!(snapshot.state, ActivationState::Running);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "roll_back_writes_profile_changed_before_running_the_activation_script",
        dir.path(),
    );
}

#[test]
fn roll_back_twice_after_a_successful_install_only_restores_the_profile_once() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        let new = scenario.generation("new");

        let activate_id = "1".repeat(32);
        let code = run_home(
            HomeCommand::Activate {
                operation_id: activate_id.clone(),
                generation: new.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code));

        let first_roll_back_id = "2".repeat(32);
        let first_code = run_home(
            HomeCommand::RollBack {
                operation_id: first_roll_back_id,
                failed_operation_id: activate_id.clone(),
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&first_code));
        assert_eq!(fs::read_link(scenario.profile()).unwrap(), old);

        let second_roll_back_id = "3".repeat(32);
        let second_code = run_home(
            HomeCommand::RollBack {
                operation_id: second_roll_back_id,
                failed_operation_id: activate_id,
            },
            &scenario.state_dir(),
        );
        assert!(
            is_success(&second_code),
            "a second roll back of the same offer changes nothing further"
        );
        assert_eq!(fs::read_link(scenario.profile()).unwrap(), old);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "roll_back_twice_after_a_successful_install_only_restores_the_profile_once",
        dir.path(),
    );
}

#[test]
fn activating_through_two_failures_in_a_row_still_rolls_back_to_the_original() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);

        let broken_b = scenario.failing_generation("broken-b");
        let activate_b_id = "4".repeat(32);
        let code_b = run_home(
            HomeCommand::Activate {
                operation_id: activate_b_id,
                generation: broken_b.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code_b));

        let broken_c = scenario.failing_generation("broken-c");
        let activate_c_id = "5".repeat(32);
        let code_c = run_home(
            HomeCommand::Activate {
                operation_id: activate_c_id.clone(),
                generation: broken_c.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code_c));
        assert_eq!(fs::read_link(scenario.profile()).unwrap(), broken_c);

        let roll_back_id = "6".repeat(32);
        let code = run_home(
            HomeCommand::RollBack {
                operation_id: roll_back_id,
                failed_operation_id: activate_c_id,
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code));
        assert_eq!(fs::read_link(scenario.profile()).unwrap(), old);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "activating_through_two_failures_in_a_row_still_rolls_back_to_the_original",
        dir.path(),
    );
}

#[test]
fn an_external_profile_change_refuses_the_roll_back_and_leaves_it_in_place() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        let new = scenario.generation("new");

        let activate_id = "7".repeat(32);
        let code = run_home(
            HomeCommand::Activate {
                operation_id: activate_id.clone(),
                generation: new.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(is_success(&code));

        // Something outside `run_home` changed the profile again, bypassing its record.
        let external = scenario.generation("external");
        scenario.set_current_generation(&external);

        let roll_back_id = "8".repeat(32);
        let roll_back_code = run_home(
            HomeCommand::RollBack {
                operation_id: roll_back_id.clone(),
                failed_operation_id: activate_id,
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&roll_back_code));
        let report = scenario.report(&roll_back_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Failed));

        assert_eq!(fs::read_link(scenario.profile()).unwrap(), external);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "an_external_profile_change_refuses_the_roll_back_and_leaves_it_in_place",
        dir.path(),
    );
}

#[test]
fn an_external_profile_change_before_the_next_install_starts_a_fresh_record() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);

        let broken_b = scenario.failing_generation("broken-b");
        let activate_b_id = "9".repeat(32);
        run_home(
            HomeCommand::Activate {
                operation_id: activate_b_id,
                generation: broken_b.display().to_string(),
            },
            &scenario.state_dir(),
        );

        // Something outside `run_home` changed the profile again, bypassing its record.
        let external = scenario.generation("external");
        scenario.set_current_generation(&external);

        scenario.fail_nix_env();
        let activate_f_id = "a".repeat(32);
        let new_f = scenario.generation("new-f");
        let code = run_home(
            HomeCommand::Activate {
                operation_id: activate_f_id.clone(),
                generation: new_f.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code));

        let report = scenario.report(&activate_f_id);
        assert_eq!(
            report.previous_toplevel,
            Some(external.display().to_string()),
            "a fresh record's baseline is the current profile, not the stale one"
        );
        assert!(
            !report.profile_changed,
            "a fresh record starts with profile_changed false, unlike a continued one"
        );

        let rollback = scenario.rollback();
        assert_eq!(rollback["operation_id"], serde_json::json!(activate_f_id));
        assert_eq!(
            rollback["toplevel"],
            serde_json::json!(external.display().to_string())
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "an_external_profile_change_before_the_next_install_starts_a_fresh_record",
        dir.path(),
    );
}

#[test]
fn roll_back_is_refused_when_the_target_generation_no_longer_exists() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        let broken = scenario.failing_generation("broken");

        let activate_id = "b".repeat(32);
        run_home(
            HomeCommand::Activate {
                operation_id: activate_id.clone(),
                generation: broken.display().to_string(),
            },
            &scenario.state_dir(),
        );

        fs::remove_dir_all(&old).unwrap();

        let roll_back_id = "c".repeat(32);
        let code = run_home(
            HomeCommand::RollBack {
                operation_id: roll_back_id.clone(),
                failed_operation_id: activate_id,
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code));
        let report = scenario.report(&roll_back_id);
        assert_eq!(report.message.as_deref(), Some("No rollback is available."));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "roll_back_is_refused_when_the_target_generation_no_longer_exists",
        dir.path(),
    );
}

#[test]
fn a_record_without_attempted_still_works_and_the_roll_back_stays_allowed() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        scenario.write_rollback("legacy-operation", &old, false);

        scenario.fail_nix_env();
        let activate_id = "d".repeat(32);
        let new = scenario.generation("new");
        let code = run_home(
            HomeCommand::Activate {
                operation_id: activate_id.clone(),
                generation: new.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code));
        let report = scenario.report(&activate_id);
        assert!(
            report.profile_changed,
            "an unsettled record missing `attempted` is still continuable"
        );

        let rollback = scenario.rollback();
        assert_eq!(rollback["operation_id"], serde_json::json!(activate_id));
        assert_eq!(rollback["settled"], serde_json::json!(false));

        scenario.unfail_nix_env();
        let roll_back_id = "e".repeat(32);
        let roll_back_code = run_home(
            HomeCommand::RollBack {
                operation_id: roll_back_id,
                failed_operation_id: activate_id,
            },
            &scenario.state_dir(),
        );
        assert!(
            is_success(&roll_back_code),
            "the roll back stays allowed when `attempted` is missing"
        );
        assert_eq!(fs::read_link(scenario.profile()).unwrap(), old);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "a_record_without_attempted_still_works_and_the_roll_back_stays_allowed",
        dir.path(),
    );
}

#[test]
fn activate_fails_before_the_profile_is_set_when_the_rollback_record_cannot_be_written() {
    if let Some(root) = forked_root() {
        let scenario = Scenario::new(&root);
        let old = scenario.generation("old");
        scenario.set_current_generation(&old);
        let new = scenario.generation("new");

        // `rollback.json` is a directory, not a file: the write's final rename then fails,
        // standing in for a write error (e.g. a full disk) without relying on permissions,
        // which `root` in a sandbox would ignore anyway. Only this one path is blocked, so
        // the activation's own report, under a different name, still gets written.
        let home_dir = scenario.state_dir().join("home");
        fs::create_dir_all(home_dir.join("rollback.json")).unwrap();

        let operation_id = "f".repeat(32);
        let code = run_home(
            HomeCommand::Activate {
                operation_id: operation_id.clone(),
                generation: new.display().to_string(),
            },
            &scenario.state_dir(),
        );
        assert!(!is_success(&code));

        let report = scenario.report(&operation_id);
        assert_eq!(report.outcome, Some(ActivationOutcome::Failed));
        assert!(!report.profile_changed);
        assert!(
            report
                .message
                .as_deref()
                .unwrap_or_default()
                .starts_with("Could not record the rollback target:")
        );

        assert_eq!(
            fs::read_link(scenario.profile()).unwrap(),
            old,
            "the profile must not be changed when the rollback record could not be written"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fork_and_run(
        "activate_fails_before_the_profile_is_set_when_the_rollback_record_cannot_be_written",
        dir.path(),
    );
}
